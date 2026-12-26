import Foundation
import Observation
import OSLog
import OttamBackendClient
import OttamLocalCore

let computerUseLogger = Logger(
    subsystem: Bundle.main.bundleIdentifier ?? "dev.ottam.Ottam",
    category: "ComputerUse"
)

/// The embedded cua-driver daemon the app owns while computer use is on
/// (`docs/architecture/README.md`, Privacy Permissions).
///
/// The app, not core, is its parent: TCC charges grants through the launch
/// chain, so only an app-spawned daemon runs on Ottam's grants. Core gets the
/// socket through `computerUse.daemonChanged` and serves it to agents.
///
/// A daemon that exits unexpectedly is cleared from core and restarted after
/// `restartDelays`; one that ran `healthyRun` resets the count, and running
/// out of restarts leaves the state `failed` until it is turned on again.
@MainActor
@Observable
final class ComputerUseDaemon {
    struct Running: Equatable {
        var socket: String
        var pid: Int32
        var driverVersion: String
    }

    enum State: Equatable {
        case off
        case starting
        case running(Running)
        case restarting(attempt: Int)
        case failed(String)
    }

    static let restartDelays: [Double] = [1, 3, 10]
    static let healthyRun: Duration = .seconds(60)
    static let stopGrace: Double = 2

    private(set) var state: State = .off

    @ObservationIgnored private let host: any ComputerUseDaemonHost
    @ObservationIgnored private let makeLaunch: (_ showAgentCursor: Bool) -> ComputerUseDaemonLaunch
    @ObservationIgnored let reporter: ComputerUseDaemonReporter
    @ObservationIgnored private let now: () -> ContinuousClock.Instant
    private var enabled = false
    /// Fixed at launch: a change takes a restart.
    private(set) var showAgentCursor = true
    /// Bumped by every start, stop and scheduled restart, so a callback from
    /// an older launch does nothing.
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var process: (any ComputerUseDaemonProcess)?
    @ObservationIgnored private var socketPath: String?
    @ObservationIgnored private var readyAt: ContinuousClock.Instant?
    @ObservationIgnored private var failures = 0
    @ObservationIgnored private var launchFailure: String?
    /// A daemon being stopped, kept until it has exited so quit can still
    /// kill it.
    @ObservationIgnored private var stopping: (any ComputerUseDaemonProcess)?
    /// The previous daemon's shutdown: its exit, then its socket's removal.
    /// The next launch waits for it, so it never prepares a path the old
    /// daemon still holds, and old cleanup never unlinks the new socket.
    @ObservationIgnored private var endpointCleanup: Task<Void, Never>?

    init(
        host: any ComputerUseDaemonHost = ProcessComputerUseDaemonHost(),
        makeLaunch: @escaping (_ showAgentCursor: Bool) -> ComputerUseDaemonLaunch = {
            ComputerUseDaemonLaunch.make(showAgentCursor: $0)
        },
        reporter: ComputerUseDaemonReporter,
        now: @escaping () -> ContinuousClock.Instant = { ContinuousClock.now }
    ) {
        self.host = host
        self.makeLaunch = makeLaunch
        self.reporter = reporter
        self.now = now
    }

    convenience init(client: OttamCoreProcessClient) {
        self.init(reporter: ComputerUseDaemonReporter { report in
            try await client.setComputerUseDaemonIfRunning(report)
        })
    }

    var isEnabled: Bool { enabled }

    /// Runs each time a daemon becomes ready.
    @ObservationIgnored var onReady: (@MainActor () -> Void)?

    /// The running daemon's reading of the Screen Recording grant; nil with
    /// no daemon running or no answer from it.
    func screenRecordingGranted() async -> Bool? {
        guard case .running(let running) = state else { return nil }
        do {
            return try await host.screenRecordingGranted(socket: running.socket)
        } catch {
            computerUseLogger.error("daemon permission check failed: \(String(describing: error), privacy: .public)")
            return nil
        }
    }

    /// Turning it on again after it failed starts a fresh round of restarts.
    func setEnabled(_ on: Bool) async {
        guard on != enabled || (on && isFailed) else { return }
        enabled = on
        failures = 0
        if on {
            start()
        } else {
            await stop()
        }
    }

    /// Takes effect at the next launch, which a running daemon gets now.
    func setShowAgentCursor(_ show: Bool) async {
        guard show != showAgentCursor else { return }
        showAgentCursor = show
        await restart()
    }

    /// A fresh daemon with a fresh round of restarts. macOS caches TCC
    /// answers per process, so only a new daemon sees a changed grant.
    func restart() async {
        guard enabled else { return }
        computerUseLogger.info("restarting the daemon")
        failures = 0
        await stop()
        // Turned off, or restarted again, while the old daemon exited.
        guard enabled, state == .off else { return }
        start()
    }

    /// A core that just came up holds no daemon for this app yet.
    func coreBecameReady() {
        reporter.coreBecameReady()
    }

    /// Quit: core is already shutting down, so it is not told. Closing the
    /// liveness pipe ends the daemon; the bounded wait polls the pid rather
    /// than waiting for a main-actor hop that cannot run while quit holds it.
    func stopForQuit() {
        enabled = false
        generation += 1
        launchFailure = nil
        state = .off
        // A stop still waiting out its grace cannot finish while quit holds
        // the main actor, so its daemon is escalated here too.
        let live = [process, stopping].compactMap { $0 }
        process = nil
        stopping = nil
        guard !live.isEmpty else { return }
        for process in live {
            process.closeLiveness()
            if !process.waitForExitBlocking(timeout: Self.stopGrace) {
                computerUseLogger.error("daemon outlived quit's grace; killing it")
                process.forceKill()
            }
        }
        if let socketPath { host.removeEndpoint(socketPath) }
    }

    private var isFailed: Bool {
        if case .failed = state { return true }
        return false
    }

    private func start() {
        generation += 1
        launchFailure = nil
        let generation = self.generation
        let launch = makeLaunch(showAgentCursor)
        socketPath = launch.socketPath
        state = .starting
        report()
        Task { await run(launch, generation: generation) }
    }

    private func run(_ launch: ComputerUseDaemonLaunch, generation: Int) async {
        let host = self.host
        // Preparing unlinks the socket path, so it joins the chain: a launch
        // superseded mid-preparation finishes before the next one binds.
        let prepared = queueEndpointWork {
            await Task.detached { Result { try host.prepareEndpoint(launch.socketPath) } }.value
        }
        do {
            try await prepared.value.get()
            guard generation == self.generation else { return }
            let process = try host.spawn(launch) { [weak self] exit in
                Task { @MainActor in self?.processExited(generation: generation, exit: exit) }
            }
            self.process = process
            computerUseLogger.info("daemon spawned pid=\(process.pid, privacy: .public)")
            let metadata = try await host.waitUntilReady(launch, pid: process.pid)
            guard generation == self.generation, self.process === process else { return }
            readyAt = now()
            state = .running(Running(socket: launch.socketPath, pid: process.pid, driverVersion: metadata.driverVersion))
            computerUseLogger.info("daemon ready version=\(metadata.driverVersion, privacy: .public)")
            report()
            onReady?()
        } catch {
            launchFailed(String(describing: error), generation: generation)
        }
    }

    private func launchFailed(_ reason: String, generation: Int) {
        guard generation == self.generation else { return }
        computerUseLogger.error("daemon launch failed: \(reason, privacy: .public)")
        if let process {
            // Its exit drives the retry, carrying this reason.
            launchFailure = reason
            process.forceKill()
            return
        }
        retryOrFail(reason)
    }

    private func processExited(generation: Int, exit: ComputerUseDaemonExit) {
        guard generation == self.generation else { return }
        process = nil
        if let socketPath {
            let host = self.host
            queueEndpointWork { await Task.detached { host.removeEndpoint(socketPath) }.value }
        }
        if let readyAt, now() - readyAt >= Self.healthyRun { failures = 0 }
        readyAt = nil
        let reason = launchFailure ?? ComputerUseDaemonError.exited(exit).description
        launchFailure = nil
        computerUseLogger.error("daemon exited: \(reason, privacy: .public)")
        retryOrFail(reason)
    }

    /// Every path that leaves a daemon dead reaches here, so core loses its
    /// socket before anything retries.
    private func retryOrFail(_ reason: String) {
        failures += 1
        defer { report() }
        guard enabled, failures <= Self.restartDelays.count else {
            state = enabled ? .failed(reason) : .off
            return
        }
        let attempt = failures
        state = .restarting(attempt: attempt)
        generation += 1
        let generation = self.generation
        let host = self.host
        Task {
            try? await host.sleep(seconds: Self.restartDelays[attempt - 1])
            guard generation == self.generation, self.enabled else { return }
            self.start()
        }
    }

    private func stop() async {
        generation += 1
        state = .off
        launchFailure = nil
        report()
        guard let process else { return }
        self.process = nil
        readyAt = nil
        stopping = process
        process.closeLiveness()
        let socketPath = self.socketPath
        let host = self.host
        let shutdown = queueEndpointWork { [weak self] in
            if await !process.waitForExit(timeout: Self.stopGrace) {
                computerUseLogger.error("daemon ignored its closed liveness pipe; killing it")
                process.forceKill()
                // SIGKILL always lands, but a process stuck in the kernel can
                // take longer; the next launch must not meet its listener.
                if await !process.waitForExit(timeout: Self.stopGrace) {
                    computerUseLogger.error("daemon outlived SIGKILL's grace; still waiting for it")
                    while await !process.waitForExit(timeout: Self.stopGrace) {}
                }
            }
            if let socketPath { await Task.detached { host.removeEndpoint(socketPath) }.value }
            if self?.stopping === process { self?.stopping = nil }
        }
        await shutdown.value
    }

    /// Tells core what it serves: the socket only while a daemon is ready.
    private func report() {
        switch state {
        case .running(let running):
            reporter.setDaemon(socket: running.socket, driverVersion: running.driverVersion, failure: nil)
        case .failed(let reason):
            reporter.setDaemon(socket: nil, driverVersion: nil, failure: reason)
        case .off, .starting, .restarting:
            reporter.setDaemon(socket: nil, driverVersion: nil, failure: nil)
        }
    }

    /// Chains work on the socket path (a launch preparing it, a stopped
    /// daemon releasing it) onto any already queued, and registers it before
    /// anything can await.
    @discardableResult
    private func queueEndpointWork<T: Sendable>(_ work: @escaping @MainActor () async -> T) -> Task<T, Never> {
        let previous = endpointCleanup
        let task = Task { @MainActor in
            await previous?.value
            return await work()
        }
        endpointCleanup = Task { _ = await task.value }
        return task
    }
}

/// Tells core which daemon socket is live and what the app knows of the driver
/// and Ottam's grants, the way focus is reported: one call in flight, the
/// latest value wins, a failed call is sent again shortly, and a core that
/// just came up is told afresh.
@MainActor
final class ComputerUseDaemonReporter {
    private let send: @Sendable (ComputerUseDaemonChangedParams) async throws -> Void
    private let retryDelay: Duration
    private var wanted = ComputerUseDaemonChangedParams()
    private var reported = ComputerUseDaemonChangedParams()
    private var hasReported = false
    private var sending = false

    init(
        retryDelay: Duration = .seconds(1),
        send: @escaping @Sendable (ComputerUseDaemonChangedParams) async throws -> Void
    ) {
        self.send = send
        self.retryDelay = retryDelay
    }

    func setDaemon(socket: String?, driverVersion: String?, failure: String?) {
        wanted.socket = socket
        wanted.driverVersion = driverVersion
        wanted.failure = failure
        flush()
    }

    /// Nil while computer use is off: the app checks no grants then.
    func setGrants(_ grants: ComputerUseGrants?) {
        wanted.grants = grants
        flush()
    }

    func coreBecameReady() {
        hasReported = false
        flush()
    }

    private func flush() {
        guard !sending, !hasReported || wanted != reported else { return }
        let report = wanted
        sending = true
        hasReported = true
        reported = report
        Task { [weak self, send, retryDelay] in
            var failed = false
            do {
                try await send(report)
            } catch {
                computerUseLogger.error("failed to report the daemon to core")
                failed = true
                try? await Task.sleep(for: retryDelay)
            }
            guard let self else { return }
            self.sending = false
            if failed { self.hasReported = false }
            self.flush()
        }
    }
}
