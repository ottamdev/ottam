import AppKit
import OttamCore
import OttamMarkdownEngine

/// Maps `CodeTokenizer`'s token ranges to review colors on a Review file's
/// text. Highlighting is per-line (good enough for a diff view) and
/// language-aware via file extension.
///
/// This is an adapter, not a highlighter: the patterns, the language table and
/// the token kinds all live in `CodeTokenizer` so the diff reviewer and the
/// markdown engine cannot drift apart.
enum SyntaxHighlighter {
    typealias Language = CodeTokenizer.Language

    /// Colors the tokens of the line at `range` of `text`. Only code lines
    /// are tokenized; `content` is that line's text.
    static func highlight(
        _ content: String,
        at range: NSRange,
        in text: NSMutableAttributedString,
        language: Language,
        kind: CoreDiffLineKind
    ) {
        guard kind == .context || kind == .addition || kind == .deletion else { return }
        // Tokens arrive in priority order; later ones win over earlier ones.
        for token in CodeTokenizer.tokens(in: content, language: language) {
            let location = range.location + token.range.location
            let length = min(token.range.length, NSMaxRange(range) - location)
            guard token.range.location >= 0, length > 0 else { continue }
            text.addAttribute(
                .foregroundColor,
                value: color(for: token.kind),
                range: NSRange(location: location, length: length)
            )
        }
    }

    /// The color a line's untokenized text takes.
    static func baseColor(for kind: CoreDiffLineKind) -> NSColor {
        (kind == .note || kind == .metadata) ? ReviewColors.secondaryTextNS : ReviewColors.primaryTextNS
    }

    private static func color(for kind: CodeTokenizer.TokenKind) -> NSColor {
        switch kind {
        case .property: return ReviewColors.propertyNS
        case .number: return ReviewColors.numberNS
        case .keyword: return ReviewColors.keywordNS
        case .type: return ReviewColors.typeNS
        case .string: return ReviewColors.stringNS
        case .comment: return ReviewColors.commentNS
        }
    }
}
