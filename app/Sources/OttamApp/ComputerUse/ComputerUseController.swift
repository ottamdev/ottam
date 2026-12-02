import AppKit
import Foundation
import OttamBackendClient

/// What the controller needs from core, apart so tests can stand in for it.
struct ComputerUseCore: Sendable {
    enum Event: Sendable {
        case stateChanged(ComputerUseState)
        case grantFailure
    }

    var get: @Sendable () async throws -> ComputerUseState
    var set: @Sendable (ComputerUseSetParams) async throws -> ComputerUseState
    var subscribe: @Sendable (_ handler: @escaping @Sendable (Event) async -> Void) async -> Void

    static func live(_ client: OttamCoreProcessClient) -> ComputerUseCore {
        ComputerUseCore(
            get: { try await client.computerUseState() },
            set: { try await client.setComputerUse($0) },
            subscribe: { handler in
                _ = await client.subscribeToEvents(
                    filter: AgentEventFilter(methods: ["computerUse.stateChanged", "computerUse.grantFailure"])
                ) { notification in
                    if notification.method == "computerUse.grantFailure" {
                        await handler(.grantFailure)
                    } else if let state = try? JSONDecoder().decode(
                        ProtocolNotification<ComputerUseState>.self, from: notification.payload
                    ).params {
                        await handler(.stateChanged(state))
                    }
                }
            }
        )
    }
}

/// Follows core's computer-use switch (`docs/architecture/README.md`, Privacy
/// Permissions): runs the daemon while it is on, checks Ottam's grants, and
/// restarts the daemon when they change, since macOS caches TCC answers per
/// process.
///
/// Grants are checked when the switch turns on, when a daemon becomes ready,
/// whenever the app becomes active (the user returning from System Settings),
/// and when core reports a call that failed for a missing grant. macOS posts
/// no grant change, and no timer polls for one. The system prompts appear only
/// when the switch turns on while the app runs, never when a relaunch restores
/// it.
///
/// The app's own Screen Recording answer goes stale once read, so while a
/// daemon runs its reading is the one used.
@MainActor
final class ComputerUseController {
    static let staleGrantRestartInterval: Duration = .seconds(10)

    let daemon: ComputerUseDaemon
    private let grants: any ComputerUseGrantChecking
    private let core: ComputerUseCore
    private let enableOnReady: Bool
    private let suppressed: Bool
    private let now: () -> ContinuousClock.Instant
    /// The revision of the last state applied; a new core numbers afresh.
    private var revision: UInt64?
    /// The switch as last applied in this app run; nil before the first.
    private var lastEnabled: Bool?
    /// The grants the running daemon was started under.
    private var daemonGrants: ComputerUseGrants?
    /// The daemon's last Screen Recording reading while the switch is on, so
    /// a probe that fails is not taken for a change.
    private var daemonScreenRecording: Bool?
    private var staleRestartAt: ContinuousClock.Instant?
    private var askedToEnable = false
    private var subscribing: Task<Void, Never>?
    private var seeding: Task<Void, Never>?
    /// Changes apply one at a time, in arrival order.
    private var applying: Task<Void, Never>?

    /// `enableOnReady` turns the switch on once core is up (the development
    /// flag); `suppressed` never runs a daemon (UI-test runs).
    init(
        daemon: ComputerUseDaemon,
        core: ComputerUseCore,
        grants: any ComputerUseGrantChecking = SystemComputerUseGrants(),
        enableOnReady: Bool = false,
        suppressed: Bool = false,
        now: @escaping () -> ContinuousClock.Instant = { ContinuousClock.now }
    ) {
        self.daemon = daemon
        self.core = core
        self.grants = grants
        self.enableOnReady = enableOnReady
        self.suppressed = suppressed
        self.now = now
        daemon.onReady = { [weak self] in
            self?.enqueue { await $0.daemonBecameReady() }
        }
    }

    /// Subscribes without holding up startup; the first snapshot waits for it.
    func start() {
        guard subscribing == nil else { return }
        subscribing = Task { [weak self, core] in
            await core.subscribe { [weak self] event in
                await self?.receive(event)
            }
        }
        Task { [weak self] in
            for await _ in NotificationCenter.default.notifications(named: NSApplication.didBecomeActiveNotification) {
                self?.appBecameActive()
            }
        }
    }

    /// The user may be back from System Settings with a grant changed.
    func appBecameActive() {
        enqueue { await $0.recheckGrants(afterFailure: false) }
    }

    /// Core is up: tell it about the daemon afresh and read its switch.
    func coreBecameReady() {
        daemon.coreBecameReady()
        seeding?.cancel()
        seeding = Task { [weak self, core, subscribing] in
            await subscribing?.value
            // A new core counts revisions from zero. Forgetting the old count
            // before the read lets a change that arrives first win over it.
            self?.enqueue { $0.revision = nil }
            do {
                let state = try await core.get()
                guard !Task.isCancelled, let self else { return }
                self.receive(.stateChanged(state))
                if self.enableOnReady, !self.askedToEnable, !state.enabled {
                    self.askedToEnable = true
                    let enabled = try await core.set(ComputerUseSetParams(enabled: true))
                    self.receive(.stateChanged(enabled))
                }
            } catch {
                computerUseLogger.error("failed to read the computer-use switch")
            }
        }
    }

    func receive(_ event: ComputerUseCore.Event) {
        switch event {
        case .stateChanged(let state): enqueue { await $0.apply(state) }
        case .grantFailure: enqueue { await $0.recheckGrants(afterFailure: true) }
        }
    }

    /// Waits for every change asked for so far; for tests.
    func settle() async {
        await applying?.value
    }

    private func enqueue(_ work: @escaping @MainActor (ComputerUseController) async -> Void) {
        let previous = applying
        applying = Task { [weak self] in
            await previous?.value
            guard let self else { return }
            await work(self)
        }
    }

    private func apply(_ state: ComputerUseState) async {
        if let revision, state.revision <= revision { return }
        revision = state.revision
        let turnedOn = state.enabled && lastEnabled == false
        lastEnabled = state.enabled
        guard !suppressed else { return }
        await daemon.setShowAgentCursor(state.showAgentCursor)
        guard state.enabled else {
            daemonGrants = nil
            daemonScreenRecording = nil
            daemon.reporter.setGrants(nil)
            await daemon.setEnabled(false)
            return
        }
        // Core echoes every daemon report back, a failure included; only a
        // real off-to-on change may start a fresh round after a failure.
        guard turnedOn || !daemon.isEnabled else { return }
        let current = await currentGrants()
        if turnedOn, !current.allGranted {
            computerUseLogger.info("asking for computer-use grants")
            grants.requestMissing(current)
        }
        daemon.reporter.setGrants(current)
        daemonGrants = current
        await daemon.setEnabled(true)
    }

    /// A new daemon reads the grants as they are now, so its reading becomes
    /// the snapshot without a restart.
    private func daemonBecameReady() async {
        guard !suppressed, daemon.isEnabled else { return }
        let current = await currentGrants()
        daemon.reporter.setGrants(current)
        daemonGrants = current
    }

    /// Accessibility from the app, which reads it live; Screen Recording from
    /// the running daemon, or its last reading while it has none to give, and
    /// from the app only before any daemon has answered.
    private func currentGrants() async -> ComputerUseGrants {
        var current = grants.check()
        if let reading = await daemon.screenRecordingGranted() {
            daemonScreenRecording = reading
        }
        if let reading = daemonScreenRecording {
            current.screenRecording = reading ? .granted : .notGranted
        }
        return current
    }

    /// A daemon started before a grant changed still holds the old answer.
    /// After a failed call with every grant in place, the daemon's answer is
    /// stale too; that restart is rate-limited so a call that keeps failing
    /// cannot keep restarting it.
    private func recheckGrants(afterFailure: Bool) async {
        guard !suppressed, daemon.isEnabled else { return }
        let current = await currentGrants()
        daemon.reporter.setGrants(current)
        if current != daemonGrants {
            computerUseLogger.info("computer-use grants changed; restarting the daemon")
            daemonGrants = current
            await daemon.restart()
        } else if afterFailure, current.allGranted, staleRestartAllowed() {
            computerUseLogger.info("a call failed for a grant Ottam holds; restarting the daemon")
            staleRestartAt = now()
            await daemon.restart()
        }
    }

    private func staleRestartAllowed() -> Bool {
        guard let staleRestartAt else { return true }
        return now() - staleRestartAt >= Self.staleGrantRestartInterval
    }
}
