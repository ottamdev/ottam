import AppKit
import Foundation
import OttamBackendClient
import OttamLocalCore
import OttamPresentationLogic

/// What the controller needs from core, apart so tests can stand in for it.
struct ComputerUseCore: Sendable {
    enum Event: Sendable {
        case stateChanged(ComputerUseState)
        case grantFailure
        case controlChanged(ComputerUseControlChangedParams)
    }

    var get: @Sendable () async throws -> ComputerUseState
    var set: @Sendable (ComputerUseSetParams) async throws -> ComputerUseState
    var setAppRule: @Sendable (ComputerUseSetAppRuleParams) async throws -> ComputerUseState
    var subscribe: @Sendable (_ handler: @escaping @Sendable (Event) async -> Void) async -> Void

    static func live(_ client: OttamCoreProcessClient) -> ComputerUseCore {
        ComputerUseCore(
            get: { try await client.computerUseState() },
            set: { try await client.setComputerUse($0) },
            setAppRule: { try await client.setComputerUseAppRule($0) },
            subscribe: { handler in
                _ = await client.subscribeToEvents(
                    filter: AgentEventFilter(methods: [
                        "computerUse.stateChanged", "computerUse.grantFailure", "computerUse.controlChanged",
                    ])
                ) { notification in
                    if notification.method == "computerUse.grantFailure" {
                        await handler(.grantFailure)
                    } else if notification.method == "computerUse.controlChanged" {
                        if let change = try? JSONDecoder().decode(
                            ProtocolNotification<ComputerUseControlChangedParams>.self, from: notification.payload
                        ).params {
                            await handler(.controlChanged(change))
                        }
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
/// after the switch turns on while the app runs, never when a relaunch restores
/// it. The Screen Recording prompt waits until Accessibility is granted.
///
/// The app's own Screen Recording answer goes stale once read, so while a
/// daemon runs its reading is the one used.
///
/// Settings › Computer Use reads `state` and changes the switch through
/// `set`, so revisions are ordered in one place.
@MainActor
@Observable
final class ComputerUseController {
    static let staleGrantRestartInterval: Duration = .seconds(10)
    /// How long an app still reads as controlled after its last call, so the
    /// header doesn't blink between one click and the next.
    static let controlLinger: Duration = .seconds(3)

    /// Core's latest state; nil until core has answered. Set as each change
    /// arrives, ahead of the daemon work it queues, so Settings never lags.
    private(set) var state: ComputerUseState?
    /// Core's switch could not be read; Settings offers to read it again.
    private(set) var readFailed = false
    /// The apps each conversation's computer-use calls act on.
    private(set) var controlledApps: [ConversationID: [String]] = [:]
    @ObservationIgnored private var controlClearing: [ConversationID: Task<Void, Never>] = [:]

    @ObservationIgnored let daemon: ComputerUseDaemon
    @ObservationIgnored private let grants: any ComputerUseGrantChecking
    @ObservationIgnored private let core: ComputerUseCore
    @ObservationIgnored private let suppressed: Bool
    @ObservationIgnored private let now: () -> ContinuousClock.Instant
    /// The revision of the last state applied; a new core numbers afresh.
    @ObservationIgnored private var revision: UInt64?
    /// `state`'s revision, gated apart from the queue's.
    @ObservationIgnored private var shownRevision: UInt64?
    /// The switch as last applied in this app run; nil before the first.
    @ObservationIgnored private var lastEnabled: Bool?
    /// The grants the running daemon was started under.
    @ObservationIgnored private var daemonGrants: ComputerUseGrants?
    /// The daemon's last Screen Recording reading while the switch is on, so
    /// a probe that fails is not taken for a change.
    @ObservationIgnored private var daemonScreenRecording: Bool?
    /// Screen Recording is still to be asked for, once Accessibility is granted.
    @ObservationIgnored private var screenRecordingRequestWaits = false
    @ObservationIgnored private var staleRestartAt: ContinuousClock.Instant?
    @ObservationIgnored private var subscribing: Task<Void, Never>?
    @ObservationIgnored private var seeding: Task<Void, Never>?
    /// Changes apply one at a time, in arrival order.
    @ObservationIgnored private var applying: Task<Void, Never>?

    /// `suppressed` never runs a daemon (UI-test runs); the state still
    /// follows core, so Settings shows it.
    init(
        daemon: ComputerUseDaemon,
        core: ComputerUseCore,
        grants: any ComputerUseGrantChecking = SystemComputerUseGrants(),
        suppressed: Bool = false,
        now: @escaping () -> ContinuousClock.Instant = { ContinuousClock.now }
    ) {
        self.daemon = daemon
        self.core = core
        self.grants = grants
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
        // The old core's calls ended with it.
        controlClearing.values.forEach { $0.cancel() }
        controlClearing = [:]
        controlledApps = [:]
        // A new core counts revisions from zero. Forgetting the old count
        // before any change from it can queue lets a change that arrives
        // first win over the read.
        shownRevision = nil
        enqueue { $0.revision = nil }
        seeding?.cancel()
        seeding = Task { [weak self, subscribing] in
            await subscribing?.value
            await self?.read()
        }
    }

    /// Reads core's switch again after a failed read.
    func reread() {
        Task { await read() }
    }

    private func read() async {
        do {
            let state = try await core.get()
            guard !Task.isCancelled else { return }
            readFailed = false
            receive(.stateChanged(state))
        } catch {
            computerUseLogger.error("failed to read the computer-use switch")
            readFailed = true
        }
    }

    /// Changes core's persisted switch; the answer applies like any change,
    /// so turning it on asks for the missing grants.
    func set(_ params: ComputerUseSetParams) async throws {
        receive(.stateChanged(try await core.set(params)))
    }

    /// Forgets an Always allow, so the next turn asks again.
    func revoke(bundleID: String) async throws {
        receive(.stateChanged(try await core.setAppRule(ComputerUseSetAppRuleParams(bundleId: bundleID))))
    }

    /// A daemon out of restarts, with the switch still on: core's state
    /// doesn't change, so the daemon is asked directly.
    func retry() {
        enqueue { controller in
            guard !controller.suppressed, controller.state?.enabled == true else { return }
            await controller.daemon.setEnabled(true)
        }
    }

    func receive(_ event: ComputerUseCore.Event) {
        switch event {
        case .stateChanged(let state):
            if shownRevision.map({ state.revision > $0 }) ?? true {
                shownRevision = state.revision
                self.state = state
            }
            enqueue { await $0.apply(state) }
        case .grantFailure: enqueue { await $0.recheckGrants(afterFailure: true) }
        case .controlChanged(let change): controlChanged(change)
        }
    }

    private func controlChanged(_ change: ComputerUseControlChangedParams) {
        let id = change.conversationID
        controlClearing.removeValue(forKey: id)?.cancel()
        guard change.apps.isEmpty else {
            controlledApps[id] = change.apps
            return
        }
        controlClearing[id] = Task { [weak self] in
            try? await Task.sleep(for: Self.controlLinger)
            guard !Task.isCancelled else { return }
            self?.controlledApps[id] = nil
            self?.controlClearing[id] = nil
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
            screenRecordingRequestWaits = false
            daemon.reporter.setGrants(nil)
            await daemon.setEnabled(false)
            return
        }
        // Core echoes every daemon report back, a failure included; only a
        // real off-to-on change may start a fresh round after a failure.
        guard turnedOn || !daemon.isEnabled else { return }
        let current = await currentGrants()
        if turnedOn, !current.allGranted {
            requestNextGrant(current)
        }
        daemon.reporter.setGrants(current)
        daemonGrants = current
        await daemon.setEnabled(true)
    }

    private func requestNextGrant(_ current: ComputerUseGrants) {
        let next: ComputerUseGrantRequest = current.accessibility == .granted ? .screenRecording : .accessibility
        screenRecordingRequestWaits = next == .accessibility && current.screenRecording != .granted
        computerUseLogger.info("asking for the \(String(describing: next), privacy: .public) grant")
        grants.request(next)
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
        // The switch may have turned off since this was queued.
        if screenRecordingRequestWaits, current.accessibility == .granted, state?.enabled == true {
            screenRecordingRequestWaits = false
            if current.screenRecording != .granted { requestNextGrant(current) }
        }
        daemon.reporter.setGrants(current)
        if current != daemonGrants {
            computerUseLogger.info("computer-use grants changed; restarting the daemon")
            daemonGrants = current
            // A failure from a call already in flight to the old daemon must
            // not restart its replacement too.
            staleRestartAt = now()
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
