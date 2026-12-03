import AppKit
import OttamAccessibility
import OttamBackendClient
import OttamPresentationLogic
import SwiftUI

/// Where Review's line comments go: one conversation's composer, which sends
/// them with its next message.
@MainActor
struct DiffCommentStage {
    let chat: ChatWorkspaceModel
    let conversationID: ConversationID

    func comments(on path: String) -> [QuoteReply.Comment] {
        chat.stagedComments(in: conversationID).filter { $0.location?.path == path }
    }

    func add(_ comment: QuoteReply.Comment) {
        chat.stageComment(comment, in: conversationID)
    }
}

extension DiffFileText {
    /// What a comment on these text lines cites: their place in the diff and
    /// their text with its change markers. Nil when none of them is a diff line.
    func citation(of indices: ClosedRange<Int>, in path: String) -> (location: QuoteReply.DiffLocation, snippet: String)? {
        let numbered = indices.filter { lines[$0].displayNumber != nil }
        guard let first = numbered.first, let last = numbered.last else { return nil }
        // The file as it is now, unless every line was removed from it.
        let newLines = numbered.compactMap { lines[$0].newLine }
        let side: QuoteReply.DiffLocation.Side = newLines.isEmpty ? .old : .new
        let numbers = newLines.isEmpty ? numbered.compactMap { lines[$0].oldLine } : newLines
        guard let lowest = numbers.min(), let highest = numbers.max() else { return nil }
        let snippet = (first...last).compactMap { index -> String? in
            switch lines[index].kind {
            case .separator: "…"
            case .diff(.addition): "+" + content(of: index)
            case .diff(.deletion): "-" + content(of: index)
            case .diff(.context): " " + content(of: index)
            case .diff: nil
            }
        }
        return (.init(path: path, lines: lowest...highest, side: side), snippet.joined(separator: "\n"))
    }

    /// The text line a comment's dot sits beside: the first one it cites, or
    /// nil once the file no longer reads as it did there.
    func lineIndex(of comment: QuoteReply.Comment) -> Int? {
        guard let location = comment.location,
              let index = lines.firstIndex(where: {
                  (location.side == .old ? $0.oldLine : $0.newLine) == location.lines.lowerBound
              })
        else { return nil }
        let content = content(of: index)
        let stillCited = comment.quote.components(separatedBy: "\n").contains { $0.dropFirst() == content }
        return stillCited ? index : nil
    }

    private func content(of index: Int) -> String {
        (string.string as NSString).substring(with: lines[index].range)
    }
}

/// The popover's content: the lines' place and a note on them.
struct DiffCommentForm: View {
    let label: String
    let onAdd: (String) -> Void
    let onCancel: () -> Void

    @State private var note = ""
    @FocusState private var fieldFocused: Bool

    private var trimmedNote: String { note.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(label)
                .appFont(.codeMeta)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.head)
            TextField("Comment for the agent", text: $note, axis: .vertical)
                .appFont(.body)
                .lineLimit(2...6)
                .focused($fieldFocused)
                .onSubmit(add)
                .onKeyPress(.escape) {
                    onCancel()
                    return .handled
                }
                .accessibilityIdentifier(AccessibilityID.conversationToolsReviewCommentField)
            HStack {
                Spacer()
                Button("Cancel", action: onCancel)
                Button("Add to Message", action: add)
                    .buttonStyle(.borderedProminent)
                    .disabled(trimmedNote.isEmpty)
                    .accessibilityIdentifier(AccessibilityID.conversationToolsReviewCommentAdd)
            }
        }
        .padding(14)
        .frame(width: 320)
        // The popover's window takes the keyboard after this appears.
        .task {
            await Task.yield()
            fieldFocused = true
        }
    }

    private func add() {
        guard !trimmedNote.isEmpty else { return }
        onAdd(trimmedNote)
    }
}
