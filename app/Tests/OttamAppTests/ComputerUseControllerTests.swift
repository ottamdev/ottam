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
        #expect(rig.grants.requests == [ControllerRig.missingScreen])
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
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

    @Test("the development flag turns core's switch on once core is up")
    func enableOnReady() async throws {
        let rig = ControllerRig(enableOnReady: true)
        rig.controller.coreBecameReady()
        try await eventually { await rig.core.sets == [ComputerUseSetParams(enabled: true)] }
        await rig.controller.settle()
        try await eventually { rig.daemonRig.daemon.state.isRunningState }
        #expect(rig.grants.requests == [ControllerRig.missingScreen])
        rig.controller.coreBecameReady()
        try await Task.sleep(for: .milliseconds(50))
        #expect(await rig.core.sets.count == 1)
    }

    @Test("UI-test runs never start a daemon")
    func suppressed() async throws {
        let rig = ControllerRig(suppressed: true)
        rig.controller.receive(.stateChanged(.state(revision: 0, enabled: true)))
        await rig.controller.settle()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.daemonRig.host.processes.isEmpty)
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
            routeAvailable: false
        )
    }
}

@MainActor
final class ControllerRig {
    nonisolated static let missingScreen = ComputerUseGrants(accessibility: .granted, screenRecording: .notGranted)
    nonisolated static let allGranted = ComputerUseGrants(accessibility: .granted, screenRecording: .granted)

    let daemonRig: ComputerUseDaemonTests.Rig
    let grants: FakeGrants
    let core: FakeCore
    let controller: ComputerUseController

    init(grants current: ComputerUseGrants = missingScreen, enableOnReady: Bool = false, suppressed: Bool = false) {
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
                get: { await core.get() },
                set: { await core.set($0) },
                subscribe: { _ in }
            ),
            grants: grants,
            enableOnReady: enableOnReady,
            suppressed: suppressed,
            now: { clock.now }
        )
    }
}

final class FakeGrants: ComputerUseGrantChecking {
    var current: ComputerUseGrants
    private(set) var requests: [ComputerUseGrants] = []

    init(current: ComputerUseGrants) {
        self.current = current
    }

    func check() -> ComputerUseGrants { current }
    func requestMissing(_ current: ComputerUseGrants) { requests.append(current) }
}

actor FakeCore {
    private var state = ComputerUseState.state(revision: 0, enabled: false)
    private(set) var sets: [ComputerUseSetParams] = []

    func get() -> ComputerUseState { state }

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
