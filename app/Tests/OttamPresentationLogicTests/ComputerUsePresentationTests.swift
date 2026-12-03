import OttamBackendClient
import Testing

@testable import OttamPresentationLogic

@Suite("Computer use presentation")
struct ComputerUsePresentationTests {
    private static let granted = ComputerUseGrants(accessibility: .granted, screenRecording: .granted)
    private static let missing = ComputerUseGrants(accessibility: .granted, screenRecording: .notGranted)

    private func state(
        _ daemon: ComputerUseDaemonStatus,
        grants: ComputerUseGrants = granted,
        failure: String? = nil
    ) -> ComputerUseState {
        ComputerUseState(
            revision: 1,
            enabled: daemon != .off,
            showAgentCursor: true,
            daemon: daemon,
            failure: failure,
            driverVersion: daemon == .ready ? "0.70.7" : nil,
            grants: grants,
            routeAvailable: daemon == .ready,
            appRules: []
        )
    }

    @Test("Ready needs a ready daemon and both grants")
    func ready() {
        #expect(ComputerUseStatusPresentation(state: state(.ready)).text == "Ready")
        #expect(ComputerUseStatusPresentation(state: state(.ready)).tone == .good)
        let missing = ComputerUseStatusPresentation(state: state(.ready, grants: Self.missing))
        #expect(missing.text == "Needs permissions")
        #expect(missing.tone == .problem)
        let unread = ComputerUseGrants(accessibility: .granted, screenRecording: .unknown)
        let checking = ComputerUseStatusPresentation(state: state(.ready, grants: unread))
        #expect(checking.text == "Checking permissions")
        #expect(checking.tone == .busy)
    }

    @Test("each daemon status reads distinctly")
    func statuses() {
        #expect(ComputerUseStatusPresentation(state: state(.off)).text == "Off")
        var unreported = state(.off)
        unreported.enabled = true
        #expect(ComputerUseStatusPresentation(state: unreported).text == "Not running")
        #expect(ComputerUseStatusPresentation(state: state(.starting)).tone == .busy)
        #expect(ComputerUseStatusPresentation(state: state(.unavailable)).tone == .problem)
    }

    @Test("a failure carries its reason and offers a retry")
    func failure() {
        let failed = ComputerUseStatusPresentation(state: state(.failed, failure: "exited with status 1"))
        #expect(failed.text == "Failed")
        #expect(failed.detail == "exited with status 1")
        #expect(failed.canRetry)
        #expect(!ComputerUseStatusPresentation(state: state(.ready)).canRetry)
        #expect(ComputerUseStatusPresentation(state: state(.starting, failure: "stale")).detail == nil)
    }

    @Test("the pane answers to permission words")
    func search() {
        let text = SettingsPane.computerUse.searchText()
        #expect(text.localizedCaseInsensitiveContains("accessibility"))
        #expect(text.localizedCaseInsensitiveContains("screen recording"))
        #expect(SettingsPane.computerUse.title == "Computer Use")
    }
}
