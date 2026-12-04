import Foundation
import OttamBackendClient
import Testing
@testable import OttamApp

@MainActor
@Suite("ComputerUse controller")
struct ComputerUseControllerTests {
    @Test("a relaunch restores the switch without prompting")
    func restoresWithoutPrompting() async throws {
        let rig = ControllerRig()
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
        #expect(rig.grants.requests.isEmpty)
        try await eventually { await rig.daemonRig.reports.reports.last?.grants == ControllerRig.missingScreen }
    }

    @Test("turning it on asks for the missing grants")
    func turningOnPrompts() async throws {
        let rig = ControllerRig()
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: false)))
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: true)))
        await rig.controller.settle()
        #expect(rig.grants.requests == [.screenRecording])
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
    }

    @Test("with both grants missing, Screen Recording is asked for once Accessibility is granted")
    func screenRecordingWaitsForAccessibility() async throws {
        let rig = ControllerRig(grants: ControllerRig.missingBoth)
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: false)))
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: true)))
        // Back in Ottam with the Accessibility prompt still up.
        rig.controller.appBecameActive()
        await rig.controller.settle()
        #expect(rig.grants.requests == [.accessibility])
        rig.grants.current = ControllerRig.missingScreen
        rig.controller.appBecameActive()
        rig.controller.appBecameActive()
        await rig.controller.settle()
        #expect(rig.grants.requests == [.accessibility, .screenRecording])
    }

    @Test("turning it off, or a relaunch, leaves no Screen Recording request waiting")
    func waitingRequestEndsWithSwitch() async throws {
        let rig = ControllerRig(grants: ControllerRig.missingBoth)
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: false)))
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: true)))
        rig.controller.receive(.stateChanged(.state(revision: 2, enabled: false)))
        await rig.controller.settle()
        rig.grants.current = ControllerRig.missingScreen
        rig.controller.appBecameActive()
        await rig.controller.settle()
        #expect(rig.grants.requests == [.accessibility])

        let relaunched = ControllerRig(grants: ControllerRig.missingBoth)
        relaunched.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await relaunched.controller.settle()
        relaunched.grants.current = ControllerRig.missingScreen
        relaunched.controller.appBecameActive()
        await relaunched.controller.settle()
        #expect(relaunched.grants.requests.isEmpty)
    }

    @Test("a re-check queued before the switch turns off asks for nothing")
    func queuedRecheckAfterTurningOff() async throws {
        let rig = ControllerRig(grants: ControllerRig.missingBoth)
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: false)))
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: true)))
        await rig.controller.settle()
        rig.grants.current = ControllerRig.missingScreen
        rig.controller.appBecameActive()
        rig.controller.receive(.stateChanged(.state(revision: 2, enabled: false)))
        await rig.controller.settle()
        #expect(rig.grants.requests == [.accessibility])
    }

    @Test("turning it off stops the daemon and forgets the grants")
    func turningOffStops() async throws {
        let rig = ControllerRig()
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: false)))
        await rig.controller.settle()
        #expect(rig.daemonRig.daemon.state == .off)
        try await eventually { await rig.daemonRig.reports.reports.last?.grants == nil }
    }

    @Test("an older state is ignored")
    func staleRevision() async throws {
        let rig = ControllerRig()
        rig.controller.receive(.stateChanged(.state(revision: 2, enabled: true)))
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: false)))
        await rig.controller.settle()
        #expect(rig.daemonRig.daemon.isEnabled)
    }

    @Test("a grant that changed restarts the daemon")
    func changedGrantRestarts() async throws {
        let rig = ControllerRig()
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
        rig.grants.current = ControllerRig.allGranted
        rig.controller.receive(.grantFailure)
        await rig.controller.settle()
        try await eventually { rig.daemonRig.host.processes.count == 2 && rig.daemonRig.daemon.state.isRunningState }
        try await eventually { await rig.daemonRig.reports.reports.last?.grants == ControllerRig.allGranted }
        // A failure from a call still in flight to the old daemon.
        rig.controller.receive(.grantFailure)
        await rig.controller.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.daemonRig.host.processes.count == 2)
    }

    @Test("a failure with a grant still missing does not restart")
    func missingGrantKeepsDaemon() async throws {
        let rig = ControllerRig()
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
        rig.controller.receive(.grantFailure)
        await rig.controller.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.daemonRig.host.processes.count == 1)
    }

    @Test("a failure with every grant held restarts once per interval")
    func staleDenialRestartsRateLimited() async throws {
        let rig = ControllerRig(grants: ControllerRig.allGranted)
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
        rig.controller.receive(.grantFailure)
        await rig.controller.settle()
        try await eventually { rig.daemonRig.host.processes.count == 2 && rig.daemonRig.daemon.state.isRunningState }
        rig.controller.receive(.grantFailure)
        await rig.controller.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.daemonRig.host.processes.count == 2)
        rig.daemonRig.clock.advance(by: ComputerUseController.staleGrantRestartInterval)
        rig.controller.receive(.grantFailure)
        await rig.controller.settle()
        try await eventually { rig.daemonRig.host.processes.count == 3 }
    }

    @Test("hiding the cursor while on relaunches without the overlay")
    func cursorFollowsCore() async throws {
        let rig = ControllerRig()
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: true, showAgentCursor: false)))
        await rig.controller.settle()
        try await eventually { rig.daemonRig.host.processes.count == 2 && rig.daemonRig.daemon.state.isRunningState }
        #expect(rig.daemonRig.host.launches[1].arguments.contains("--no-overlay"))
    }

    @Test("Settings turning the switch on applies core's answer and prompts")
    func settingsTurnsOn() async throws {
        let rig = ControllerRig()
        rig.controller.coreBecameReady()
        try await eventually { rig.controller.state?.enabled == false }
        try await rig.controller.set(ComputerUseSetParams(enabled: true))
        await rig.controller.settle()
        #expect(await rig.core.sets == [ComputerUseSetParams(enabled: true)])
        #expect(rig.controller.state?.enabled == true)
        #expect(rig.grants.requests == [.screenRecording])
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
    }

    @Test("a failed first read is offered again instead of loading forever")
    func rereadAfterFailure() async throws {
        let rig = ControllerRig()
        await rig.core.failNextGet()
        rig.controller.coreBecameReady()
        try await eventually { rig.controller.readFailed }
        #expect(rig.controller.state == nil)
        rig.controller.reread()
        try await eventually { rig.controller.state?.enabled == false }
        #expect(!rig.controller.readFailed)
    }

    @Test("Settings sees core's answer before queued daemon work finishes")
    func stateLeadsTheQueue() async throws {
        let rig = ControllerRig()
        rig.controller.receive(.stateChanged(.state(revision: 3, enabled: false)))
        #expect(rig.controller.state?.revision == 3)
        rig.controller.receive(.stateChanged(.state(revision: 2, enabled: true)))
        #expect(rig.controller.state?.revision == 3)
    }

    @Test("Try Again starts a failed daemon without a change in core")
    func retryAfterFailure() async throws {
        let rig = ControllerRig()
        rig.daemonRig.host.readyError = ComputerUseDaemonError.notReady("no socket")
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually {
            if case .failed = rig.daemonRig.daemon.state { return true }
            return false
        }
        let launches = rig.daemonRig.host.processes.count
        rig.daemonRig.host.readyError = nil
        rig.controller.retry()
        await rig.controller.settle()
        try await eventually {
            rig.daemonRig.host.processes.count > launches && rig.daemonRig.daemon.state.isRunningState
        }
    }

    @Test("core echoing a failed daemon back does not start it again")
    func failureEchoDoesNotRelaunch() async throws {
        let rig = ControllerRig()
        rig.daemonRig.host.readyError = ComputerUseDaemonError.notReady("no socket")
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually {
            if case .failed = rig.daemonRig.daemon.state { return true }
            return false
        }
        let launches = rig.daemonRig.host.processes.count
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: true)))
        await rig.controller.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.daemonRig.host.processes.count == launches)
    }

    @Test("a change that lands while core's switch is read wins over the read")
    func changeDuringSeeding() async throws {
        let rig = ControllerRig()
        await rig.core.hold()
        rig.controller.coreBecameReady()
        try await eventually { await rig.core.waiting }
        rig.controller.receive(.stateChanged(.state(revision: 1, enabled: false)))
        await rig.core.release(.state(revision: 0, enabled: true))
        try await Task.sleep(for: .milliseconds(50))
        await rig.controller.settle()
        #expect(!rig.daemonRig.daemon.isEnabled)
        #expect(rig.grants.requests.isEmpty)
    }

    @Test("the daemon's Screen Recording reading wins over the app's stale one")
    func daemonReadingWins() async throws {
        let rig = ControllerRig(grants: ControllerRig.allGranted)
        rig.daemonRig.host.screenRecording = true
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
        await rig.controller.settle()
        // Revoked in System Settings: the app still reads granted.
        rig.daemonRig.host.screenRecording = false
        rig.controller.appBecameActive()
        await rig.controller.settle()
        try await eventually { rig.daemonRig.host.processes.count == 2 && rig.daemonRig.daemon.state.isRunningState }
        try await eventually { await rig.daemonRig.reports.reports.last?.grants == ControllerRig.missingScreen }
    }

    @Test("a new daemon's reading replaces the app's without a restart")
    func readyReadingNoRestart() async throws {
        // The app read Screen Recording before it was granted and never updates.
        let rig = ControllerRig(grants: ControllerRig.missingScreen)
        rig.daemonRig.host.screenRecording = true
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
        try await eventually { await rig.daemonRig.reports.reports.last?.grants == ControllerRig.allGranted }
        rig.controller.appBecameActive()
        await rig.controller.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.daemonRig.host.processes.count == 1)
    }

    @Test("a failed daemon check keeps its last reading and does not restart")
    func failedProbeKeepsReading() async throws {
        let rig = ControllerRig(grants: ControllerRig.missingScreen)
        rig.daemonRig.host.screenRecording = true
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await eventually { await rig.daemonRig.reports.reports.last?.grants == ControllerRig.allGranted }
        rig.daemonRig.host.screenRecording = nil
        rig.controller.appBecameActive()
        await rig.controller.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.daemonRig.host.processes.count == 1)
        #expect(await rig.daemonRig.reports.reports.last?.grants == ControllerRig.allGranted)
    }

    @Test("Revoke forgets the app's rule")
    func revoke() async throws {
        let rig = ControllerRig()
        try await rig.controller.revoke(bundleID: "com.apple.calculator")
        #expect(await rig.core.ruleSets == [ComputerUseSetAppRuleParams(bundleId: "com.apple.calculator")])
        #expect(rig.controller.state?.revision == 1)
    }

    @Test("an app reads as controlled a little past its last call, and not past a new core")
    func controlledApps() async throws {
        let rig = ControllerRig()
        let chat = ConversationID("chat")
        func change(_ apps: [String]) {
            rig.controller.receive(.controlChanged(ComputerUseControlChangedParams(conversationID: chat, apps: apps)))
        }
        change(["Calculator"])
        change([])
        #expect(rig.controller.controlledApps == [chat: ["Calculator"]])
        change(["TextEdit"])
        try await Task.sleep(for: ComputerUseController.controlLinger + .milliseconds(300))
        #expect(rig.controller.controlledApps == [chat: ["TextEdit"]], "a new call cancels the clearing")
        change([])
        try await eventually { rig.controller.controlledApps.isEmpty }
        change(["Calculator"])
        rig.controller.coreBecameReady()
        #expect(rig.controller.controlledApps.isEmpty)
    }

    @Test("UI-test runs never start a daemon")
    func suppressed() async throws {
        let rig = ControllerRig(suppressed: true)
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.daemonRig.host.processes.isEmpty)
        #expect(rig.controller.state?.enabled == true)
    }
}

// MARK: - Fakes

private extension ComputerUseDaemon.State {
    var isRunningState: Bool {
        if case .running = self { return true }
        return false
    }
}

private extension ComputerUseState {
    static func state(revision: UInt64, enabled: Bool, showAgentCursor: Bool = true) -> ComputerUseState {
        ComputerUseState(
            revision: revision,
            enabled: enabled,
            showAgentCursor: showAgentCursor,
            daemon: enabled ? .starting : .off,
            grants: ComputerUseGrants(accessibility: .unknown, screenRecording: .unknown),
            routeAvailable: false,
            appRules: []
        )
    }
}

@MainActor
final class ControllerRig {
    nonisolated static let missingBoth = ComputerUseGrants(accessibility: .notGranted, screenRecording: .notGranted)
    nonisolated static let missingScreen = ComputerUseGrants(accessibility: .granted, screenRecording: .notGranted)
    nonisolated static let allGranted = ComputerUseGrants(accessibility: .granted, screenRecording: .granted)

    let daemonRig: ComputerUseDaemonTests.Rig
    let grants: FakeGrants
    let core: FakeCore
    let controller: ComputerUseController

    init(grants current: ComputerUseGrants = missingScreen, suppressed: Bool = false) {
        let daemonRig = ComputerUseDaemonTests.Rig()
        let grants = FakeGrants(current: current)
        let core = FakeCore()
        let clock = daemonRig.clock
        self.daemonRig = daemonRig
        self.grants = grants
        self.core = core
        controller = ComputerUseController(
            daemon: daemonRig.daemon,
            core: ComputerUseCore(
                get: { try await core.get() },
                set: { await core.set($0) },
                setAppRule: { await core.setAppRule($0) },
                subscribe: { _ in }
            ),
            grants: grants,
            suppressed: suppressed,
            now: { clock.now }
        )
    }
}

final class FakeGrants: ComputerUseGrantChecking {
    var current: ComputerUseGrants
    private(set) var requests: [ComputerUseGrantRequest] = []

    init(current: ComputerUseGrants) {
        self.current = current
    }

    func check() -> ComputerUseGrants { current }
    func request(_ grant: ComputerUseGrantRequest) { requests.append(grant) }
}

actor FakeCore {
    private var state = ComputerUseState.state(revision: 0, enabled: false)
    private(set) var sets: [ComputerUseSetParams] = []
    private var held = false
    private var pending: CheckedContinuation<ComputerUseState, Never>?
    var waiting: Bool { pending != nil }

    /// The next `get` waits until `release` answers it.
    func hold() { held = true }

    func release(_ answer: ComputerUseState) {
        pending?.resume(returning: answer)
        pending = nil
    }

    /// The next `get` throws.
    private var failNext = false
    func failNextGet() { failNext = true }

    func get() async throws -> ComputerUseState {
        if failNext {
            failNext = false
            throw CancellationError()
        }
        guard held else { return state }
        held = false
        return await withCheckedContinuation { pending = $0 }
    }

    private(set) var ruleSets: [ComputerUseSetAppRuleParams] = []

    func setAppRule(_ params: ComputerUseSetAppRuleParams) -> ComputerUseState {
        ruleSets.append(params)
        state = .state(revision: state.revision + 1, enabled: state.enabled)
        return state
    }

    func set(_ params: ComputerUseSetParams) -> ComputerUseState {
        sets.append(params)
        state = .state(
            revision: state.revision + 1,
            enabled: params.enabled ?? state.enabled,
            showAgentCursor: params.showAgentCursor ?? state.showAgentCursor
        )
        return state
    }
}
