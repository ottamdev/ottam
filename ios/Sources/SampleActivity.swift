import Foundation
import OttamBackendClient
import OttamWorkspaceLogic

/// Stands in for a connection to Ottam on the Mac: core's own protocol fixtures,
/// plus a few rows for states the fixtures don't hold.
struct SampleActivity {
    var items: [SidebarConversationItem]
    var attention: AttentionReducer
    var transcripts: [ConversationID: [ConversationTranscriptItem]]

    static func load(from bundle: Bundle = .main, now: Date = .now) throws -> SampleActivity {
        let listed: ConversationListResult = try bundle.fixture("conversation-list-response")
        let detail: ConversationGetResult = try bundle.fixture("conversation-get-response")
        let page: ConversationListTranscriptResult = try bundle.fixture("conversation-list-transcript-response")
        var snapshot: AttentionListResult = try bundle.fixture("attention-list-response")

        let opened = detail.conversation.conversation
        func sample(_ id: ConversationID, _ title: String, minutesAgo: Double) -> ConversationSummary {
            var summary = opened
            summary.conversationID = id
            summary.title = title
            summary.updatedAt = now.addingTimeInterval(-60 * minutesAgo)
                .formatted(Date.ISO8601FormatStyle(includingFractionalSeconds: true))
            return summary
        }

        let waiting = sample(ConversationID("sample-waiting"), "Update the release notes", minutesAgo: 2)
        let running = sample(ConversationID("sample-running"), "Speed up the search index", minutesAgo: 6)
        let finished = snapshot.entries.map { sample($0.conversationID, $0.title, minutesAgo: 25) }
        snapshot.entries.append(AttentionEntry(
            workspaceID: waiting.workspaceID,
            conversationID: waiting.conversationID,
            state: .needsInput,
            reason: .permission,
            title: waiting.title,
            detail: "Wants to run git push origin release-notes"
        ))
        var attention = AttentionReducer()
        _ = attention.apply(snapshot: snapshot)

        let items = ([waiting, running] + finished + listed.conversations).map { summary in
            let state = attention.entries[summary.conversationID]?.state
            return SidebarConversationItem(
                summary: summary,
                needsAttention: state == .needsInput,
                isRunning: summary.conversationID == running.conversationID,
                isUnseen: state == .unseen
            )
        }

        let messages = detail.conversation.latestMessagePage.messages
        let transcript = messages.filter { $0.role == .user }.map(item(for:))
            + page.items.sorted { $0.position < $1.position }
            + [reply(in: opened.conversationID)]
            + messages.filter { $0.role == .system }.map(item(for:))
        return SampleActivity(
            items: items,
            attention: attention,
            transcripts: [opened.conversationID: transcript]
        )
    }

    private static func item(for message: ConversationMessage) -> ConversationTranscriptItem {
        ConversationTranscriptItem(
            itemID: message.messageID.rawValue,
            conversationID: message.conversationID,
            position: message.position,
            revision: 1,
            kind: .message,
            completion: .complete,
            createdAt: message.createdAt,
            updatedAt: message.createdAt,
            bodyPreview: message.body,
            bodyByteCount: UInt64(message.body.utf8.count),
            message: message
        )
    }

    private static func reply(in conversation: ConversationID) -> ConversationTranscriptItem {
        let body = """
            Routing should pick the engine **once**, when the run starts, and store it on the run.

            That way a retry goes back to the same engine, and changing the default only affects \
            new runs. `EngineRouter` is the one place that needs to know the rule.
            """
        return ConversationTranscriptItem(
            itemID: "sample-reply",
            conversationID: conversation,
            position: 6,
            revision: 1,
            kind: .assistantText,
            completion: .complete,
            createdAt: "2026-07-03T22:00:01.000Z",
            updatedAt: "2026-07-03T22:00:01.000Z",
            bodyPreview: body,
            bodyByteCount: UInt64(body.utf8.count)
        )
    }
}

private struct FixtureError: Error {
    var name: String
    var reason: String
}

private extension Bundle {
    func fixture<Value: Decodable>(_ name: String) throws -> Value {
        guard let url = url(forResource: name, withExtension: "json") else {
            throw FixtureError(name: name, reason: "not in the app bundle")
        }
        let response = try JSONDecoder().decode(ProtocolResponse<Value>.self, from: Data(contentsOf: url))
        guard let result = response.result else {
            throw FixtureError(name: name, reason: "has no result")
        }
        return result
    }
}
