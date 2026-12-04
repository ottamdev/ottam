import AppKit
import OttamCore

/// Each Review file's highlighted text, built once per file version and
/// typography.
///
/// Deliberately not `@Observable`, and deliberately not a member of
/// `DiffReviewModel`'s observable surface. A file view asks for its text while
/// SwiftUI updates it, so a cache miss is a *write* during a view update; left
/// observable, it would invalidate every view that had already read the cache.
///
/// A new snapshot keeps the text of files it did not change, so their
/// selection, sideways scroll and search survive another file's edit.
@MainActor
final class DiffHighlightStore {
    private struct Entry {
        let file: CoreDiffFile
        let text: DiffFileText
    }

    private var cache: [String: Entry] = [:]

    func text(for file: CoreDiffFile, typography: AppTypography.Resolution) -> DiffFileText {
        if let cached = cache[file.path], cached.text.typography == typography {
            return cached.text
        }
        let text = DiffFileText(file: file, typography: typography)
        cache[file.path] = Entry(file: file, text: text)
        return text
    }

    /// Keeps the text of the files `files` still holds unchanged, so a file
    /// view sees the same text and leaves its selection alone. Compared
    /// here, once per snapshot, rather than on every view update.
    func retain(_ files: [CoreDiffFile]) {
        var current: [String: CoreDiffFile] = [:]
        for file in files { current[file.path] = file }
        cache = cache.filter { path, entry in current[path] == entry.file }
    }

    func invalidate() {
        cache.removeAll(keepingCapacity: true)
    }
}

/// One Review file as a single attributed string, one text line per diff
/// row, with the map from text lines back to diff line numbers that the
/// gutter draws and line comments cite.
///
/// A class so a file view can tell by identity whether its text changed.
@MainActor
final class DiffFileText {
    struct Line: Equatable {
        enum Kind: Equatable {
            /// Unchanged lines the diff leaves out, drawn as one label line.
            case separator(count: Int)
            case diff(CoreDiffLineKind)
        }

        let kind: Kind
        let oldLine: Int?
        let newLine: Int?
        /// The line's characters, without its terminating newline.
        let range: NSRange

        /// The number the gutter shows: a deleted line's old number, otherwise
        /// its new one.
        var displayNumber: Int? {
            kind == .diff(.deletion) ? oldLine : (newLine ?? oldLine)
        }
    }

    /// Past this, tokenizing costs more than the highlighting is worth;
    /// minified or generated lines fall back to plain attribution.
    static let maximumHighlightedLineLength = 2_000

    let typography: AppTypography.Resolution
    let string: NSAttributedString
    let lines: [Line]
    let metrics: DiffTextMetrics
    /// The longest line's width.
    let estimatedWidth: CGFloat
    /// The longest line's width with the insets on both sides of it.
    var paddedWidth: CGFloat { estimatedWidth + 2 * DiffTextMetrics.textInset }

    init(file: CoreDiffFile, typography: AppTypography.Resolution) {
        self.typography = typography
        let language = SyntaxHighlighter.Language(path: file.path)
        let rows = DiffRowBuilder.unifiedRows(for: file)
        let maximumNumber = rows.reduce(0) { result, row in
            guard case .line(let line) = row.content else { return result }
            return max(result, line.oldLine ?? 0, line.newLine ?? 0)
        }
        let metrics = DiffTextMetrics(typography: typography, maximumLineNumber: maximumNumber)

        let text = NSMutableAttributedString()
        text.beginEditing()
        var lines: [Line] = []
        lines.reserveCapacity(rows.count)
        var widestColumns: CGFloat = 0
        var widestRange = NSRange()
        var measuredColumns: [Character: CGFloat] = [:]
        for (index, row) in rows.enumerated() {
            if index > 0 {
                text.append(NSAttributedString(string: "\n", attributes: metrics.codeAttributes(color: ReviewColors.primaryTextNS)))
            }
            let location = text.length
            switch row.content {
            case .separator(let count):
                let label = "\(count) unmodified line\(count == 1 ? "" : "s")"
                text.append(NSAttributedString(string: label, attributes: metrics.separatorAttributes))
                lines.append(Line(
                    kind: .separator(count: count),
                    oldLine: nil,
                    newLine: nil,
                    range: NSRange(location: location, length: text.length - location)
                ))
            case .line(let line):
                let content = Self.singleLine(line.content)
                text.append(NSAttributedString(
                    string: content,
                    attributes: metrics.codeAttributes(color: SyntaxHighlighter.baseColor(for: line.kind))
                ))
                let range = NSRange(location: location, length: text.length - location)
                if range.length <= Self.maximumHighlightedLineLength {
                    SyntaxHighlighter.highlight(content, at: range, in: text, language: language, kind: line.kind)
                }
                lines.append(Line(kind: .diff(line.kind), oldLine: line.oldLine, newLine: line.newLine, range: range))
                let columns = Self.columns(content, metrics: metrics, measured: &measuredColumns)
                if columns > widestColumns {
                    widestColumns = columns
                    widestRange = range
                }
            }
        }
        text.endEditing()

        string = text
        self.lines = lines
        self.metrics = metrics
        // Text layout can add space where scripts meet, so a line outside
        // ASCII is measured whole, but only the longest.
        let measured = measuredColumns.isEmpty ? 0 : text.attributedSubstring(from: widestRange).size().width
        estimatedWidth = ceil(max(widestColumns * metrics.characterWidth, measured))
    }

    /// The text's height: every line is exactly one line tall.
    var height: CGFloat { CGFloat(lines.count) * metrics.lineHeight }

    /// The index of the line holding `characterIndex`; a newline belongs to
    /// the line it ends.
    func lineIndex(containing characterIndex: Int) -> Int? {
        guard !lines.isEmpty else { return nil }
        var low = 0
        var high = lines.count - 1
        while low < high {
            let middle = (low + high + 1) / 2
            if lines[middle].range.location <= characterIndex {
                low = middle
            } else {
                high = middle - 1
            }
        }
        return low
    }

    /// The lines a vertical span of the text crosses, in text coordinates.
    func lineIndices(in span: ClosedRange<CGFloat>) -> ClosedRange<Int>? {
        guard !lines.isEmpty else { return nil }
        let first = max(0, Int(floor(span.lowerBound / metrics.lineHeight)))
        let last = min(lines.count - 1, Int(ceil(span.upperBound / metrics.lineHeight)))
        return first <= last ? first...last : nil
    }

    /// What Copy puts on the pasteboard: the selected code, without the
    /// separator labels between hunks.
    func copiedText(in ranges: [NSRange]) -> String {
        let source = string.string as NSString
        var pieces: [String] = []
        for range in ranges where range.length > 0 {
            guard let first = lineIndex(containing: range.location),
                  let last = lineIndex(containing: NSMaxRange(range) - 1)
            else { continue }
            var kept: [String] = []
            for index in first...last {
                let line = lines[index]
                if case .separator = line.kind { continue }
                let start = max(range.location, line.range.location)
                let end = min(NSMaxRange(range), NSMaxRange(line.range))
                let piece = end > start ? source.substring(with: NSRange(location: start, length: end - start)) : ""
                // A selection running past this line's end takes its newline.
                let takesNewline = NSMaxRange(range) > NSMaxRange(line.range)
                kept.append(piece + (takesNewline ? "\n" : ""))
            }
            pieces.append(kept.joined())
        }
        return pieces.joined(separator: "\n")
    }

    /// Keeps the text line for line with the diff: a line separator inside
    /// a line's content would start another text line.
    private static func singleLine(_ content: String) -> String {
        var content = content
        if content.hasSuffix("\r") { content.removeLast() }
        guard content.contains(where: \.isNewline) else { return content }
        return String(content.map { $0.isNewline ? " " : $0 })
    }

    /// Columns at a four-column tab stop. A character outside ASCII may come
    /// from a wider font, so each is measured the first time it appears.
    private static func columns(
        _ content: String, metrics: DiffTextMetrics, measured: inout [Character: CGFloat]
    ) -> CGFloat {
        var columns: CGFloat = 0
        for character in content {
            if character == "\t" {
                columns = (floor(columns / 4) + 1) * 4
            } else if character.isASCII {
                columns += 1
            } else if let known = measured[character] {
                columns += known
            } else {
                let width = (String(character) as NSString).size(withAttributes: [.font: metrics.codeFont]).width
                // The code font's own glyphs are exactly one column, which
                // keeps the tab stops after them exact.
                let ratio = width / metrics.characterWidth
                let known = abs(ratio - 1) < 0.001 ? 1 : ratio
                measured[character] = known
                columns += known
            }
        }
        return columns
    }
}

/// Fonts and the fixed line height a Review file is drawn with. Every line
/// is exactly `lineHeight` tall, so the gutter and line backgrounds place a
/// line by its index without asking the layout. No baseline offset: TextKit 2
/// takes one out of the line's height.
struct DiffTextMetrics {
    let codeFont: NSFont
    let gutterFont: NSFont
    let separatorFont: NSFont
    let lineHeight: CGFloat
    let characterWidth: CGFloat
    let gutterWidth: CGFloat
    /// The code's baseline below a line's top, with the glyphs centered in
    /// the line. See `DiffLayoutFragment`.
    let codeBaseline: CGFloat
    private let paragraph: NSParagraphStyle

    /// Space between the gutter and the text, and after the text.
    static let textInset: CGFloat = 12
    static let markerWidth: CGFloat = 3
    /// Space between the change marker and the numbers, and after them.
    static let gutterPadding: CGFloat = 6
    /// A comment's bar, between the change marker and the numbers.
    static let commentBarWidth: CGFloat = 3

    init(typography: AppTypography.Resolution, maximumLineNumber: Int) {
        codeFont = typography.nsFont(.codeDiff)
        gutterFont = typography.nsFont(.codeGutter)
        separatorFont = typography.nsFont(.label)
        let natural = ceil(codeFont.ascender - codeFont.descender + codeFont.leading)
        lineHeight = max(18, natural + 4)
        codeBaseline = Self.centeredBaseline(lineHeight: lineHeight, font: codeFont)
        characterWidth = codeFont.advancement(forGlyph: codeFont.glyph(withName: "space")).width
            .nonZero ?? codeFont.maximumAdvancement.width

        let digits = String(maximumLineNumber).count
        let digitWidth = ("0" as NSString).size(withAttributes: [.font: gutterFont]).width
        gutterWidth = ceil(
            Self.markerWidth + Self.gutterPadding * 2 + CGFloat(digits) * digitWidth + 6
        )

        let paragraph = NSMutableParagraphStyle()
        paragraph.minimumLineHeight = lineHeight
        paragraph.maximumLineHeight = lineHeight
        paragraph.lineBreakMode = .byClipping
        paragraph.tabStops = []
        paragraph.defaultTabInterval = characterWidth * 4
        self.paragraph = paragraph
    }

    /// The baseline that centers a font's ascender-to-descender box in a
    /// line, on a whole point.
    static func centeredBaseline(lineHeight: CGFloat, font: NSFont) -> CGFloat {
        ((lineHeight + font.ascender + font.descender) / 2).rounded()
    }

    func codeAttributes(color: NSColor) -> [NSAttributedString.Key: Any] {
        [
            .font: codeFont,
            .foregroundColor: color,
            .paragraphStyle: paragraph,
        ]
    }

    var separatorAttributes: [NSAttributedString.Key: Any] {
        [
            .font: separatorFont,
            .foregroundColor: ReviewColors.secondaryTextNS,
            .paragraphStyle: paragraph,
        ]
    }
}

private extension CGFloat {
    var nonZero: CGFloat? { self > 0 ? self : nil }
}

// MARK: - Row building

enum DiffRowBuilder {
    struct UnifiedRow {
        enum Content {
            case separator(Int)
            case line(CoreDiffLine)
        }
        let content: Content
    }

    static func unifiedRows(for file: CoreDiffFile) -> [UnifiedRow] {
        var rows: [UnifiedRow] = []
        rows.reserveCapacity(file.hunks.reduce(0) { $0 + $1.lines.count + 1 })
        var previousOldEnd = 0

        for hunk in file.hunks where hunk.kind != .metadata {
            let unchanged = hunk.oldStart - previousOldEnd - 1
            if unchanged > 0 {
                rows.append(UnifiedRow(content: .separator(unchanged)))
            }
            for line in hunk.lines {
                rows.append(UnifiedRow(content: .line(line)))
            }
            previousOldEnd = hunk.oldStart + max(hunk.oldLines, 1) - 1
        }
        return rows
    }
}
