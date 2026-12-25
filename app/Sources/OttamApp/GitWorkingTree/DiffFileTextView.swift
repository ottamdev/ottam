import AppKit
import OttamAccessibility
import OttamPresentationLogic
import SwiftUI

/// One expanded Review file: a read-only TextKit 2 text view in a scroll view
/// that scrolls only sideways, with the line numbers in its vertical ruler so
/// they stay put while the code scrolls. Vertical scrolling belongs to the
/// Review list around it.
///
/// One text view per file, not a view per line: selection, Copy and Find are
/// the text system's, and the file is one accessibility text area.
struct DiffFileTextView: NSViewRepresentable {
    let text: DiffFileText
    let path: String
    let finder: DiffFindController
    /// The system's scroller style, passed in so a change sizes the file
    /// again; the scroll view follows the same preference.
    let scrollerStyle: NSScroller.Style
    /// The comments staged on this file's lines.
    var comments: [QuoteReply.Comment] = []
    /// Stages a comment. Without one the file takes no comments.
    var onComment: ((QuoteReply.Comment) -> Void)?

    func makeNSView(context: Context) -> DiffFileScrollView {
        DiffFileScrollView()
    }

    func updateNSView(_ scrollView: DiffFileScrollView, context: Context) {
        scrollView.onComment = onComment
        scrollView.show(text, path: path, finder: finder)
        scrollView.showComments(comments)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: DiffFileScrollView, context: Context) -> CGSize? {
        let width = proposal.width ?? nsView.bounds.width
        let scrollsSideways = text.metrics.gutterWidth + text.paddedWidth > width
        let reserve = scrollsSideways ? DiffFileScrollView.horizontalScrollerReserve(for: scrollerStyle) : 0
        return CGSize(width: width, height: text.height + reserve)
    }
}

/// Scrolls its file sideways and hands vertical scrolling to the list it
/// sits in, deciding once per gesture.
final class DiffFileScrollView: NSScrollView {
    let textView: DiffTextView = DiffTextView(usingTextLayoutManager: true)
    private let gutter: DiffGutterView
    private var scrollsSideways: Bool?
    private var path = ""
    var onComment: ((QuoteReply.Comment) -> Void)?
    private var commentPopover: NSPopover?
    var isCommenting: Bool { commentPopover != nil }

    init() {
        gutter = DiffGutterView(scrollView: nil, orientation: .verticalRuler)
        super.init(frame: .zero)
        drawsBackground = false
        hasHorizontalScroller = true
        hasVerticalScroller = false
        autohidesScrollers = true
        verticalScrollElasticity = .none
        horizontalScrollElasticity = .automatic

        textView.configure()
        documentView = textView
        gutter.scrollView = self
        gutter.textView = textView
        gutter.clipsToBounds = true
        // Stays an accessibility element: a visible ruler that is not one
        // makes AppKit's child list for the scroll view fail outright.
        gutter.setAccessibilityLabel("Line numbers")
        verticalRulerView = gutter
        hasVerticalRuler = true
        rulersVisible = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    /// Legacy scrollers take room below the text; overlay scrollers float.
    static func horizontalScrollerReserve(for style: NSScroller.Style) -> CGFloat {
        style == .legacy
            ? NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)
            : 0
    }

    func show(_ text: DiffFileText, path: String, finder: DiffFindController) {
        textView.finder = finder
        self.path = path
        textView.setAccessibilityLabel(path)
        guard textView.diffText !== text else { return }
        textView.show(text)
        gutter.cancelDrag()
        markLines(nil)
        if gutter.ruleThickness != text.metrics.gutterWidth {
            gutter.ruleThickness = text.metrics.gutterWidth
            tile()
        }
        gutter.needsDisplay = true
        fitTextWidth()
    }

    // MARK: Line comments

    /// Draws a bar beside each comment's lines.
    func showComments(_ comments: [QuoteReply.Comment]) {
        let indices = textView.diffText.map { text in Set(comments.compactMap(text.lineIndices(of:))) } ?? []
        guard gutter.commentedLines != indices else { return }
        gutter.commentedLines = indices
    }

    /// Tints the lines a comment is being made on, in the text and the gutter.
    func markLines(_ indices: ClosedRange<Int>?) {
        guard textView.markedLines != indices else { return }
        textView.markedLines = indices
        textView.needsDisplay = true
        gutter.needsDisplay = true
    }

    /// Opens the note popover on these text lines, beside the gutter so the
    /// code stays readable.
    func comment(on indices: ClosedRange<Int>) {
        closeCommentPopover()
        guard let onComment, let text = textView.diffText,
              let citation = text.citation(of: indices, in: path)
        else { return markLines(nil) }
        markLines(indices)

        let popover = NSPopover()
        // Stays up while the reader copies something from another app.
        popover.behavior = .semitransient
        popover.delegate = self
        let form = DiffCommentForm(
            location: citation.location,
            onAdd: { [weak self] note in
                onComment(.init(quote: citation.snippet, comment: note, location: citation.location))
                self?.closeCommentPopover()
            },
            onCancel: { [weak self] in self?.closeCommentPopover() }
        )
        let controller = NSHostingController(rootView: form.appTypographyRoot(text.typography))
        controller.sizingOptions = .preferredContentSize
        popover.contentViewController = controller
        commentPopover = popover

        let lineHeight = text.metrics.lineHeight
        let lines = gutter.convert(NSRect(
            x: 0,
            y: CGFloat(indices.lowerBound) * lineHeight,
            width: 0,
            height: CGFloat(indices.count) * lineHeight
        ), from: textView)
        let band = NSRect(x: 0, y: lines.minY, width: gutter.bounds.width, height: lines.height)
        let visible = band.intersection(gutter.visibleRect)
        popover.show(relativeTo: visible.isEmpty ? band : visible, of: gutter, preferredEdge: .minX)
    }

    func closeCommentPopover() {
        guard let popover = commentPopover else { return }
        commentPopover = nil
        markLines(nil)
        popover.close()
    }

    /// A file collapsed or dropped by the lazy list takes its popover along.
    override func viewWillMove(toWindow newWindow: NSWindow?) {
        super.viewWillMove(toWindow: newWindow)
        if newWindow == nil { closeCommentPopover() }
    }

    /// How far the code is scrolled past the gutter, as the reader left it.
    /// A pane sliding open passes through widths narrower than the ruler,
    /// where AppKit drops the ruler's inset and the scroll origin with it;
    /// restoring this keeps the code from coming back tucked under the gutter.
    private var sidewaysOffset: CGFloat = 0
    private var isLayingOut = false

    /// The ruler's inset is in place and there is room beside it.
    private var hasSteadyInset: Bool {
        let inset = contentView.contentInsets.left
        return inset == gutter.ruleThickness && contentView.bounds.width > inset
    }

    override func tile() {
        keepingSidewaysOffset {
            super.tile()
            fitTextWidth()
        }
    }

    override func layout() {
        keepingSidewaysOffset { super.layout() }
    }

    /// Runs AppKit's own scrolling, such as the text view's caret scroll at
    /// the end of a live resize, which ignores the ruler's inset, and then
    /// puts the reader's sideways offset back.
    func keepingSidewaysOffset(_ body: () -> Void) {
        let wasLayingOut = isLayingOut
        isLayingOut = true
        body()
        isLayingOut = wasLayingOut
        restoreSidewaysOffset()
    }

    /// Scrolls outside layout are the reader's, or Find's, or selection's.
    override func reflectScrolledClipView(_ clipView: NSClipView) {
        super.reflectScrolledClipView(clipView)
        guard !isLayingOut, hasSteadyInset else { return }
        sidewaysOffset = clipView.bounds.minX + clipView.contentInsets.left
    }

    private func restoreSidewaysOffset() {
        guard !isLayingOut, hasSteadyInset else { return }
        let target = sidewaysOffset - contentView.contentInsets.left
        guard contentView.bounds.minX != target else { return }
        contentView.scroll(to: NSPoint(x: target, y: contentView.bounds.minY))
        reflectScrolledClipView(contentView)
    }

    /// At least as wide as the visible area, so line backgrounds reach the
    /// trailing edge, and as wide as the longest line. The ruler floats over
    /// the clip view, which insets its content by the ruler's thickness.
    private func fitTextWidth() {
        guard let text = textView.diffText else { return }
        let insets = contentView.contentInsets
        let visibleWidth = contentView.bounds.width - insets.left - insets.right
        // Wide glyphs can outrun the estimate; keep what layout already found.
        let laidOut = textView.textLayoutManager?.usageBoundsForTextContainer.width ?? 0
        let width = max(visibleWidth, max(text.estimatedWidth, laidOut) + 2 * DiffTextMetrics.textInset)
        let size = NSSize(width: width, height: text.height)
        textView.minSize = size
        textView.maxSize = NSSize(width: .greatestFiniteMagnitude, height: text.height)
        if textView.frame.size != size { textView.setFrameSize(size) }
    }

    override func scrollWheel(with event: NSEvent) {
        if event.phase == .began || event.phase == .mayBegin {
            scrollsSideways = nil
        }
        let gesture = event.phase != [] || event.momentumPhase != []
        if scrollsSideways == nil || !gesture {
            let dx = abs(event.scrollingDeltaX)
            let dy = abs(event.scrollingDeltaY)
            if dx > 0 || dy > 0 { scrollsSideways = dx > dy }
        }
        if scrollsSideways == true {
            super.scrollWheel(with: event)
        } else {
            nextResponder?.scrollWheel(with: event)
        }
    }
}

extension DiffFileScrollView: NSPopoverDelegate {
    /// AppKit closed the popover: Escape, or a click elsewhere in the window.
    func popoverWillClose(_ notification: Notification) {
        guard let popover = notification.object as? NSPopover, popover === commentPopover else { return }
        commentPopover = nil
        markLines(nil)
    }
}

/// The file's text. Read-only and selectable; line backgrounds are drawn
/// behind the text, and Copy leaves out the separator labels.
final class DiffTextView: NSTextView {
    private(set) var diffText: DiffFileText?
    weak var finder: DiffFindController?
    /// The lines a comment is being made on. Set through `markLines`.
    var markedLines: ClosedRange<Int>?

    /// A split view's slide ends a live resize, and AppKit then scrolls the
    /// caret into view past the gutter.
    override func viewDidEndLiveResize() {
        guard let scrollView = enclosingScrollView as? DiffFileScrollView else {
            return super.viewDidEndLiveResize()
        }
        scrollView.keepingSidewaysOffset { super.viewDidEndLiveResize() }
    }

    #if compiler(>=6.4)
    // Xcode 26's AppKit SDK does not expose this NSTextView override.
    /// Where the visible text last began, once some has been visible.
    private var visibleTop: CGFloat?

    /// Hiding the tools pane lays its text out once more with nothing
    /// visible, which keeps only a file's first line, and the slide back in
    /// shows that until it ends. A window's height from where the reader was
    /// stays laid out instead.
    override func viewportBounds(for controller: NSTextViewportLayoutController) -> CGRect {
        var bounds = super.viewportBounds(for: controller)
        guard visibleRect.isEmpty else {
            visibleTop = bounds.minY
            return bounds
        }
        guard let visibleTop, let window else { return bounds }
        let height = max(bounds.height, window.frame.height)
        bounds.origin.y = max(0, min(visibleTop, frame.height - height))
        bounds.size.height = height
        return bounds
    }
    #endif

    /// A file leaving the window, collapsed or dropped by the lazy list, may
    /// be freed next, and the finder does not retain its client.
    override func viewWillMove(toWindow newWindow: NSWindow?) {
        super.viewWillMove(toWindow: newWindow)
        if newWindow == nil { finder?.detach(self) }
    }

    func configure() {
        isEditable = false
        isSelectable = true
        isRichText = true
        importsGraphics = false
        allowsUndo = false
        usesRuler = false
        usesFontPanel = false
        usesFindBar = false
        drawsBackground = false
        isAutomaticLinkDetectionEnabled = false
        isContinuousSpellCheckingEnabled = false
        isHorizontallyResizable = true
        isVerticallyResizable = false
        autoresizingMask = []
        textContainerInset = NSSize(width: DiffTextMetrics.textInset, height: 0)
        textLayoutManager?.delegate = self
        if let container = textContainer {
            container.widthTracksTextView = false
            container.heightTracksTextView = false
            container.lineFragmentPadding = 0
            container.size = NSSize(width: CGFloat.greatestFiniteMagnitude, height: .greatestFiniteMagnitude)
        }
        setAccessibilityIdentifier(AccessibilityID.conversationToolsReviewFile)
        setAccessibilityRoleDescription("diff")
    }

    func show(_ text: DiffFileText) {
        diffText = text
        textStorage?.setAttributedString(text.string)
        setSelectedRange(NSRange(location: 0, length: 0))
        finder?.noteTextChanged(in: self)
        needsDisplay = true
    }

    override func drawBackground(in rect: NSRect) {
        super.drawBackground(in: rect)
        guard let text = diffText,
              let indices = text.lineIndices(in: rect.minY...rect.maxY)
        else { return }
        let lineHeight = text.metrics.lineHeight
        for index in indices {
            let band = NSRect(x: rect.minX, y: CGFloat(index) * lineHeight, width: rect.width, height: lineHeight)
            for color in DiffLineStyle.backgrounds(for: text.lines[index].kind, marked: markedLines?.contains(index) == true) {
                color.setFill()
                band.fill(using: .sourceOver)
            }
        }
    }

    // MARK: Comment

    private var takesComments: Bool { (enclosingScrollView as? DiffFileScrollView)?.onComment != nil }

    @objc func commentOnLines(_ sender: Any?) {
        let range = selectedRange()
        guard range.length > 0, let text = diffText,
              let first = text.lineIndex(containing: range.location),
              let last = text.lineIndex(containing: NSMaxRange(range) - 1)
        else { return }
        (enclosingScrollView as? DiffFileScrollView)?.comment(on: first...last)
    }

    /// Its shortcut is the transcript's Reply…, handled in `performKeyEquivalent`.
    override func menu(for event: NSEvent) -> NSMenu? {
        let menu = super.menu(for: event)
        guard takesComments, let menu else { return menu }
        let item = NSMenuItem(title: "Comment on Lines", action: #selector(commentOnLines(_:)), keyEquivalent: "r")
        item.keyEquivalentModifierMask = [.command, .shift]
        item.target = self
        menu.insertItem(item, at: 0)
        menu.insertItem(.separator(), at: 1)
        return menu
    }

    // MARK: Copy

    override var writablePasteboardTypes: [NSPasteboard.PasteboardType] { [.string] }

    override func writeSelection(to pboard: NSPasteboard, type: NSPasteboard.PasteboardType) -> Bool {
        guard type == .string, let text = diffText else {
            return super.writeSelection(to: pboard, type: type)
        }
        let ranges = selectedRanges.map(\.rangeValue)
        return pboard.setString(text.copiedText(in: ranges), forType: .string)
    }

    // MARK: Find

    /// Find runs in the Review pane's find bar, searching the file that has
    /// focus, rather than in a bar inside this file's card.
    override func performTextFinderAction(_ sender: Any?) {
        guard let action = Self.finderAction(sender), let finder else {
            return super.performTextFinderAction(sender)
        }
        finder.perform(action, in: self)
    }

    override func performFindPanelAction(_ sender: Any?) {
        performTextFinderAction(sender)
    }

    override func validateUserInterfaceItem(_ item: NSValidatedUserInterfaceItem) -> Bool {
        if item.action == #selector(commentOnLines(_:)) {
            return takesComments && selectedRange().length > 0
        }
        if item.action == #selector(performTextFinderAction(_:))
            || item.action == #selector(performFindPanelAction(_:)) {
            guard let action = NSTextFinder.Action(rawValue: item.tag), let finder else { return false }
            return finder.validate(action, in: self)
        }
        return super.validateUserInterfaceItem(item)
    }

    /// The find shortcuts work even where the menu bar has no Find items.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if window?.firstResponder === self, takesComments, selectedRange().length > 0,
           event.modifierFlags.intersection(.deviceIndependentFlagsMask) == [.command, .shift],
           event.charactersIgnoringModifiers?.lowercased() == "r" {
            commentOnLines(nil)
            return true
        }
        guard window?.firstResponder === self, let finder,
              let action = Self.finderAction(for: event)
        else { return super.performKeyEquivalent(with: event) }
        guard finder.validate(action, in: self) else { return false }
        finder.perform(action, in: self)
        return true
    }

    private static func finderAction(_ sender: Any?) -> NSTextFinder.Action? {
        guard let tag = (sender as? NSValidatedUserInterfaceItem)?.tag else { return nil }
        return NSTextFinder.Action(rawValue: tag)
    }

    private static func finderAction(for event: NSEvent) -> NSTextFinder.Action? {
        let modifiers = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        switch (event.charactersIgnoringModifiers?.lowercased(), modifiers) {
        case ("f", .command): return .showFindInterface
        case ("g", .command): return .nextMatch
        case ("g", [.command, .shift]): return .previousMatch
        case ("e", .command): return .setSearchString
        default: return nil
        }
    }
}

/// The text view is its own finder client. AppKit's conformance is not
/// public, so the geometry comes from the TextKit 2 layout here.
extension DiffTextView: @MainActor NSTextFinderClient {
    var firstSelectedRange: NSRange { selectedRange() }

    var allowsMultipleSelection: Bool { false }

    func contentView(at index: Int, effectiveCharacterRange outRange: NSRangePointer) -> NSView {
        outRange.pointee = NSRange(location: 0, length: (string as NSString).length)
        return self
    }

    func rects(forCharacterRange range: NSRange) -> [NSValue]? {
        guard let layout = textLayoutManager,
              let content = layout.textContentManager,
              let start = content.location(content.documentRange.location, offsetBy: range.location),
              let end = content.location(start, offsetBy: range.length),
              let textRange = NSTextRange(location: start, end: end)
        else { return nil }
        let origin = textContainerOrigin
        var rects: [NSValue] = []
        layout.enumerateTextSegments(in: textRange, type: .standard, options: []) { _, frame, _, _ in
            rects.append(NSValue(rect: frame.offsetBy(dx: origin.x, dy: origin.y)))
            return true
        }
        return rects
    }

    var visibleCharacterRanges: [NSValue] {
        guard let text = diffText, let indices = text.lineIndices(in: visibleRect.minY...visibleRect.maxY) else {
            return []
        }
        let first = text.lines[indices.lowerBound].range
        let last = text.lines[indices.upperBound].range
        return [NSValue(range: NSRange(location: first.location, length: NSMaxRange(last) - first.location))]
    }

    func drawCharacters(in range: NSRange, forContentView view: NSView) {
        guard let rect = rects(forCharacterRange: range)?.first?.rectValue,
              let storage = textStorage,
              NSMaxRange(range) <= storage.length
        else { return }
        // Without a line fragment origin, the rect's origin is the baseline.
        let characters = storage.attributedSubstring(from: range)
        let font = characters.attribute(.font, at: 0, effectiveRange: nil) as? NSFont
            ?? diffText?.metrics.codeFont ?? .monospacedSystemFont(ofSize: 0, weight: .regular)
        let baseline = rect.minY + DiffTextMetrics.centeredBaseline(lineHeight: rect.height, font: font)
        characters.draw(with: NSRect(x: rect.minX, y: baseline, width: rect.width, height: 0), options: [])
    }
}

/// The ruler beside a file's text: line numbers and change markers, with the
/// line backgrounds continued under them. It does not scroll sideways. A click
/// or drag on it comments on those lines.
final class DiffGutterView: NSRulerView {
    weak var textView: DiffTextView?
    /// The text lines of each comment, which a bar runs beside.
    var commentedLines: Set<ClosedRange<Int>> = [] {
        didSet { needsDisplay = true }
    }
    /// Where a drag over the line numbers began.
    private var dragAnchor: Int?

    override var isFlipped: Bool { true }

    override var requiredThickness: CGFloat { ruleThickness }

    /// The bars, for a reader who cannot see them.
    override func accessibilityValue() -> Any? {
        guard let lines = textView?.diffText?.lines else { return nil }
        let places = commentedLines.sorted { $0.lowerBound < $1.lowerBound }.compactMap { range -> String? in
            let numbers = range.clamped(to: 0...max(0, lines.count - 1)).compactMap { lines[$0].displayNumber }
            guard let first = numbers.first, let last = numbers.last else { return nil }
            return first == last ? "line \(first)" : "lines \(first) to \(last)"
        }
        return places.isEmpty ? nil : "Comments on " + places.joined(separator: ", ")
    }

    override func draw(_ dirtyRect: NSRect) {
        // A view no longer clips to its bounds, and the dirty rect can run
        // past them, over the text the ruler floats beside.
        let dirtyRect = dirtyRect.intersection(bounds)
        ReviewColors.editorBackgroundNS.setFill()
        dirtyRect.fill()
        guard let textView, let text = textView.diffText else { return }
        // The ruler and the text share their vertical extent; the scroll
        // view never scrolls vertically, but convert rather than assume.
        let offset = convert(NSPoint.zero, from: textView).y
        guard let indices = text.lineIndices(in: (dirtyRect.minY - offset)...(dirtyRect.maxY - offset)) else {
            return
        }
        let metrics = text.metrics
        let lineHeight = metrics.lineHeight
        for index in indices {
            let line = text.lines[index]
            let band = NSRect(x: 0, y: offset + CGFloat(index) * lineHeight, width: bounds.width, height: lineHeight)
            for background in DiffLineStyle.backgrounds(for: line.kind, marked: textView.markedLines?.contains(index) == true) {
                background.setFill()
                band.fill(using: .sourceOver)
            }
            if let marker = DiffLineStyle.marker(for: line.kind) {
                marker.setFill()
                NSRect(x: 0, y: band.minY, width: DiffTextMetrics.markerWidth, height: lineHeight).fill()
            }
            let trailing = bounds.width - DiffTextMetrics.gutterPadding
            if case .separator = line.kind {
                drawSeparatorGlyph(in: band, trailing: trailing, metrics: metrics)
            } else if let number = line.displayNumber {
                let label = NSAttributedString(string: String(number), attributes: [
                    .font: metrics.gutterFont,
                    .foregroundColor: DiffLineStyle.numberColor(for: line.kind),
                ])
                // On the code's baseline, not centered: the numbers are a
                // smaller size than the code beside them.
                let y = band.minY + metrics.codeBaseline - metrics.gutterFont.ascender
                label.draw(at: NSPoint(x: trailing - label.size().width, y: y))
            }
        }
        // Over the line backgrounds, so each comment's bar is one piece.
        NSColor.controlAccentColor.setFill()
        let barWidth = DiffTextMetrics.commentBarWidth
        for range in commentedLines where range.overlaps(indices) {
            let bar = NSRect(
                x: DiffTextMetrics.markerWidth + 3,
                y: offset + CGFloat(range.lowerBound) * lineHeight,
                width: barWidth,
                height: CGFloat(range.count) * lineHeight
            ).insetBy(dx: 0, dy: 2)
            NSBezierPath(roundedRect: bar, xRadius: barWidth / 2, yRadius: barWidth / 2).fill()
        }
    }

    private func drawSeparatorGlyph(in band: NSRect, trailing: CGFloat, metrics: DiffTextMetrics) {
        let configuration = NSImage.SymbolConfiguration(pointSize: 9, weight: .semibold)
            .applying(NSImage.SymbolConfiguration(hierarchicalColor: ReviewColors.secondaryTextNS))
        guard let image = NSImage(systemSymbolName: "chevron.up.chevron.down", accessibilityDescription: nil)?
            .withSymbolConfiguration(configuration)
        else { return }
        let size = image.size
        let leading = DiffTextMetrics.markerWidth + DiffTextMetrics.gutterPadding
        let x = leading + (trailing - leading - size.width) / 2
        image.draw(in: NSRect(x: x, y: band.midY - size.height / 2, width: size.width, height: size.height))
    }

    private var fileView: DiffFileScrollView? { scrollView as? DiffFileScrollView }

    /// The text line at an event, held to the file's lines.
    private func lineIndex(at event: NSEvent) -> Int? {
        guard let textView, let text = textView.diffText, !text.lines.isEmpty else { return nil }
        let y = textView.convert(event.locationInWindow, from: nil).y
        return min(text.lines.count - 1, max(0, Int(floor(y / text.metrics.lineHeight))))
    }

    /// Forgets a drag whose anchor counts lines of text no longer shown.
    func cancelDrag() {
        dragAnchor = nil
    }

    override func mouseDown(with event: NSEvent) {
        guard let fileView, fileView.onComment != nil, let index = lineIndex(at: event) else { return }
        fileView.closeCommentPopover()
        dragAnchor = index
        fileView.markLines(index...index)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let dragAnchor else { return }
        // The scroll view's own scrolling is sideways; the list's is not.
        fileView?.autoscroll(with: event)
        guard let index = lineIndex(at: event) else { return }
        fileView?.markLines(min(dragAnchor, index)...max(dragAnchor, index))
    }

    override func mouseUp(with event: NSEvent) {
        guard let dragAnchor else { return }
        self.dragAnchor = nil
        guard let index = lineIndex(at: event) else { return }
        fileView?.comment(on: min(dragAnchor, index)...max(dragAnchor, index))
    }
}

extension DiffTextView: @MainActor NSTextLayoutManagerDelegate {
    func textLayoutManager(
        _ textLayoutManager: NSTextLayoutManager,
        textLayoutFragmentFor location: any NSTextLocation,
        in textElement: NSTextElement
    ) -> NSTextLayoutFragment {
        DiffLayoutFragment(textElement: textElement, range: textElement.elementRange)
    }
}

/// Draws a line's glyphs centered in its fixed height. TextKit 2 puts a tall
/// line's spare height above the glyphs; moving the drawing, not the layout,
/// keeps every line fragment at its index's band for selection and hits.
final class DiffLayoutFragment: NSTextLayoutFragment {
    /// How far up the glyphs are drawn from where TextKit placed them.
    var glyphLift: CGFloat {
        guard let line = textLineFragments.first, line.characterRange.length > 0,
              let font = line.attributedString.attribute(
                  .font, at: line.characterRange.location, effectiveRange: nil
              ) as? NSFont
        else { return 0 }
        let placed = line.typographicBounds.minY + line.glyphOrigin.y
        let centered = DiffTextMetrics.centeredBaseline(lineHeight: line.typographicBounds.height, font: font)
        return max(0, placed - centered)
    }

    override var renderingSurfaceBounds: CGRect {
        let bounds = super.renderingSurfaceBounds
        return bounds.union(bounds.offsetBy(dx: 0, dy: -glyphLift))
    }

    override func draw(at point: CGPoint, in context: CGContext) {
        super.draw(at: CGPoint(x: point.x, y: point.y - glyphLift), in: context)
    }
}

/// The colors a line kind takes in the text and the gutter.
enum DiffLineStyle {
    static func background(for kind: DiffFileText.Line.Kind) -> NSColor? {
        switch kind {
        case .separator: return ReviewColors.separatorBackgroundNS.withAlphaComponent(0.5)
        case .diff(.addition): return ReviewColors.additionBackgroundNS
        case .diff(.deletion): return ReviewColors.deletionBackgroundNS
        case .diff(.hunk): return ReviewColors.hunkBackgroundNS
        case .diff(.metadata), .diff(.note): return ReviewColors.separatorBackgroundNS
        case .diff(.context): return nil
        }
    }

    /// The line's own background, then the tint of a comment being made on it.
    static func backgrounds(for kind: DiffFileText.Line.Kind, marked: Bool) -> [NSColor] {
        let tint = marked ? NSColor.controlAccentColor.withAlphaComponent(0.18) : nil
        return [background(for: kind), tint].compactMap { $0 }
    }

    static func marker(for kind: DiffFileText.Line.Kind) -> NSColor? {
        switch kind {
        case .diff(.addition): return ReviewColors.additionAccentNS
        case .diff(.deletion): return ReviewColors.deletionAccentNS
        default: return nil
        }
    }

    static func numberColor(for kind: DiffFileText.Line.Kind) -> NSColor {
        switch kind {
        case .diff(.addition): return ReviewColors.additionAccentNS
        case .diff(.deletion): return ReviewColors.deletionAccentNS
        default: return ReviewColors.tertiaryTextNS
        }
    }
}

// MARK: - Find

/// Review's find bar, above its file list. It searches whichever file's text
/// view last asked for it, so one bar serves every file instead of each card
/// growing its own.
@MainActor
@Observable
final class DiffFindController: NSObject, @MainActor NSTextFinderBarContainer {
    @ObservationIgnored private let finder = NSTextFinder()
    @ObservationIgnored private weak var client: DiffTextView?

    var findBarView: NSView?
    var isFindBarVisible = false
    /// Bumped when the bar's height changes, so its host measures it again.
    private(set) var barHeightGeneration = 0

    override init() {
        super.init()
        finder.findBarContainer = self
        finder.isIncrementalSearchingEnabled = true
        finder.incrementalSearchingShouldDimContentView = false
    }

    func findBarViewDidChangeHeight() {
        barHeightGeneration += 1
    }

    func contentView() -> NSView? { client }

    func perform(_ action: NSTextFinder.Action, in textView: DiffTextView) {
        attach(textView)
        finder.performAction(action)
    }

    /// Showing the bar is always available; the finder reports it invalid
    /// until a bar exists.
    func validate(_ action: NSTextFinder.Action, in textView: DiffTextView) -> Bool {
        attach(textView)
        return action == .showFindInterface || finder.validateAction(action)
    }

    /// A different file, or the same file with new text, starts the search
    /// over in it.
    private func attach(_ textView: DiffTextView) {
        guard client !== textView else { return }
        client = textView
        finder.client = textView
        finder.noteClientStringWillChange()
    }

    /// `NSTextFinder.client` is unretained, so a file whose text view is
    /// going away stops being searched. The bar stays; the next Find in a
    /// file searches that one.
    func detach(_ textView: DiffTextView) {
        guard client === textView else { return }
        client = nil
        finder.client = nil
        finder.noteClientStringWillChange()
    }

    /// Whether the finder is searching `textView`.
    func isSearching(_ textView: DiffTextView) -> Bool {
        client === textView && finder.client === textView
    }

    /// The finder focuses its field when it shows the bar, which is before
    /// SwiftUI puts the bar in the window, leaving the keyboard with the
    /// window; showing it again once it is there focuses the field, as a
    /// second Find does. A pane coming back with the bar open leaves the
    /// keyboard where the reader has it.
    func findBarDidMoveToWindow(_ window: NSWindow) {
        guard isFindBarVisible, let client else { return }
        guard window.firstResponder === window || window.firstResponder === client else { return }
        finder.performAction(.showFindInterface)
    }

    /// The file under search changed text.
    func noteTextChanged(in textView: DiffTextView) {
        guard client === textView else { return }
        finder.noteClientStringWillChange()
    }
}

/// Hosts the find bar's view at its own height.
struct DiffFindBar: NSViewRepresentable {
    let controller: DiffFindController
    let bar: NSView

    func makeNSView(context: Context) -> NSView {
        let container = Host()
        container.controller = controller
        container.addSubview(bar)
        return container
    }

    final class Host: NSView {
        weak var controller: DiffFindController?

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if let window { controller?.findBarDidMoveToWindow(window) }
        }
    }

    func updateNSView(_ container: NSView, context: Context) {
        _ = controller.barHeightGeneration
        if bar.superview !== container {
            container.subviews.forEach { $0.removeFromSuperview() }
            container.addSubview(bar)
        }
        bar.autoresizingMask = [.width]
        bar.frame = NSRect(x: 0, y: 0, width: container.bounds.width, height: bar.frame.height)
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSView, context: Context) -> CGSize? {
        _ = controller.barHeightGeneration
        let width = proposal.width ?? nsView.bounds.width
        bar.frame.size.width = width
        return CGSize(width: width, height: bar.frame.height)
    }
}
