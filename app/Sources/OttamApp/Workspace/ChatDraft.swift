import AppKit
import Foundation
import Observation
import OSLog
import OttamBackendClient
import OttamLocalCore
import OttamPresentationLogic
import OttamWorkspaceLogic

/// What one chat's composer holds and has not sent. An object per chat, so
/// typing redraws only the composer and an upload lands in the chat it was
/// started in, whichever chat is on screen when it finishes.
@MainActor
@Observable
final class ChatDraft {
    struct Contents: Codable, Equatable {
        var text = ""
        var attachments: [ConversationAttachment] = []
        var comments: [QuoteReply.Comment] = []

        var isEmpty: Bool {
            text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                && attachments.isEmpty && comments.isEmpty
        }

        func followed(by later: Contents) -> Contents {
            Contents(
                text: [text, later.text].filter { !$0.isEmpty }.joined(separator: "\n"),
                attachments: attachments + later.attachments,
                comments: comments + later.comments
            )
        }
    }

    /// Where New Chat's message is to run.
    struct Setup: Codable, Equatable {
        var workingRoot: WorkingRootSelection
        var createsWorktree: Bool
        var worktreeBase: WorktreeBaseSelection
    }

    fileprivate struct Saved: Codable {
        var contents = Contents()
        var setup: Setup?
    }

    let workspaceID: WorkspaceID?
    /// Nil for New Chat. Its first send makes the draft the created chat's.
    fileprivate(set) var conversationID: ConversationID?

    var text: String { didSet { if text != oldValue { onChange(false) } } }
    var attachments: [ConversationAttachment] {
        didSet { if attachments != oldValue { onChange(false) } }
    }
    /// Quote replies and line comments that go out ahead of the text.
    var comments: [QuoteReply.Comment] { didSet { if comments != oldValue { onChange(false) } } }
    /// New Chat's only. Kept with its message, so the message cannot come back
    /// without the worktree it was written for.
    @ObservationIgnored var setup: Setup? { didSet { if setup != oldValue { onChange(false) } } }
    /// Taken by a send that core has not accepted yet. Saved with the rest, so
    /// a crash mid-send loses nothing.
    @ObservationIgnored private var sending: Contents?

    /// A problem with an image the reader may not have been there to see.
    var attachmentNotice: String?
    /// Core deleted an image this was written about. The message waits until
    /// the reader attaches another or accepts going without.
    var isMissingImages = false
    /// Images still being normalized or uploaded.
    private(set) var pendingIngests = 0
    @ObservationIgnored private var ingestQueue: [PendingIngest] = []
    @ObservationIgnored private var ingestTask: Task<Void, Never>?
    /// Its chat was deleted: nothing more is saved, and late uploads go back.
    @ObservationIgnored fileprivate var isDiscarded = false
    /// Passed whether to save at once rather than when typing pauses.
    @ObservationIgnored fileprivate var onChange: (_ saveNow: Bool) -> Void = { _ in }

    fileprivate init(workspaceID: WorkspaceID?, conversationID: ConversationID?, saved: Saved) {
        self.workspaceID = workspaceID
        self.conversationID = conversationID
        text = saved.contents.text
        attachments = saved.contents.attachments
        comments = saved.contents.comments
        setup = saved.setup
    }

    /// What the composer shows.
    var contents: Contents { Contents(text: text, attachments: attachments, comments: comments) }

    /// With what a send took and may still give back.
    fileprivate var unsent: Contents { sending?.followed(by: contents) ?? contents }

    fileprivate var saved: Saved { Saved(contents: unsent, setup: setup) }

    var isEmpty: Bool { unsent.isEmpty && pendingIngests == 0 }

    // MARK: - Sending

    /// Takes the message out of the composer, which stays free for the next
    /// one. Nil when there is none, or one is already on its way.
    func beginSend() -> Contents? {
        guard sending == nil, !contents.isEmpty else { return nil }
        let taken = contents
        sending = taken
        text = ""
        attachments = []
        comments = []
        return taken
    }

    /// A refused message returns ahead of anything typed since. Only the first
    /// call after `beginSend` counts.
    func endSend(accepted: Bool) {
        guard let taken = sending else { return }
        sending = nil
        if accepted {
            attachmentNotice = nil
            // A crash must not bring the sent message back as a draft.
            onChange(true)
        } else {
            let restored = taken.followed(by: contents)
            text = restored.text
            attachments = restored.attachments
            comments = restored.comments
        }
    }

    // MARK: - Attachment intake

    static let attachmentLogger = Logger(
        subsystem: Bundle.main.bundleIdentifier ?? "dev.ottam.Ottam",
        category: "ChatAttachments"
    )

    private struct PendingIngest {
        let source: ChatAttachmentIntake.ChatAttachmentSource
        let sourceKind: ConversationAttachmentSourceKind
        let originPath: String?
    }

    /// Core deletes an unsent image after a day, whenever it next sweeps
    /// (`sweep_attachments`), so this runs when a draft is shown and again
    /// before it is sent.
    func dropExpiredAttachments() {
        let kept = attachments.filter { FileManager.default.fileExists(atPath: $0.path) }
        guard kept.count < attachments.count else { return }
        attachments = kept
        isMissingImages = true
    }

    /// Cards already on screen plus images still being normalized or uploaded.
    /// Counting only the former would let a ten-image drop start ten uploads
    /// that `claim` then rejects as a batch, losing the whole message. Those of
    /// a message on its way count too, since a refusal brings them back.
    var hasAttachmentRoom: Bool {
        unsent.attachments.count + pendingIngests < ChatAttachmentIntake.maximumAttachmentsPerMessage
    }

    /// Holds a slot while a dropped item loads, so Return cannot submit before
    /// the image is in.
    func reserveIngest() { pendingIngests += 1 }
    func releaseIngest() { pendingIngests -= 1 }

    /// Normalizes and uploads through one FIFO. This preserves the order of a
    /// multi-file picker/drop and makes the aggregate byte check deterministic.
    /// The caller reserved the slot.
    func ingest(
        _ source: ChatAttachmentIntake.ChatAttachmentSource,
        sourceKind: ConversationAttachmentSourceKind,
        originPath: String?,
        model: ChatWorkspaceModel,
        backend: DiffReviewModel
    ) {
        attachmentNotice = nil
        ingestQueue.append(PendingIngest(source: source, sourceKind: sourceKind, originPath: originPath))
        guard ingestTask == nil else { return }
        ingestTask = Task {
            while !ingestQueue.isEmpty {
                await ingest(ingestQueue.removeFirst(), model: model, backend: backend)
                releaseIngest()
            }
            ingestTask = nil
        }
    }

    private func ingest(_ request: PendingIngest, model: ChatWorkspaceModel, backend: DiffReviewModel) async {
        guard !isDiscarded else { return }
        do {
            // Off the main actor: decode, downscale, re-encode.
            let payload = try await Task.detached(priority: .userInitiated) {
                try ChatAttachmentIntake.payload(for: request.source)
            }.value
            Self.attachmentLogger.notice(
                """
                normalized attachment: mime=\(payload.mimeType, privacy: .public) \
                bytes=\(payload.data.count, privacy: .public) \
                pixels=\(payload.pixelWidth, privacy: .public)x\(payload.pixelHeight, privacy: .public)
                """
            )
            // Checked after normalizing, because the payload's size is what
            // `claim` will weigh — not the source file's.
            let total = unsent.attachments.reduce(0) { $0 + Int($1.byteCount) }
            guard total + payload.data.count <= ChatAttachmentIntake.maximumByteCountPerMessage else {
                report("These images total more than one message can carry. Remove one and try again.", model: model)
                return
            }
            let attachment = try await model.ingestAttachment(
                payload,
                sourceKind: request.sourceKind,
                originPath: request.originPath,
                workspaceID: workspaceID,
                backend: backend
            )
            if isDiscarded {
                await model.discardAttachment(attachment, workspaceID: workspaceID, backend: backend)
            } else {
                attachments.append(attachment)
                isMissingImages = false
                report(nil, model: model)
            }
        } catch {
            Self.attachmentLogger.error("failed to attach image: \(error.localizedDescription, privacy: .public)")
            report(error.localizedDescription, model: model)
        }
    }

    /// Beside the chat on screen if it is this one, else kept for the return.
    private func report(_ problem: String?, model: ChatWorkspaceModel) {
        if model.selectedDraft === self {
            model.reportAttachmentProblem(problem)
        } else if let problem {
            attachmentNotice = problem
        }
    }
}

/// A window's drafts, saved as they change so they outlast a relaunch. Two
/// windows on one chat keep a draft each, and the one edited last is saved.
@MainActor
final class ChatDraftStore: NSObject {
    private struct Key: Hashable {
        let workspaceID: WorkspaceID?
        let conversationID: ConversationID?
    }

    private struct StorageSlot: Hashable {
        let defaults: ObjectIdentifier
        let key: String
    }

    private static let newChatKey = "new"
    /// The draft edited last for each slot, in any window. Only it may write
    /// there: another window's pending save holds older text.
    private static var lastEdited: [StorageSlot: ObjectIdentifier] = [:]

    private let defaults: UserDefaults
    private var drafts: [Key: ChatDraft] = [:]
    private var unsaved: [ChatDraft] = []
    private var saveTask: Task<Void, Never>?

    init(defaults: UserDefaults) {
        self.defaults = defaults
        super.init()
        NotificationCenter.default.addObserver(
            self, selector: #selector(save), name: NSApplication.willTerminateNotification, object: nil
        )
    }

    private static func storagePrefix(_ workspaceID: WorkspaceID) -> String {
        "chat.draft.\(workspaceID.rawValue)."
    }

    private static func storageKey(workspaceID: WorkspaceID, conversationID: ConversationID?) -> String {
        storagePrefix(workspaceID) + (conversationID?.rawValue ?? newChatKey)
    }

    func draft(workspaceID: WorkspaceID?, conversationID: ConversationID?) -> ChatDraft {
        let key = Key(workspaceID: workspaceID, conversationID: conversationID)
        if let draft = drafts[key] { return draft }
        let saved = workspaceID
            .flatMap { defaults.data(forKey: Self.storageKey(workspaceID: $0, conversationID: conversationID)) }
            .flatMap { try? JSONDecoder().decode(ChatDraft.Saved.self, from: $0) }
        let draft = ChatDraft(workspaceID: workspaceID, conversationID: conversationID, saved: saved ?? .init())
        draft.onChange = { [weak self, weak draft] saveNow in
            guard let self, let draft else { return }
            self.scheduleSave(of: draft, now: saveNow)
        }
        drafts[key] = draft
        return draft
    }

    /// New Chat's first message created `conversationID`, whose composer takes
    /// over with anything typed or still uploading since.
    func moveNewChat(to conversationID: ConversationID, workspaceID: WorkspaceID) {
        guard let draft = drafts.removeValue(forKey: Key(workspaceID: workspaceID, conversationID: nil)) else { return }
        draft.conversationID = conversationID
        draft.setup = nil
        drafts[Key(workspaceID: workspaceID, conversationID: conversationID)] = draft
        // Under its new key before it leaves the old one.
        scheduleSave(of: draft, now: true)
        let newChat = slot(workspaceID: workspaceID, conversationID: nil)
        if Self.lastEdited[newChat] == ObjectIdentifier(draft) { defaults.removeObject(forKey: newChat.key) }
    }

    /// Forgets a deleted chat's draft and returns the images it held.
    @discardableResult
    func discard(_ conversationID: ConversationID, workspaceID: WorkspaceID?) -> [ConversationAttachment] {
        let draft = draft(workspaceID: workspaceID, conversationID: conversationID)
        draft.isDiscarded = true
        drafts[Key(workspaceID: workspaceID, conversationID: conversationID)] = nil
        if let workspaceID {
            defaults.removeObject(forKey: Self.storageKey(workspaceID: workspaceID, conversationID: conversationID))
        }
        return draft.unsent.attachments
    }

    /// The chats with a draft, saved or only an upload so far.
    func draftedConversationIDs(in workspaceID: WorkspaceID) -> Set<ConversationID> {
        let prefix = Self.storagePrefix(workspaceID)
        let saved = defaults.dictionaryRepresentation().keys
            .filter { $0.hasPrefix(prefix) }
            .map { String($0.dropFirst(prefix.count)) }
            .filter { $0 != Self.newChatKey }
            .map { ConversationID($0) }
        let open = drafts
            .filter { $0.key.workspaceID == workspaceID && !$0.value.isEmpty }
            .compactMap(\.key.conversationID)
        return Set(saved).union(open)
    }

    private func slot(workspaceID: WorkspaceID, conversationID: ConversationID?) -> StorageSlot {
        StorageSlot(
            defaults: ObjectIdentifier(defaults),
            key: Self.storageKey(workspaceID: workspaceID, conversationID: conversationID)
        )
    }

    private func scheduleSave(of draft: ChatDraft, now: Bool) {
        guard let workspaceID = draft.workspaceID else { return }
        Self.lastEdited[slot(workspaceID: workspaceID, conversationID: draft.conversationID)] = ObjectIdentifier(draft)
        if !unsaved.contains(where: { $0 === draft }) { unsaved.append(draft) }
        if now || draft.unsent.isEmpty { return save() }
        guard saveTask == nil else { return }
        // Holds the store: its window may close before this runs.
        saveTask = Task {
            try? await Task.sleep(for: .milliseconds(500))
            guard !Task.isCancelled else { return }
            save()
        }
    }

    @objc func save() {
        saveTask?.cancel()
        saveTask = nil
        for draft in unsaved where !draft.isDiscarded {
            guard let workspaceID = draft.workspaceID else { continue }
            let slot = slot(workspaceID: workspaceID, conversationID: draft.conversationID)
            guard Self.lastEdited[slot] == ObjectIdentifier(draft) else { continue }
            if draft.unsent.isEmpty {
                defaults.removeObject(forKey: slot.key)
            } else if let data = try? JSONEncoder().encode(draft.saved) {
                defaults.set(data, forKey: slot.key)
            }
        }
        unsaved.removeAll()
    }
}
