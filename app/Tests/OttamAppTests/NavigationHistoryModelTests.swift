import Foundation
import OttamBackendClient
import OttamCore
import OttamLocalCore
import Testing
@testable import OttamApp

@MainActor
@Suite("Navigation history in a window")
struct NavigationHistoryModelTests {
    private let workspace = WorkspaceID("navigation")
    private let alpha = ConversationID("alpha")
    private let beta = ConversationID("beta")
    private let gamma = ConversationID("gamma")
    private let defaults = UserDefaults(suiteName: "navigation-\(UUID())")!
    private let backend = DiffReviewModel(client: OttamCoreProcessClient(
        executableURL: URL(fileURLWithPath: "/nonexistent/ottam-core")
    ))

    private func makeModel(_ ids: [ConversationID]) -> ChatWorkspaceModel {
        let model = ChatWorkspaceModel(defaults: defaults)
        model.configure(
            workspaceID: workspace, workspaceFiles: nil, projects: [], projectSummary: nil, backend: backend
        )
        model.apply(conversations: ids.map(summary))
        return model
    }

    private func summary(_ id: ConversationID) -> ConversationSummary {
        ConversationSummary(
            conversationID: id, workspaceID: workspace,
            workingRoot: WorkingRootSummary(kind: .workspaceFiles, displayName: "Workspace files",
                                            canonicalPath: "/tmp/workspace/files", availability: .available),
            title: id.rawValue, createdAt: "2026-12-05T00:00:00Z", updatedAt: "2026-12-05T00:00:00Z",
            alwaysAllowToolActions: false
        )
    }

    @Test("Back and Forward retrace conversations and New Chat")
    func retrace() {
        let model = makeModel([alpha, beta])
        model.select(alpha, backend: backend)
        model.select(beta, backend: backend)
        model.beginNewConversation(backend: backend)

        model.goBack(backend: backend)
        #expect(model.currentPlace == .conversation(beta))
        model.goBack(backend: backend)
        #expect(model.currentPlace == .conversation(alpha))
        model.goForward(backend: backend)
        model.goForward(backend: backend)
        #expect(model.currentPlace == .newChat)
        #expect(!model.canGoForward)
    }

    @Test("restoring the window's selection records nothing")
    func restoreRecordsNothing() {
        let model = makeModel([alpha])
        model.select(alpha, backend: backend, recordsHistory: false)
        #expect(!model.canGoBack)
    }

    @Test("a draft promoted by its first send leaves no New Chat behind")
    func promotedDraft() {
        let model = makeModel([alpha, beta])
        model.select(alpha, backend: backend)
        model.beginNewConversation(backend: backend)
        // As a first send does: the conversation core made becomes the selection.
        model.apply(conversations: [alpha, beta, gamma].map(summary))
        model.selectSubmittedConversation(gamma)

        model.goBack(backend: backend)
        #expect(model.currentPlace == .conversation(alpha))
        model.goForward(backend: backend)
        #expect(model.currentPlace == .conversation(gamma))
    }

    @Test("leaving New Chat while its first send is pending keeps where the user went")
    func moveDuringPendingSend() {
        let model = makeModel([alpha, beta])
        model.select(alpha, backend: backend)
        model.beginNewConversation(backend: backend)
        model.select(beta, backend: backend)
        // Core accepts the send: its conversation takes the selection back.
        model.apply(conversations: [alpha, beta, gamma].map(summary))
        model.selectSubmittedConversation(gamma)

        #expect(model.currentPlace == .conversation(gamma))
        model.goBack(backend: backend)
        #expect(model.currentPlace == .conversation(beta))
    }

    @Test("a conversation no longer listed is skipped")
    func skipsUnlisted() {
        let model = makeModel([alpha, beta])
        model.select(alpha, backend: backend)
        model.select(beta, backend: backend)
        model.beginNewConversation(backend: backend)
        model.apply(conversations: [summary(alpha)])

        #expect(model.canGoBack)
        model.goBack(backend: backend)
        #expect(model.currentPlace == .conversation(alpha))
    }

    @Test("re-selecting the current conversation records nothing")
    func reselect() {
        let model = makeModel([alpha])
        model.select(alpha, backend: backend)
        model.select(alpha, backend: backend)
        model.goBack(backend: backend)
        #expect(model.currentPlace == .newChat)
        #expect(!model.canGoBack)
    }
}
