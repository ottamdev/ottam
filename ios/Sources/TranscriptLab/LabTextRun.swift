#if DEBUG
import OttamMarkdownParser
import UIKit

/// A run is the text blocks between two cards: paragraphs, headings, lists and
/// quotes. One `UITextView` draws it, so UIKit selects across all of it, and
/// paragraph styles do the indents and gaps that SwiftUI's `Text` cannot.
///
/// The Mac's `MarkdownStyler` makes the same kind of text. Once it builds for
/// iOS this goes away.
struct LabRunStyle {
    private static let listColumn: CGFloat = 24
    static let quoteInset: CGFloat = 14
    let fonts: LabFonts

    func text(of node: MarkdownBlockNode, after previous: MarkdownBlockNode?) -> NSAttributedString {
        let style = NSMutableParagraphStyle()
        style.paragraphSpacingBefore = previous.map { Self.gap(from: $0, to: node) } ?? 0
        var indent = CGFloat(node.quoteDepth) * Self.quoteInset
        style.firstLineHeadIndent = indent
        let text: NSMutableAttributedString
        switch node.kind {
        case .heading(let level):
            text = fonts.styled(node.inline, style: level < 3 ? .title3 : .headline, isBold: true)
            text.addAttribute(.accessibilityTextHeadingLevel, value: level, range: text.all)
        case .listItem(let depth, let marker, let isContinuation):
            text = fonts.styled(node.inline)
            indent += CGFloat(depth - 1) * 20
            style.firstLineHeadIndent = isContinuation ? indent + Self.listColumn : indent
            indent += Self.listColumn
            style.tabStops = [NSTextTab(textAlignment: .natural, location: indent)]
            if !isContinuation {
                let start = fonts.styled(AttributedString(marker.text + "\t"))
                start.addAttribute(.foregroundColor, value: UIColor.secondaryLabel, range: start.all)
                text.insert(start, at: 0)
            }
        default:
            text = fonts.styled(node.inline)
        }
        style.headIndent = indent
        text.addAttribute(.paragraphStyle, value: style, range: text.all)
        return text
    }

    /// The Mac's `MarkdownBlockSpacing`.
    private static func gap(from previous: MarkdownBlockNode, to next: MarkdownBlockNode) -> CGFloat {
        switch (previous.kind, next.kind) {
        case (.heading, _): 6
        case (_, .heading): 18
        case (.listItem, .listItem): 3
        case (.listItem, _): 12
        default: 10
        }
    }
}

private extension NSAttributedString {
    var all: NSRange { NSRange(location: 0, length: length) }
}

private extension UITraitCollection {
    func roundedUp(_ value: CGFloat) -> CGFloat {
        let scale = max(1, displayScale)
        return (value * scale).rounded(.up) / scale
    }
}

/// Taller than any text. A `UITextView` that does not scroll gives its container
/// its own height, whatever `heightTracksTextView` says: all the text is laid
/// out again whenever the view grows, without what does not fit yet. Zero also
/// means no limit, but then every touch lands on the first line.
private nonisolated final class LabRunContainer: NSTextContainer {
    override var size: CGSize {
        get { super.size }
        set {
            let new = CGSize(width: newValue.width, height: 10_000_000)
            if new != super.size { super.size = new }
        }
    }
}

/// Draws one run and changes only the text that differs, so what is selected
/// stays selected and UIKit lays out only the paragraphs that grew.
final class LabRunTextView: UITextView {
    private var nodes: [MarkdownBlockNode] = []
    /// Where each block starts, from the line break before it.
    private var starts: [Int] = []
    private var style: LabRunStyle?
    private var category: UIContentSizeCategory?
    private var bars: [CALayer] = []
    private let fade = LabArrivalFade()

    init() {
        // Asking for `layoutManager` anywhere would turn TextKit 2 off.
        let content = NSTextContentStorage()
        let layout = NSTextLayoutManager()
        let container = LabRunContainer(size: .zero)
        container.lineFragmentPadding = 0
        layout.textContainer = container
        content.addTextLayoutManager(layout)
        self.content = content
        super.init(frame: .zero, textContainer: container)
        isEditable = false
        isScrollEnabled = false
        backgroundColor = .clear
        textContainerInset = UIEdgeInsets(top: 6, left: 16, bottom: 6, right: 16)
        linkTextAttributes = [.foregroundColor: UIColor.link]
    }

    private let content: NSTextContentStorage

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func show(_ new: [MarkdownBlockNode], fades: Bool) {
        let size = traitCollection.preferredContentSizeCategory
        if style == nil || size != category {
            category = size
            style = LabRunStyle(fonts: LabFonts(size))
            nodes = []
            starts = []
        }
        guard let style else { return }
        let same = zip(nodes, new).prefix { $0 == $1 }.count
        guard same < nodes.count || same < new.count else { return }

        let start = same < starts.count ? starts[same] : textStorage.length
        starts.removeSubrange(same...)
        let tail = NSMutableAttributedString()
        for index in same..<new.count {
            starts.append(start + tail.length)
            if index > 0 { tail.append(lineBreak(after: tail, at: start)) }
            tail.append(style.text(of: new[index], after: index > 0 ? new[index - 1] : nil))
        }
        nodes = new
        measured = nil
        // The first paragraph's own gap is not drawn, and a heading keeps its
        // larger one when it starts a row.
        let top: CGFloat = if case .heading = new.first?.kind { 12 } else { 6 }
        if textContainerInset.top != top { textContainerInset.top = top }

        let old = textStorage.attributedSubstring(from: NSRange(location: start, length: textStorage.length - start))
        var kept = ((old.string as NSString).commonPrefix(with: tail.string, options: .literal) as NSString).length
        let part = NSRange(location: 0, length: kept)
        if !old.attributedSubstring(from: part).isEqual(to: tail.attributedSubstring(from: part)) { kept = 0 }
        let arrived = NSRange(location: start + kept, length: tail.length - kept)
        content.performEditingTransaction {
            textStorage.replaceCharacters(
                in: NSRange(location: arrived.location, length: old.length - kept),
                with: tail.attributedSubstring(from: NSRange(location: kept, length: arrived.length))
            )
        }
        fade.update(over: self, showing: fades ? arrived : nil, in: textStorage.mutableString, rects)
    }

    func clear() { fade.clear() }

    /// Lays out only what changed: the view's own `sizeThatFits` starts over.
    func height(at width: CGFloat) -> CGFloat {
        guard let layout = textLayoutManager, let container = layout.textContainer else { return 0 }
        if let measured, measured.width == width { return measured.height }
        let inner = width - textContainerInset.left - textContainerInset.right
        if container.size.width != inner { container.size = CGSize(width: inner, height: 0) }
        // Places are guesses until all the text before them is laid out. What
        // did not change since is not laid out again.
        layout.ensureLayout(for: layout.documentRange)
        // `usageBoundsForTextContainer` does not shrink when text goes, as when
        // a paragraph turns out to be the start of a code block.
        var end: CGFloat = 0
        layout.enumerateTextLayoutFragments(
            from: layout.documentRange.endLocation, options: [.reverse, .ensuresLayout, .ensuresExtraLineFragment]
        ) { fragment in
            end = fragment.layoutFragmentFrame.maxY
            return false
        }
        let height = traitCollection.roundedUp(end + textContainerInset.top + textContainerInset.bottom)
        let size = CGSize(width: width, height: height)
        if frame.size != size { frame.size = size }
        measured = (width, height)
        placeBars()
        return height
    }

    private var measured: (width: CGFloat, height: CGFloat)?

    /// Ends the block before it, so it has that block's style.
    private func lineBreak(after tail: NSAttributedString, at start: Int) -> NSAttributedString {
        var attributes = tail.length > 0
            ? tail.attributes(at: tail.length - 1, effectiveRange: nil)
            : start > 0 ? textStorage.attributes(at: start - 1, effectiveRange: nil) : [:]
        attributes[.link] = nil
        return NSAttributedString(string: "\n", attributes: attributes)
    }

    private func rects(for range: NSRange) -> [CGRect] {
        guard let layout = textLayoutManager,
              let from = layout.location(layout.documentRange.location, offsetBy: range.location),
              let to = layout.location(from, offsetBy: range.length),
              let range = NSTextRange(location: from, end: to)
        else { return [] }
        var rects: [CGRect] = []
        layout.enumerateTextSegments(in: range, type: .standard, options: .rangeNotRequired) { _, frame, _, _ in
            rects.append(frame.offsetBy(dx: textContainerInset.left, dy: textContainerInset.top))
            return true
        }
        return rects
    }

    // MARK: Quote bars

    private func placeBars() {
        var quotes: [NSRange] = []
        for (index, node) in nodes.enumerated() where node.quoteDepth > 0 {
            let start = starts[index] + (index > 0 ? 1 : 0)
            let end = index + 1 < starts.count ? starts[index + 1] : textStorage.length
            if index > 0, nodes[index - 1].quoteDepth > 0, let last = quotes.last {
                quotes[quotes.count - 1].length = end - last.location
            } else {
                quotes.append(NSRange(location: start, length: end - start))
            }
        }
        while bars.count > quotes.count { bars.removeLast().removeFromSuperlayer() }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        for (index, range) in quotes.enumerated() {
            if index == bars.count {
                bars.append(CALayer())
                bars[index].cornerRadius = 1.5
                layer.addSublayer(bars[index])
            }
            let place = rects(for: range).reduce(CGRect.null) { $0.union($1) }
            bars[index].backgroundColor = UIColor.tertiaryLabel.resolvedColor(with: traitCollection).cgColor
            bars[index].frame = place.isNull ? .zero
                : CGRect(x: textContainerInset.left, y: place.minY, width: 3, height: place.height)
        }
    }
}

final class LabRunCell: UICollectionViewCell, UITextViewDelegate {
    private let textView = LabRunTextView()
    private var place: LabRowTag.Tag?
    private var shown: (id: LabBlockID, version: Int)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        contentView.addSubview(textView)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func shows(_ block: LabBlock) -> Bool {
        shown.map { $0 == (block.id, block.version) } ?? false
    }

    /// Shows the row and says how tall it is now.
    @discardableResult
    func show(_ block: LabBlock, _ nodes: [MarkdownBlockNode], fades: Bool, width: CGFloat) -> CGFloat {
        shown = (block.id, block.version)
        place?.mark(block.id)
        textView.show(nodes, fades: fades)
        return textView.height(at: width)
    }

    /// Also says what is selected, for a UI test to read.
    func textViewDidChangeSelection(_ view: UITextView) {
        view.accessibilityLabel = view.selectedTextRange.flatMap(view.text(in:))
    }

    func tagRow() {
        guard place == nil else { return }
        textView.delegate = self
        let tag = LabRowTag.Tag(frame: contentView.bounds)
        tag.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        tag.isUserInteractionEnabled = false
        contentView.addSubview(tag)
        place = tag
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        shown = nil
        textView.clear()
        textView.selectedTextRange = nil
    }

    override func preferredLayoutAttributesFitting(
        _ attributes: UICollectionViewLayoutAttributes
    ) -> UICollectionViewLayoutAttributes {
        let fitted = attributes.copy() as! UICollectionViewLayoutAttributes
        fitted.size.height = textView.height(at: attributes.size.width)
        return fitted
    }
}
#endif
