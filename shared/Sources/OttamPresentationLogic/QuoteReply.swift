import CoreGraphics
import Foundation

/// Builds the message a quote reply sends: the highlighted passage as a
/// markdown block quote, or the diff lines commented on as a fenced snippet,
/// then the comment. The thread renders it with the same markdown engine as
/// any message, so nothing downstream knows it is a reply.
public enum QuoteReply {
    /// Past this the quote is cut and marked; a whole page of transcript is a
    /// pasted document, not a passage being replied to.
    public static let maximumQuoteLength = 2_000

    /// The quoted passage on one line, for the card header.
    public static func headerText(for quote: String) -> String {
        quote
            .split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
            .joined(separator: " ")
    }

    /// The diff lines a comment made in Review is about.
    public struct DiffLocation: Equatable, Codable, Sendable {
        /// Which version of the file `lines` counts in.
        public enum Side: String, Codable, Sendable {
            case old
            case new
        }

        public let path: String
        public let lines: ClosedRange<Int>
        public let side: Side
        /// The commit under review, or nil for the working tree's changes.
        public var commit: String?

        public init(path: String, lines: ClosedRange<Int>, side: Side, commit: String? = nil) {
            self.path = path
            self.lines = lines
            self.side = side
            self.commit = commit
        }

        /// `path:L12-14`, or `path:L12` for one line.
        public var label: String { path + lineSuffix }

        /// `label` without the file's folder.
        public var fileLabel: String { (path as NSString).lastPathComponent + lineSuffix }

        private var lineSuffix: String {
            lines.count == 1
                ? ":L\(lines.lowerBound)"
                : ":L\(lines.lowerBound)-\(lines.upperBound)"
        }
    }

    /// A reply waiting in the composer: a quoted transcript passage, or lines
    /// of a diff, and what was said about it.
    public struct Comment: Identifiable, Equatable, Codable, Sendable {
        public let id: UUID
        /// The passage, or the diff lines with their `+`, `-` and space markers.
        public let quote: String
        public let comment: String
        /// Where the quote is in a diff; nil for a transcript passage.
        public var location: DiffLocation?

        public init(id: UUID = UUID(), quote: String, comment: String, location: DiffLocation? = nil) {
            self.id = id
            self.quote = quote
            self.comment = comment
            self.location = location
        }
    }

    /// One comment's part of the message, or nil when it says nothing.
    public static func messageBody(for comment: Comment) -> String? {
        guard let location = comment.location else {
            return messageBody(quote: comment.quote, comment: comment.comment)
        }
        let note = comment.comment.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !note.isEmpty else { return nil }
        // A code span, so a path's underscores are not emphasis.
        var place = MarkdownFence.span(location.label)
        if location.side == .old { place += " (removed lines)" }
        if let commit = location.commit { place += " in commit `\(commit.prefix(12))`" }
        var snippet = comment.quote
        if snippet.count > maximumQuoteLength {
            snippet = String(snippet.prefix(maximumQuoteLength)) + "…"
        }
        return "\(place)\n\(MarkdownFence.fenced(snippet, hint: "diff"))\n\n\(note)"
    }

    /// A transcript reply's message body, or nil when there is no comment to send.
    public static func messageBody(quote: String, comment: String) -> String? {
        let comment = comment.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !comment.isEmpty else { return nil }
        var passage = quote.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !passage.isEmpty else { return comment }
        if passage.count > maximumQuoteLength {
            passage = String(passage.prefix(maximumQuoteLength))
                .trimmingCharacters(in: .whitespacesAndNewlines) + "…"
        }
        let quoted = passage
            .split(separator: "\n", omittingEmptySubsequences: false)
            .map { $0.trimmingCharacters(in: .whitespaces).isEmpty ? ">" : "> \($0)" }
            .joined(separator: "\n")
        return "\(quoted)\n\n\(comment)"
    }

    /// One message from the staged comments, in order, then the composer's
    /// own text. Nil when there is nothing to send.
    public static func messageBody(comments: [Comment], text: String) -> String? {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let parts = comments.compactMap(messageBody(for:))
            + (text.isEmpty ? [] : [text])
        return parts.isEmpty ? nil : parts.joined(separator: "\n\n")
    }

    /// A sent message as the transcript shows it: each line comment quotes
    /// its place above the note, without the diff lines the agent was sent.
    public static func transcriptBody(_ body: String) -> String {
        guard body.contains("```diff") else { return body }
        let lines = body.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline)
        var shown: [Substring] = []
        var index = 0
        while index < lines.count {
            if isPlace(lines[index]), index + 1 < lines.count, lines[index + 1].drop(while: { $0 == "`" }) == "diff",
               let close = fenceEnd(from: index + 1, in: lines), close + 2 < lines.count, lines[close + 1].isEmpty {
                shown.append("> " + lines[index])
                index = close + 1
                continue
            }
            // Text inside any other fence is not a comment, whatever it says.
            let end = fenceEnd(from: index, in: lines) ?? index
            shown += lines[index...end]
            index = end + 1
        }
        return shown.joined(separator: "\n")
    }

    /// Whether text is a diff location's label: a path ending in its lines.
    public static func isLineLabel(_ text: String) -> Bool {
        text.range(of: #".:L\d+(-\d+)?$"#, options: .regularExpression) != nil
    }

    /// Whether a line opens with a label in a code span.
    private static func isPlace(_ line: Substring) -> Bool {
        let delimiter = line.prefix { $0 == "`" }
        let rest = line.dropFirst(delimiter.count)
        guard !delimiter.isEmpty, let close = rest.range(of: delimiter) else { return false }
        return isLineLabel(rest[..<close.lowerBound].trimmingCharacters(in: .whitespaces))
    }

    /// The last line of the fence that opens at `start`, if one does: the line
    /// that closes it, or the text's last when none does.
    private static func fenceEnd(from start: Int, in lines: [Substring]) -> Int? {
        guard let open = fence(lines[start]), open.mark.first == "~" || !open.info.contains("`") else { return nil }
        return lines[(start + 1)...].firstIndex {
            guard let close = fence($0) else { return false }
            return close.mark.hasPrefix(open.mark) && close.info.allSatisfy(\.isWhitespace)
        } ?? lines.endIndex - 1
    }

    /// A line's backtick or tilde fence and what follows it.
    private static func fence(_ line: Substring) -> (mark: Substring, info: Substring)? {
        let text = line.drop { $0 == " " }
        guard line.count - text.count < 4, let first = text.first, first == "`" || first == "~" else { return nil }
        let mark = text.prefix { $0 == first }
        return mark.count >= 3 ? (mark, text.dropFirst(mark.count)) : nil
    }

    /// Where the reply surface sits relative to its selection.
    public enum Pin: Equatable, Sendable {
        /// Next to the selection, which is in view.
        case none
        /// The selection is above the visible band; the surface waits at its top.
        case top
        /// The selection is below the visible band; the surface waits at its bottom.
        case bottom
    }

    /// Which side of the selection the surface takes.
    public enum Side: Equatable, Sendable {
        case below
        case above
    }

    public struct Placement: Equatable, Sendable {
        public let origin: CGPoint
        public let pin: Pin
        public let side: Side

        public init(origin: CGPoint, pin: Pin, side: Side) {
            self.origin = origin
            self.pin = pin
            self.side = side
        }
    }

    /// Places a reply surface of `size` for the selection `anchor`, inside the
    /// unobscured `band`, all in top-left coordinates.
    ///
    /// Pass the `side` an earlier placement returned to keep it: the surface
    /// then clamps into the band rather than flipping across the selection
    /// while it scrolls. Without one, it goes below when that fits and above
    /// otherwise. Once the selection leaves the band it pins to the nearer edge.
    public static func placement(
        anchor: CGRect,
        band: CGRect,
        size: CGSize,
        side: Side? = nil,
        gap: CGFloat = 6,
        margin: CGFloat = 12
    ) -> Placement {
        let minX = band.minX + margin
        let x = max(minX, min(anchor.minX, band.maxX - margin - size.width))
        let minY = band.minY + margin
        let maxY = max(minY, band.maxY - margin - size.height)
        let below = anchor.maxY + gap
        let above = anchor.minY - gap - size.height
        let side = side ?? (below <= maxY ? .below : .above)
        if anchor.maxY <= band.minY {
            return Placement(origin: CGPoint(x: x, y: minY), pin: .top, side: side)
        }
        if anchor.minY >= band.maxY {
            return Placement(origin: CGPoint(x: x, y: maxY), pin: .bottom, side: side)
        }
        let y = side == .below ? below : above
        return Placement(origin: CGPoint(x: x, y: min(maxY, max(minY, y))), pin: .none, side: side)
    }
}
