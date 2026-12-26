import OttamBackendClient
import Testing

@testable import OttamWorkspaceLogic

@Suite("HarnessCleanupText")
struct HarnessCleanupTextTests {
    private func notice(_ cleanup: (engine: String, status: HarnessSessionCleanupStatus)...) -> String? {
        let names = ["codex.1": "Codex — Your setup", "codex.2": "Codex — Work", "agy.1": "Antigravity"]
        return HarnessCleanupText.failureNotice(
            cleanup.enumerated().map { index, item in
                HarnessSessionCleanup(
                    engineID: EngineID(item.engine),
                    agentSessionID: AgentSessionID("session-\(index)"),
                    status: item.status,
                    message: "adapter detail"
                )
            },
            displayName: { names[$0.rawValue] }
        )
    }

    @Test("an agent that deleted its copy, or cannot, is not worth a notice")
    func silent() {
        #expect(notice() == nil)
        #expect(notice((engine: "codex.1", status: .deleted), (engine: "agy.1", status: .unsupported)) == nil)
    }

    @Test("failures are told once per agent, by product name")
    func failures() {
        #expect(notice((engine: "agy.1", status: .failed)) == "Couldn’t delete Antigravity’s copy of 1 session.")
        #expect(
            notice(
                (engine: "codex.1", status: .failed),
                (engine: "agy.1", status: .failed),
                (engine: "codex.2", status: .failed),
                (engine: "codex.1", status: .deleted)
            ) == "Couldn’t delete Antigravity’s copy of 1 session. Couldn’t delete Codex’s copy of 2 sessions."
        )
    }

    @Test("an agent removed since never shows its internal id")
    func removedAgent() {
        #expect(
            notice((engine: "omp.01a272a8", status: .failed)) == "Couldn’t delete a removed agent’s copy of 1 session."
        )
    }
}
