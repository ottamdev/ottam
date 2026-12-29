#if DEBUG
import CoreText
import OttamMarkdownParser
import UIKit

extension LabContent {
    /// Whether a native row draws this. Everything else is a SwiftUI row.
    nonisolated var isPlainText: Bool {
        guard case .markdown(let node) = self else { return false }
        return switch node.kind {
        case .paragraph: !node.inline.runs.contains { $0.imageURL != nil }
        case .heading, .listItem: true
        case .codeBlock, .table, .thematicBreak: false
        }
    }
}

/// Every font a row can use, made once for a text size: finding one by its
/// traits costs more than laying out the line it is for.
nonisolated struct LabFonts: Equatable, Sendable {
    private struct Key: Hashable, Sendable {
        var style: UIFont.TextStyle
        var isBold: Bool
        var isItalic: Bool
        var isMonospaced: Bool
    }

    private let fonts: [Key: UIFont]

    init(_ category: UIContentSizeCategory) {
        let traits = UITraitCollection(preferredContentSizeCategory: category)
        var fonts: [Key: UIFont] = [:]
        for style in [UIFont.TextStyle.body, .title3, .headline, .footnote] {
            let base = UIFont.preferredFont(forTextStyle: style, compatibleWith: traits)
            let mono = UIFont.monospacedSystemFont(ofSize: base.pointSize, weight: .regular)
            for isMonospaced in [false, true] {
                for isBold in [false, true] {
                    for isItalic in [false, true] {
                        let font = isMonospaced ? mono : base
                        var symbolic = font.fontDescriptor.symbolicTraits
                        if isBold { symbolic.insert(.traitBold) }
                        if isItalic { symbolic.insert(.traitItalic) }
                        let key = Key(style: style, isBold: isBold, isItalic: isItalic, isMonospaced: isMonospaced)
                        fonts[key] = font.fontDescriptor.withSymbolicTraits(symbolic)
                            .map { UIFont(descriptor: $0, size: 0) } ?? font
                    }
                }
            }
        }
        self.fonts = fonts
    }

    func styled(
        _ text: AttributedString,
        style: UIFont.TextStyle = .body,
        isBold: Bool = false,
        isMonospaced: Bool = false
    ) -> NSAttributedString {
        let result = NSMutableAttributedString()
        for run in text.runs {
            let intent = run.inlinePresentationIntent ?? []
            let key = Key(
                style: style,
                isBold: isBold || intent.contains(.stronglyEmphasized),
                isItalic: intent.contains(.emphasized),
                isMonospaced: isMonospaced || intent.contains(.code)
            )
            var attributes: [NSAttributedString.Key: Any] = [
                .foregroundColor: run.link == nil ? UIColor.label : UIColor.link,
            ]
            attributes[.font] = fonts[key]
            attributes[.link] = run.link
            result.append(NSAttributedString(string: String(text[run.range].characters), attributes: attributes))
        }
        return result
    }
}

/// What rows are measured for. A row's height is known for one of these only.
nonisolated struct LabNativeMetrics: Equatable, Sendable {
    let width: CGFloat
    let scale: CGFloat
    let fonts: LabFonts

    init(width: CGFloat, traits: UITraitCollection) {
        self.width = width
        scale = max(1, traits.displayScale)
        fonts = LabFonts(traits.preferredContentSizeCategory)
    }

    /// The exact height of every plain text row, measured off the main thread.
    @concurrent
    func heights(of contents: [LabContent]) async -> [CGFloat?] {
        await withTaskGroup(of: (Int, [CGFloat?]).self) { group in
            let size = 500
            for start in stride(from: 0, to: contents.count, by: size) {
                let part = contents[start..<min(start + size, contents.count)]
                group.addTask { (start, part.map { LabNativeLayout($0, self)?.height }) }
            }
            var heights = [CGFloat?](repeating: nil, count: contents.count)
            for await (start, part) in group { heights.replaceSubrange(start..<start + part.count, with: part) }
            return heights
        }
    }

    func roundedUp(_ value: CGFloat) -> CGFloat { (value * scale).rounded(.up) / scale }
}

/// One text row laid out for a width: what its height is, how it draws, and
/// where each character went.
nonisolated final class LabNativeLayout {
    struct Line {
        let line: CTLine
        let range: NSRange
        let frame: CGRect
        let baseline: CGFloat
    }

    let width: CGFloat
    let text: NSAttributedString
    let isHeading: Bool
    let lines: [Line]
    let height: CGFloat
    /// The bullet or number, which is not part of the text.
    let marker: String
    private let markerLine: CTLine?
    private let markerOrigin: CGPoint
    private let quoteBar: CGRect?

    /// The same insets as `LabRow` gives the SwiftUI rows.
    init?(_ content: LabContent, _ metrics: LabNativeMetrics) {
        guard content.isPlainText, case .markdown(let node) = content else { return nil }
        width = metrics.width
        var top: CGFloat = 6
        var left = 16 + CGFloat(node.quoteDepth) * 14
        var marker = ""
        var isHeading = false
        switch node.kind {
        case .heading(let level):
            top += 8
            isHeading = true
            text = metrics.fonts.styled(node.inline, style: level < 3 ? .title3 : .headline, isBold: true)
        case .listItem(let depth, let kind, let isContinuation):
            if !isContinuation { marker = kind.text }
            left += CGFloat(depth - 1) * 20
            text = metrics.fonts.styled(node.inline)
        default:
            text = metrics.fonts.styled(node.inline)
        }
        self.marker = marker
        self.isHeading = isHeading

        // A row that has only just begun to arrive still takes one line.
        let markerText = NSMutableAttributedString(attributedString: metrics.fonts.styled(AttributedString(marker)))
        markerText.addAttribute(
            .foregroundColor, value: UIColor.secondaryLabel, range: NSRange(location: 0, length: markerText.length)
        )
        var markerX: CGFloat = 0
        if case .listItem = node.kind {
            let line = CTLineCreateWithAttributedString(markerText)
            let width = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
            let column = max(16, metrics.roundedUp(width))
            markerX = left + column - width
            left += column + 8
            markerLine = marker.isEmpty ? nil : line
        } else {
            markerLine = nil
        }

        var lines: [Line] = []
        let available = max(1, metrics.width - left - 16)
        let setter = CTTypesetterCreateWithAttributedString(text)
        var start = 0
        var y = top
        while start < text.length {
            let count = max(1, CTTypesetterSuggestLineBreak(setter, start, Double(available)))
            let line = CTTypesetterCreateLine(setter, CFRange(location: start, length: count))
            var ascent: CGFloat = 0, descent: CGFloat = 0, leading: CGFloat = 0
            let width = CGFloat(CTLineGetTypographicBounds(line, &ascent, &descent, &leading))
            let height = metrics.roundedUp(ascent + descent + leading)
            lines.append(Line(
                line: line,
                range: NSRange(location: start, length: count),
                frame: CGRect(x: left, y: y, width: width, height: height),
                baseline: metrics.roundedUp(y + ascent)
            ))
            y += height
            start += count
        }
        if lines.isEmpty {
            let empty = metrics.fonts.styled(AttributedString(" "))
            var ascent: CGFloat = 0, descent: CGFloat = 0, leading: CGFloat = 0
            _ = CTLineGetTypographicBounds(CTLineCreateWithAttributedString(empty), &ascent, &descent, &leading)
            markerOrigin = CGPoint(x: markerX, y: metrics.roundedUp(y + ascent))
            y += metrics.roundedUp(ascent + descent + leading)
        } else {
            markerOrigin = CGPoint(x: markerX, y: lines[0].baseline)
        }
        quoteBar = node.quoteDepth > 0 ? CGRect(x: 16, y: top, width: 3, height: y - top) : nil
        self.lines = lines
        height = y + 6
    }

    /// Draws what falls inside `rect`, in the row's own coordinates.
    func draw(in context: CGContext, _ rect: CGRect) {
        if let quoteBar, quoteBar.intersects(rect) {
            context.setFillColor(UIColor.tertiaryLabel.cgColor)
            context.addPath(CGPath(roundedRect: quoteBar, cornerWidth: 1.5, cornerHeight: 1.5, transform: nil))
            context.fillPath()
        }
        context.saveGState()
        // Core Text draws upwards from the baseline.
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        if let markerLine {
            context.textPosition = markerOrigin
            CTLineDraw(markerLine, context)
        }
        for line in lines where line.frame.insetBy(dx: -4, dy: -4).intersects(rect) {
            context.textPosition = CGPoint(x: line.frame.minX, y: line.baseline)
            CTLineDraw(line.line, context)
        }
        context.restoreGState()
    }

    // MARK: Characters and places

    /// Where a range of the text is, one rectangle for each line it touches.
    func rects(for range: NSRange) -> [CGRect] {
        lines.compactMap { line in
            guard let part = line.range.intersection(range), part.length > 0 else { return nil }
            let from = x(of: part.location, in: line)
            let to = x(of: NSMaxRange(part), in: line)
            return CGRect(x: min(from, to), y: line.frame.minY, width: abs(to - from), height: line.frame.height)
        }
    }

    func x(of index: Int, in line: Line) -> CGFloat {
        line.frame.minX + CTLineGetOffsetForStringIndex(line.line, index, nil)
    }

    func caret(at index: Int) -> CGRect {
        guard let line = lines.first(where: { NSLocationInRange(index, $0.range) }) ?? lines.last else {
            return CGRect(x: markerOrigin.x, y: 0, width: 2, height: height)
        }
        return CGRect(x: x(of: index, in: line) - 1, y: line.frame.minY, width: 2, height: line.frame.height)
    }

    /// The place between characters nearest to a point.
    func index(near point: CGPoint) -> Int {
        guard let line = lines.first(where: { point.y < $0.frame.maxY }) ?? lines.last else { return 0 }
        let index = CTLineGetStringIndexForPosition(line.line, CGPoint(x: point.x - line.frame.minX, y: 0))
        // After the space that ends a wrapped line comes the next line's start.
        let end = NSMaxRange(line.range)
        return min(max(index, line.range.location), end == text.length ? end : end - 1)
    }

    /// Every link: its words, where it goes and where it is.
    var links: [(text: String, url: URL, rects: [CGRect])] {
        var links: [(text: String, url: URL, rects: [CGRect])] = []
        text.enumerateAttribute(.link, in: NSRange(location: 0, length: text.length)) { value, range, _ in
            guard let url = value as? URL else { return }
            links.append((text.attributedSubstring(from: range).string, url, rects(for: range)))
        }
        return links
    }

    func link(at point: CGPoint) -> URL? {
        links.first { $0.rects.contains { $0.insetBy(dx: -6, dy: -6).contains(point) } }?.url
    }
}

extension MarkdownBlockNode.ListMarker {
    nonisolated var text: String {
        switch self {
        case .bullet: "•"
        case .ordinal(let number): "\(number)."
        case .task(let checked): checked ? "☑" : "☐"
        }
    }
}

/// Draws one text row, fading in what has just arrived.
///
/// The text is drawn once, at full strength. A cover in the background's colour
/// lies over the new part and fades away, so nothing is drawn for the fade and
/// Core Animation runs it, whatever the main thread is doing. This needs a plain
/// background, which a transcript has. The Mac transcript's numbers: 35% to 100%
/// over 0.12 s, at most 4 pieces and 512 characters.
final class LabNativeTextView: UIView {
    private struct Cover {
        let range: NSRange
        let endsAt: CFTimeInterval
        let layer: CALayer
    }

    private static let fadeSeconds: CFTimeInterval = 0.12
    private(set) var layout: LabNativeLayout?
    private var covers: [Cover] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        isOpaque = false
        contentMode = .redraw
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (self: Self, _) in self.setNeedsDisplay() }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// Shows a row's new layout, fading in what follows the text it had.
    func show(_ layout: LabNativeLayout, fades isFading: Bool) {
        let old = self.layout?.text.string ?? ""
        self.layout = layout
        setNeedsDisplay()
        guard isFading || !covers.isEmpty else { return }

        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        let now = CACurrentMediaTime()
        uncover { $0.endsAt <= now }
        // The last word may have moved to the next line since its fade began.
        for cover in covers { place(cover) }
        guard isFading, !UIAccessibility.isReduceMotionEnabled else { return }
        let start = (layout.text.string as NSString).commonPrefix(with: old, options: .literal).utf16.count
        guard start < layout.text.length else { return }
        cover(NSRange(location: start, length: layout.text.length - start), until: now + Self.fadeSeconds)
        while covers.count > 4 || (covers.count > 1 && covers.reduce(0) { $0 + $1.range.length } > 512) {
            covers.removeFirst().layer.removeFromSuperlayer()
        }
    }

    func clear() {
        uncover { _ in true }
        layout = nil
    }

    private func cover(_ range: NSRange, until end: CFTimeInterval) {
        let cover = Cover(range: range, endsAt: end, layer: CALayer())
        // Gone but for its animation, so one that nobody removes shows nothing.
        cover.layer.opacity = 0
        let animation = CABasicAnimation(keyPath: "opacity")
        animation.fromValue = 0.65
        animation.toValue = 0
        animation.duration = Self.fadeSeconds
        animation.timingFunction = CAMediaTimingFunction(name: .easeOut)
        cover.layer.add(animation, forKey: "fade")
        layer.addSublayer(cover.layer)
        covers.append(cover)
        place(cover)
    }

    private func place(_ cover: Cover) {
        let rects = layout?.rects(for: cover.range) ?? []
        let lines = cover.layer.sublayers ?? []
        let color = UIColor.systemBackground.resolvedColor(with: traitCollection).cgColor
        for (index, rect) in rects.enumerated() {
            let line = index < lines.count ? lines[index] : CALayer()
            line.frame = rect
            line.backgroundColor = color
            if line.superlayer == nil { cover.layer.addSublayer(line) }
        }
        for line in lines.dropFirst(rects.count) { line.removeFromSuperlayer() }
    }

    private func uncover(_ isDone: (Cover) -> Bool) {
        covers.removeAll { cover in
            guard isDone(cover) else { return false }
            cover.layer.removeFromSuperlayer()
            return true
        }
    }

    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        layout?.draw(in: context, rect)
    }
}

private final class LabLinkElement: UIAccessibilityElement {
    var url: URL?

    override func accessibilityActivate() -> Bool {
        guard let url else { return false }
        UIApplication.shared.open(url)
        return true
    }
}

/// A row whose height the layout already knows, so it never measures itself.
final class LabNativeCell: UICollectionViewCell {
    private let textView = LabNativeTextView()
    private var place: LabRowTag.Tag?
    private var shown: (id: LabBlockID, version: Int)?
    /// Copies the reply this row is in.
    var onCopyReply: (() -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        textView.frame = contentView.bounds
        textView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        contentView.addSubview(textView)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    func shows(_ block: LabBlock) -> Bool {
        shown.map { $0 == (block.id, block.version) } ?? false
    }

    func show(_ block: LabBlock, _ layout: LabNativeLayout, fades: Bool) {
        shown = (block.id, block.version)
        textView.show(layout, fades: fades)
        place?.mark(block.id)
        describe(layout)
    }

    /// VoiceOver reads the row, then each link in it as something to open.
    private func describe(_ layout: LabNativeLayout) {
        let label = layout.marker.isEmpty ? layout.text.string : "\(layout.marker) \(layout.text.string)"
        let traits: UIAccessibilityTraits = layout.isHeading ? [.staticText, .header] : .staticText
        let copy = UIAccessibilityCustomAction(name: "Copy Reply") { [weak self] _ in
            self?.onCopyReply?()
            return self?.onCopyReply != nil
        }
        let links = layout.links
        isAccessibilityElement = links.isEmpty
        accessibilityLabel = label
        accessibilityTraits = traits
        accessibilityCustomActions = [copy]
        guard !links.isEmpty else { return accessibilityElements = nil }
        let row = UIAccessibilityElement(accessibilityContainer: self)
        row.accessibilityLabel = label
        row.accessibilityTraits = traits
        row.accessibilityCustomActions = [copy]
        row.accessibilityFrameInContainerSpace = CGRect(x: 0, y: 0, width: layout.width, height: layout.height)
        accessibilityElements = [row] + links.map { link in
            let element = LabLinkElement(accessibilityContainer: self)
            element.url = link.url
            element.accessibilityLabel = link.text
            element.accessibilityTraits = .link
            element.accessibilityFrameInContainerSpace = link.rects.reduce(CGRect.null) { $0.union($1) }
            return element
        }
    }

    /// Lets a position run find the row on screen, as `LabRow` does.
    func tagRow() {
        guard place == nil else { return }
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
    }

    override func preferredLayoutAttributesFitting(
        _ attributes: UICollectionViewLayoutAttributes
    ) -> UICollectionViewLayoutAttributes { attributes }
}
#endif
