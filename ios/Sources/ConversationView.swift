import OttamBackendClient
import SwiftUI

/// Placeholder: a read-only transcript.
struct ConversationView: View {
    let conversation: ConversationSummary
    let transcript: [ConversationTranscriptItem]

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 16) {
                ForEach(transcript, id: \.itemID) { item in
                    TranscriptRow(item: item)
                }
            }
            .padding()
        }
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .overlay {
            if transcript.isEmpty {
                ContentUnavailableView("No sample transcript", systemImage: "text.bubble")
            }
        }
        .navigationTitle(conversation.title)
        .navigationSubtitle(conversation.workingRoot.displayName)
        .navigationBarTitleDisplayMode(.inline)
    }
}

private struct TranscriptRow: View {
    let item: ConversationTranscriptItem

    var body: some View {
        switch item.kind {
        case .message:
            if let message = item.message {
                MessageRow(message: message)
            }
        case .assistantText:
            Text(markdown: item.bodyPreview)
                .spoken(as: "Agent")
        case .reasoning:
            Label(item.bodyPreview, systemImage: "brain")
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .spoken(as: "Reasoning")
        case .tool:
            if let tool = item.tool {
                ToolRow(tool: tool)
            }
        case .image, .plan, .permission, .gap, .runBoundary:
            // Not in the sample data; the designed transcript covers these.
            EmptyView()
        }
    }
}

private struct MessageRow: View {
    let message: ConversationMessage

    var body: some View {
        switch message.role {
        case .user:
            Text(message.body)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(.fill.secondary, in: .rect(cornerRadius: 18))
                .frame(maxWidth: .infinity, alignment: .trailing)
                .padding(.leading, 40)
                .spoken(as: "You")
        case .system:
            VStack(alignment: .leading, spacing: 2) {
                Text(message.body)
                if let note = message.note {
                    Text(note.excerpt)
                        .foregroundStyle(.secondary)
                }
            }
            .font(.subheadline)
            .spoken(as: "System")
        }
    }
}

private struct ToolRow: View {
    let tool: TranscriptTool

    var body: some View {
        Label {
            Text(tool.title ?? tool.name ?? "Tool")
                .font(tool.kind == "execute" ? .subheadline.monospaced() : .subheadline)
                .frame(maxWidth: .infinity, alignment: .leading)
        } icon: {
            Image(systemName: tool.kind == "execute" ? "terminal" : "wrench.and.screwdriver")
                .foregroundStyle(.secondary)
        }
        .padding(12)
        .background(.fill.quaternary, in: .rect(cornerRadius: 12))
        .spoken(as: tool.kind == "execute" ? "Command" : "Tool")
    }
}

private extension View {
    /// Makes an entry one VoiceOver element that says who or what it is from,
    /// which its layout only shows.
    func spoken(as source: LocalizedStringKey) -> some View {
        accessibilityElement(children: .combine)
            .accessibilityLabel { content in
                Text(source)
                content
            }
    }
}

private extension Text {
    /// Inline Markdown only; blocks need the designed transcript.
    init(markdown: String) {
        let options = AttributedString.MarkdownParsingOptions(
            interpretedSyntax: .inlineOnlyPreservingWhitespace
        )
        self.init((try? AttributedString(markdown: markdown, options: options)) ?? AttributedString(markdown))
    }
}
