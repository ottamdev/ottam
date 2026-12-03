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
    /// The commit whose lines are on screen. A comment on it keeps it, since
    /// its line numbers are the commit's, not the working tree's.
    private(set) var commit: String?

    func reviewing(_ target: ReviewTarget) -> DiffCommentStage {
        var stage = self
        if case .commit(let sha, _) = target.shown { stage.commit = sha } else { stage.commit = nil }
        return stage
    }

    func comments(on path: String) -> [QuoteReply.Comment] {
        chat.stagedComments(in: conversationID).filter {
            $0.location?.path == path && $0.location?.commit == commit
        }
    }

    func add(_ comment: QuoteReply.Comment) {
        var comment = comment
        comment.location?.commit = commit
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
        let snippet = (first...last).compactMap(quotedLine)
        return (.init(path: path, lines: lowest...highest, side: side), snippet.joined(separator: "\n"))
    }

    /// The text lines a comment's bar runs beside, or nil once the first line
    /// it cites no longer reads as it did.
    func lineIndices(of comment: QuoteReply.Comment) -> ClosedRange<Int>? {
        guard let location = comment.location else { return nil }
        let number = location.side == .old ? \Line.oldLine : \Line.newLine
        // The quoted lines that count in the cited version of the file.
        let markers = location.side == .old ? "-" : "+ "
        let quoted = comment.quote.components(separatedBy: "\n")
        func counts(_ line: String) -> Bool { line.first.map(markers.contains) == true }
        guard var first = lines.firstIndex(where: { $0[keyPath: number] == location.lines.lowerBound }),
              let firstQuoted = quoted.firstIndex(where: counts),
              let lastQuoted = quoted.lastIndex(where: counts),
              quoted[firstQuoted].dropFirst() == content(of: first)[...]
        else { return nil }
        var last = lines.lastIndex { $0[keyPath: number] == location.lines.upperBound } ?? first
        // Removed lines quoted at either end have no number there.
        for line in quoted[..<firstQuoted].reversed() {
            guard first > 0, quotedLine(first - 1) == line else { break }
            first -= 1
        }
        for line in quoted[(lastQuoted + 1)...] {
            guard last + 1 < lines.count, quotedLine(last + 1) == line else { break }
            last += 1
        }
        return first...max(first, last)
    }

    /// A text line as a comment quotes it, with its change marker.
    private func quotedLine(_ index: Int) -> String? {
        switch lines[index].kind {
        case .separator: "…"
        case .diff(.addition): "+" + content(of: index)
        case .diff(.deletion): "-" + content(of: index)
        case .diff(.context): " " + content(of: index)
        case .diff: nil
        }
    }

    private func content(of index: Int) -> String {
        (string.string as NSString).substring(with: lines[index].range)
    }
}

/// The popover's content: the lines' place and a note on them, laid out like
/// the transcript's reply card.
struct DiffCommentForm: View {
    let location: QuoteReply.DiffLocation
    let onAdd: (String) -> Void
    let onCancel: () -> Void

    @State private var note = ""
    @FocusState private var fieldFocused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Capsule()
                    .fill(.tertiary)
                    .frame(width: 2.5, height: 14)
                // The file's card names its folder.
                Text(location.fileLabel)
                    .appFont(.codeMeta)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.head)
                    .help(location.label)
            }
            QuoteReplyField(
                prompt: "Comment for the agent",
                text: $note,
                focused: $fieldFocused,
                fieldIdentifier: AccessibilityID.conversationToolsReviewCommentField,
                addIdentifier: AccessibilityID.conversationToolsReviewCommentAdd,
                onAdd: add,
                onCancel: onCancel
            )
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
        let note = note.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !note.isEmpty else { return }
        onAdd(note)
    }
}
