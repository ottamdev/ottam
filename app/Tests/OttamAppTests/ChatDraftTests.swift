import AppKit
import OttamBackendClient
import OttamLocalCore
import OttamPresentationLogic
import SwiftUI
import Testing
@testable import OttamApp

@MainActor
@Suite("Chat drafts")
struct ChatDraftTests {
    private let workspace = WorkspaceID("drafts")
    private let alpha = ConversationID("alpha")
    private let beta = ConversationID("beta")
    private let defaults = UserDefaults(suiteName: "chat-drafts-\(UUID())")!
    private let backend = DiffReviewModel(client: OttamCoreProcessClient(
        executableURL: URL(fileURLWithPath: "/nonexistent/ottam-core")
    ))

    private func makeModel() -> ChatWorkspaceModel {
        let model = ChatWorkspaceModel(defaults: defaults)
        model.configure(
            workspaceID: workspace, workspaceFiles: nil, projects: [], projectSummary: nil, backend: backend
        )
        return model
    }

    private func attachment(_ id: String, path: String) -> ConversationAttachment {
        ConversationAttachment(
            attachmentID: ConversationAttachmentID(id), kind: .image, mimeType: "image/png", byteCount: 1,
            width: 1, height: 1, path: path, sourceKind: .pasted, createdAt: "2026-12-04T00:00:00Z"
        )
    }

    @Test("each chat and New Chat keep their own draft across switches")
    func draftsAreIndependent() {
        let model = makeModel()
        model.selectedDraft.text = "new"
        model.select(alpha, backend: backend)
        #expect(model.selectedDraft.text.isEmpty)
        model.selectedDraft.text = "a"
        model.select(beta, backend: backend)
        #expect(model.selectedDraft.text.isEmpty)
        model.beginNewConversation(backend: backend)
        #expect(model.selectedDraft.text == "new")
        model.select(alpha, backend: backend)
        #expect(model.selectedDraft.text == "a")
    }

    @Test("drafts survive a relaunch, without images core has deleted")
    func relaunch() throws {
        let image = FileManager.default.temporaryDirectory.appending(path: "\(UUID()).png")
        try Data([1]).write(to: image)
        defer { try? FileManager.default.removeItem(at: image) }
        let kept = attachment("kept", path: image.path)
        let comment = QuoteReply.Comment(quote: "line", comment: "why?")

        let store = ChatDraftStore(defaults: defaults)
        let draft = store.draft(workspaceID: workspace, conversationID: alpha)
        draft.text = "a"
        draft.comments = [comment]
        draft.attachments = [kept, attachment("expired", path: "/nonexistent/expired.png")]
        store.draft(workspaceID: workspace, conversationID: nil).text = "new"
        store.save()

        let next = ChatDraftStore(defaults: defaults)
        let restored = next.draft(workspaceID: workspace, conversationID: alpha)
        // The composer checks when it shows the draft, and again on a send.
        restored.dropExpiredAttachments()
        #expect(restored.contents == ChatDraft.Contents(text: "a", attachments: [kept], comments: [comment]))
        #expect(restored.isMissingImages)
        #expect(next.draft(workspaceID: workspace, conversationID: nil).text == "new")
        #expect(next.draft(workspaceID: WorkspaceID("other"), conversationID: alpha).isEmpty)

        // Said once, not on every launch.
        next.save()
        let later = ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha)
        later.dropExpiredAttachments()
        #expect(!later.isMissingImages)
    }

    @Test("of two windows on one chat, the one edited last is saved")
    func twoWindows() async throws {
        let first = ChatDraftStore(defaults: defaults)
        let second = ChatDraftStore(defaults: defaults)
        let mine = first.draft(workspaceID: workspace, conversationID: alpha)
        let other = second.draft(workspaceID: workspace, conversationID: alpha)
        mine.text = "one"
        other.text = "two"
        mine.text = "three"
        first.save()
        second.save()
        #expect(ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha).text == "three")

        // Emptying one is an edit too: the other's pending save must not undo it.
        other.text = "four"
        mine.text = ""
        second.save()
        #expect(ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha).isEmpty)
    }

    @Test("accepting a message saves what was typed since at once")
    func acceptedWithMore() {
        let store = ChatDraftStore(defaults: defaults)
        let sending = store.draft(workspaceID: workspace, conversationID: nil)
        sending.text = "sent"
        _ = sending.beginSend()
        sending.text = "more"
        sending.endSend(accepted: true)
        #expect(ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: nil).text == "more")
        store.moveNewChat(to: beta, workspaceID: workspace)
        let next = ChatDraftStore(defaults: defaults)
        #expect(next.draft(workspaceID: workspace, conversationID: beta).text == "more")
        #expect(next.draft(workspaceID: workspace, conversationID: nil).isEmpty)
    }

    @Test("images of a message on its way count toward the limit")
    func sendingImagesCount() {
        let draft = ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha)
        draft.attachments = (0..<ChatAttachmentIntake.maximumAttachmentsPerMessage).map {
            attachment("\($0)", path: "/tmp/\($0).png")
        }
        _ = draft.beginSend()
        #expect(!draft.hasAttachmentRoom)
        draft.endSend(accepted: true)
        #expect(draft.hasAttachmentRoom)
    }

    @Test("a message whose project is gone waits for a choice and keeps the old one until then")
    func missingRoot() {
        let gone = WorkingRootSelection.project(projectID: ProjectID("gone"), sourceID: ProjectSourceID("gone"))
        let store = ChatDraftStore(defaults: defaults)
        let draft = store.draft(workspaceID: workspace, conversationID: nil)
        draft.text = "for the old project"
        draft.setup = ChatDraft.Setup(workingRoot: gone, createsWorktree: true, worktreeBase: .current)
        store.save()

        let model = makeModel()
        model.restoreNewChatSetup()
        #expect(model.newChatRootIsMissing)
        #expect(model.selectedDraft.setup?.workingRoot == gone)
        model.acceptNewChatRoot()
        #expect(!model.newChatRootIsMissing)
        #expect(model.selectedDraft.setup?.workingRoot == model.draftWorkingRoot)
    }

    @Test("a send takes the message and leaves the composer free for the next one")
    func accepted() {
        let store = ChatDraftStore(defaults: defaults)
        let draft = store.draft(workspaceID: workspace, conversationID: alpha)
        draft.text = "fix the bug"
        #expect(draft.beginSend()?.text == "fix the bug")
        #expect(draft.text.isEmpty)
        #expect(draft.beginSend() == nil)
        draft.text = "next"
        draft.endSend(accepted: true)
        draft.endSend(accepted: false)
        #expect(draft.text == "next")

        #expect(draft.beginSend()?.text == "next")
        // A crash now must not lose it, so it stays saved until core has it.
        store.save()
        #expect(ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha).text == "next")
        draft.endSend(accepted: true)
        // No `save()`: an emptied draft is cleared from storage at once.
        #expect(ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha).isEmpty)
    }

    @Test("a refused message returns ahead of what was typed since")
    func refused() {
        let draft = ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha)
        let image = attachment("image", path: "/tmp/image.png")
        draft.text = "first"
        draft.attachments = [image]
        _ = draft.beginSend()
        draft.text = "second"
        draft.endSend(accepted: false)
        #expect(draft.contents == ChatDraft.Contents(text: "first\nsecond", attachments: [image]))
    }

    @Test("a draft typed just before its window closes is still saved")
    func windowCloses() async throws {
        do {
            let store = ChatDraftStore(defaults: defaults)
            store.draft(workspaceID: workspace, conversationID: alpha).text = "last words"
        }
        func savedText() -> String {
            ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha).text
        }
        // The save's delay starts only once the main actor is free, so a busy
        // runner can outlast any fixed wait.
        for _ in 0..<300 where savedText().isEmpty {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(savedText() == "last words")
    }

    @Test("New Chat's message comes back with the worktree and branch it was written for")
    func restoredSetup() {
        let first = makeModel()
        first.restoreNewChatSetup()
        first.draftCreatesWorktree = true
        first.selectDraftWorktreeBase(.branch("refs/heads/feat/x"))
        first.selectedDraft.text = "in a worktree"
        NotificationCenter.default.post(name: NSApplication.willTerminateNotification, object: nil)

        let next = makeModel()
        #expect(!next.draftCreatesWorktree)
        next.restoreNewChatSetup()
        #expect(next.draftCreatesWorktree)
        #expect(next.draftWorktreeBaseSelection == .branch("refs/heads/feat/x"))

        // Without a message there is nothing to keep it for.
        next.selectedDraft.text = ""
        let empty = makeModel()
        empty.restoreNewChatSetup()
        #expect(!empty.draftCreatesWorktree)
    }

    @Test("saved drafts are listed by chat, so those of deleted chats can go")
    func savedChats() {
        let store = ChatDraftStore(defaults: defaults)
        store.draft(workspaceID: workspace, conversationID: alpha).text = "a"
        store.draft(workspaceID: workspace, conversationID: nil).text = "new"
        store.draft(workspaceID: WorkspaceID("other"), conversationID: beta).text = "b"
        // An upload is a draft before it has anything to save.
        store.draft(workspaceID: workspace, conversationID: beta).reserveIngest()
        #expect(store.draftedConversationIDs(in: workspace) == [alpha, beta])
        store.save()
        #expect(ChatDraftStore(defaults: defaults).draftedConversationIDs(in: workspace) == [alpha])
    }

    @Test("a first message's draft moves to the chat it created")
    func firstMessage() {
        let store = ChatDraftStore(defaults: defaults)
        let draft = store.draft(workspaceID: workspace, conversationID: nil)
        draft.text = "start"
        store.save()
        store.moveNewChat(to: alpha, workspaceID: workspace)
        #expect(store.draft(workspaceID: workspace, conversationID: alpha) === draft)
        #expect(draft.conversationID == alpha)
        #expect(store.draft(workspaceID: workspace, conversationID: nil).isEmpty)
        store.save()
        let next = ChatDraftStore(defaults: defaults)
        #expect(next.draft(workspaceID: workspace, conversationID: alpha).text == "start")
        #expect(next.draft(workspaceID: workspace, conversationID: nil).isEmpty)
    }

    @Test("a send that fails keeps the draft")
    func failedSend() async {
        let model = makeModel()
        model.selectedDraft.text = "keep me"
        let draft = model.selectedDraft
        _ = draft.beginSend()
        #expect(await !model.submit("keep me", backend: backend, settled: draft.endSend))
        #expect(model.selectedDraft.text == "keep me")
    }

    @Test("a deleted chat's draft goes for good and hands back its images")
    func deleted() {
        let store = ChatDraftStore(defaults: defaults)
        let draft = store.draft(workspaceID: workspace, conversationID: alpha)
        let image = attachment("image", path: "/tmp/image.png")
        draft.text = "gone"
        draft.attachments = [image]
        store.save()
        #expect(store.discard(alpha, workspaceID: workspace) == [image])
        draft.text = "a late edit"
        store.save()
        #expect(ChatDraftStore(defaults: defaults).draft(workspaceID: workspace, conversationID: alpha).isEmpty)
    }

    @Test("an image that finishes after a switch reports to the chat it was added in")
    func lateImage() async {
        let model = makeModel()
        model.select(alpha, backend: backend)
        let draft = model.selectedDraft
        draft.reserveIngest()
        draft.ingest(.data(Data("not an image".utf8)), sourceKind: .pasted, originPath: nil, model: model, backend: backend)
        model.select(beta, backend: backend)
        let deadline = ContinuousClock.now + .seconds(3)
        while draft.pendingIngests > 0, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(10))
        }
        #expect(draft.pendingIngests == 0)
        #expect(draft.attachmentNotice != nil)
        #expect(model.selectedDraft.attachmentNotice == nil)
    }

    @Test("quitting saves what was just typed")
    func quitting() {
        let store = ChatDraftStore(defaults: defaults)
        store.draft(workspaceID: workspace, conversationID: alpha).text = "just typed"
        NotificationCenter.default.post(name: NSApplication.willTerminateNotification, object: nil)
        let next = ChatDraftStore(defaults: defaults)
        #expect(next.draft(workspaceID: workspace, conversationID: alpha).text == "just typed")
    }

    @Test("undo works in a draft and never reaches back into another chat's")
    func undo() throws {
        func editor(_ draft: ChatDraft) -> MarkdownTextView {
            MarkdownTextView(
                markdown: Binding { draft.text } set: { draft.text = $0 },
                documentID: ObjectIdentifier(draft),
                isFocused: .constant(false), measuredHeight: .constant(18), placeholder: "", onSubmit: {}
            )
        }
        func textView(in view: NSView) -> NSTextView? {
            view as? NSTextView ?? view.subviews.lazy.compactMap { textView(in: $0) }.first
        }
        let store = ChatDraftStore(defaults: defaults)
        let first = store.draft(workspaceID: workspace, conversationID: alpha)
        let second = store.draft(workspaceID: workspace, conversationID: beta)
        second.text = "second"

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 300, height: 100), styleMask: [.titled], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let host = NSHostingView(rootView: editor(first))
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        let text = try #require(textView(in: host))
        window.makeFirstResponder(text)
        text.insertText("typed", replacementRange: text.selectedRange())
        #expect(first.text == "typed")
        #expect(text.undoManager?.canUndo == true)

        host.rootView = editor(second)
        host.layoutSubtreeIfNeeded()
        #expect(text.string == "second")
        #expect(text.undoManager?.canUndo == false)
        #expect(text.selectedRange() == NSRange(location: 6, length: 0))

        // Edit > Undo sends `undo:` down the responder chain.
        text.insertText("!", replacementRange: text.selectedRange())
        text.breakUndoCoalescing()
        #expect(second.text == "second!")
        #expect(text.tryToPerform(Selector(("undo:")), with: nil))
        #expect(second.text == "second")
        #expect(first.text == "typed")

        // A send empties the same draft. Undoing into the old text threw.
        text.insertText("!", replacementRange: text.selectedRange())
        _ = second.beginSend()
        host.rootView = editor(second)
        host.layoutSubtreeIfNeeded()
        #expect(text.string.isEmpty)
        #expect(text.undoManager?.canUndo == false)
        #expect(text.undoManager?.canRedo == false)
        _ = text.tryToPerform(Selector(("undo:")), with: nil)
        #expect(second.text.isEmpty)
    }

    @Test("New Chat keeps the Worktree choice of an unsent message only")
    func worktreeChoice() {
        let model = makeModel()
        model.draftCreatesWorktree = true
        model.selectedDraft.text = "in a worktree"
        model.select(alpha, backend: backend)
        model.beginNewConversation(backend: backend)
        #expect(model.draftCreatesWorktree)
        model.selectedDraft.text = ""
        model.beginNewConversation(backend: backend)
        #expect(!model.draftCreatesWorktree)
    }
}
