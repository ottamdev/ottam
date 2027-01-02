#if DEBUG
import OttamMarkdownParser
import UIKit

/// One reply as a single run of text: its blocks in reading order, one
/// character apart. Positions are UTF-16 offsets, as `UITextInput` counts.
struct LabSelectionDocument {
    /// An end of the selection. It belongs to a block, so it stays put when
    /// text arrives or older turns load above.
    struct Place: Equatable {
        var id: LabBlockID
        var offset: Int
    }

    struct Part {
        enum Kind {
            /// Selected by the character.
            case text
            /// Code or a table: selected and copied all or nothing.
            case whole
            /// A tool card or an image: passed over.
            case skipped
        }

        let block: LabBlock
        let version: Int
        let kind: Kind
        let text: NSString
        let marker: String
        var start = 0
        var end: Int { start + text.length }

        init(_ block: LabBlock) {
            self.block = block
            version = block.version
            var text = ""
            var marker = ""
            var kind = Kind.skipped
            if case .markdown(let node) = block.content {
                if block.content.isPlainText {
                    kind = .text
                    text = String(node.inline.characters)
                    if case .listItem(_, let bullet, false) = node.kind { marker = bullet.text }
                } else {
                    text = Self.source(of: node)
                    if !text.isEmpty { kind = .whole }
                }
            }
            self.kind = kind
            self.text = text as NSString
            self.marker = marker
        }

        private static func source(of node: MarkdownBlockNode) -> String {
            switch node.kind {
            case .codeBlock(_, let code): code
            // Cells as a spreadsheet takes them.
            case .table(let header, let rows, _):
                ((header.map { [$0] } ?? []) + rows)
                    .map { $0.map { String($0.characters) }.joined(separator: "\t") }.joined(separator: "\n")
            default: ""
            }
        }

        /// What `range` covers of this part, in its own offsets.
        func covered(by range: NSRange) -> NSRange? {
            guard kind != .skipped,
                  let shared = NSRange(location: start, length: text.length).intersection(range), shared.length > 0
            else { return nil }
            return kind == .whole
                ? NSRange(location: 0, length: text.length)
                : NSRange(location: shared.location - start, length: shared.length)
        }
    }

    let firstRow: Int
    let parts: [Part]
    var length: Int { parts.last { $0.kind != .skipped }?.end ?? 0 }

    /// The reply around `row`, taking what has not changed from `old`.
    init?(around row: Int, in blocks: [LabBlock], reusing old: LabSelectionDocument? = nil) {
        guard blocks.indices.contains(row), blocks[row].id.part == .reply else { return nil }
        let turn = blocks[row].id.turn
        func isInReply(_ row: Int) -> Bool { blocks[row].id.turn == turn && blocks[row].id.part == .reply }
        var first = row
        while first > 0, isInReply(first - 1) { first -= 1 }
        var last = row
        while last + 1 < blocks.count, isInReply(last + 1) { last += 1 }
        firstRow = first
        var start = 0
        parts = blocks[first...last].enumerated().map { index, block in
            var part = old.flatMap { old in
                old.parts.indices.contains(index) && old.parts[index].block === block
                    && old.parts[index].version == block.version ? old.parts[index] : nil
            } ?? Part(block)
            part.start = start
            if part.kind != .skipped { start = part.end + 1 }
            return part
        }
    }

    func offset(of place: Place) -> Int? {
        guard let part = parts.first(where: { $0.block.id == place.id }), part.kind != .skipped else { return nil }
        return part.start + min(place.offset, part.text.length)
    }

    /// The end of one part and the start of the next are different places.
    func place(at offset: Int) -> Place? {
        let part = parts.last { $0.kind != .skipped && $0.start <= offset }
        return part.map { Place(id: $0.block.id, offset: min(offset - $0.start, $0.text.length)) }
    }

    /// Where the characters `range` covered in `old` are now, or nil if none are
    /// left. Text that arrives can also change what came before it: a link that
    /// closes drops its brackets and address.
    func range(of range: NSRange, in old: LabSelectionDocument) -> NSRange? {
        func offset(_ place: Place?) -> Int? {
            guard let place, let before = old.parts.first(where: { $0.block.id == place.id }),
                  let now = parts.first(where: { $0.block.id == place.id }), now.kind != .skipped else { return nil }
            return now.start + Self.moved(place.offset, from: before.text, to: now.text)
        }
        guard let from = offset(old.place(at: range.location)), let to = offset(old.place(at: NSMaxRange(range))), from < to
        else { return nil }
        return NSRange(location: from, length: to - from)
    }

    /// Text grows at its end, and markup that closes only takes characters away,
    /// so an offset is now how many of the characters before it are left.
    private static func moved(_ offset: Int, from old: NSString, to new: NSString) -> Int {
        var left = 0
        for index in 0..<offset where left < new.length && old.character(at: index) == new.character(at: left) { left += 1 }
        return left
    }

    /// What copying gives: blocks a blank line apart, list items on their own
    /// lines with their markers. Words inside one item come without its marker.
    func copied(_ range: NSRange) -> String {
        var result = ""
        var wasListItem: Bool?
        for part in parts {
            guard let piece = part.covered(by: range) else { continue }
            let isListItem = !part.marker.isEmpty
            if let wasListItem { result += wasListItem && isListItem ? "\n" : "\n\n" }
            let goesBeyond = range.location < part.start || NSMaxRange(range) > part.end
            if isListItem, piece.location == 0, goesBeyond { result += part.marker + " " }
            result += part.text.substring(with: piece)
            wasListItem = isListItem
        }
        return result
    }

    func text(in range: NSRange) -> String {
        parts.compactMap { part in part.covered(by: range).map(part.text.substring) }.joined(separator: "\n")
    }
}

private final class LabTextPosition: UITextPosition {
    let offset: Int
    init(_ offset: Int) { self.offset = offset }
}

private final class LabTextRange: UITextRange {
    let range: NSRange
    init(_ range: NSRange) { self.range = range }
    override var start: UITextPosition { LabTextPosition(range.location) }
    override var end: UITextPosition { LabTextPosition(NSMaxRange(range)) }
    override var isEmpty: Bool { range.length == 0 }
}

private final class LabSelectionRect: UITextSelectionRect {
    private let place: CGRect
    private let isFirst: Bool
    private let isLast: Bool

    init(_ place: CGRect, isFirst: Bool, isLast: Bool) {
        self.place = place
        self.isFirst = isFirst
        self.isLast = isLast
    }

    override var rect: CGRect { place }
    override var writingDirection: NSWritingDirection { .leftToRight }
    override var containsStart: Bool { isFirst }
    override var containsEnd: Bool { isLast }
    override var isVertical: Bool { false }
}

/// Selects text across a whole reply.
///
/// A text view selects only inside itself, and each row is its own view. This one
/// lies over the list, in the list's content coordinates, and is the reply's
/// `UITextInput`. The system draws the highlight, handles, magnifier and menu;
/// this says where the text is. It takes touches only on its handles.
final class LabSelectionView: UIView {
    private weak var list: UICollectionView?
    /// UI tests read the selection from the list, which shows them only its rows
    /// and itself.
    private var isTested = false
    private let columns: LabColumnLayout
    private let transcript: LabTranscript
    /// Holds the highlight, under the rows so that it does not tint the text.
    let underlay = UIView()

    private var document: LabSelectionDocument?
    private var ends: (from: LabSelectionDocument.Place, to: LabSelectionDocument.Place)?
    private var shown: [CGRect] = []
    /// The layouts of the rows the selection starts and ends in, on screen or not.
    private var layouts: [LabBlockID: (version: Int, layout: LabNativeLayout)] = [:]
    private var layoutsMetrics: LabNativeMetrics?

    private enum Drag {
        /// Holding a word and sweeping from it.
        case words(NSRange)
        /// Moving one handle; the other end stays.
        case handle(fixed: Int, grab: CGVector)
    }

    private var drag: Drag?
    private var fingerInWindow = CGPoint.zero
    private var loupe: UITextLoupeSession?
    private var scrolling: CADisplayLink?

    private lazy var display = UITextSelectionDisplayInteraction(textInput: self, delegate: self)
    private lazy var menu = UIEditMenuInteraction(delegate: self)

    init(list: UICollectionView, columns: LabColumnLayout, transcript: LabTranscript, isTested: Bool) {
        self.list = list
        self.columns = columns
        self.transcript = transcript
        super.init(frame: .zero)
        isHidden = true
        layer.zPosition = 1
        underlay.layer.zPosition = -1
        underlay.isUserInteractionEnabled = false
        list.addSubview(underlay)
        list.addSubview(self)
        addInteraction(display)
        addInteraction(menu)

        let handle = UILongPressGestureRecognizer(target: self, action: #selector(handleDragged))
        handle.minimumPressDuration = 0
        addGestureRecognizer(handle)
        list.addGestureRecognizer(UILongPressGestureRecognizer(target: self, action: #selector(held)))
        let tap = UITapGestureRecognizer(target: self, action: #selector(tapped))
        tap.delegate = self
        list.addGestureRecognizer(tap)

        self.isTested = isTested
        if isTested { list.accessibilityIdentifier = "lab.list" }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    // MARK: State

    var isActive: Bool { document != nil }
    var selectedCharacters: Int { range?.length ?? 0 }

    private var range: NSRange? {
        guard let document, let ends, let from = document.offset(of: ends.from), let to = document.offset(of: ends.to)
        else { return nil }
        return NSRange(location: from, length: to - from)
    }

    private func select(_ range: NSRange) {
        guard range.length > 0, let document, let from = document.place(at: range.location),
              let to = document.place(at: NSMaxRange(range)) else { return }
        ends = (from, to)
        refresh()
    }

    /// Everything the last reply has so far, for measuring.
    func selectLastReply() {
        guard let row = transcript.blocks.lastIndex(where: { $0.id.part == .reply }) else { return }
        document = LabSelectionDocument(around: row, in: transcript.blocks)
        if let document { select(NSRange(location: 0, length: document.length)) }
    }

    func clear() {
        guard document != nil else { return }
        endDrag()
        menu.dismissMenu()
        document = nil
        ends = nil
        layouts = [:]
        refresh()
    }

    /// The transcript changed. The selection keeps its words, wherever they are now.
    func update() {
        guard let old = document, let first = old.parts.first else { return }
        let before = range
        let blocks = transcript.blocks
        let row = blocks.indices.contains(old.firstRow) && blocks[old.firstRow] === first.block
            ? old.firstRow : blocks.firstIndex { $0 === first.block }
        document = row.flatMap { LabSelectionDocument(around: $0, in: blocks, reusing: old) }
        // An end that turned into a card, or was taken back, leaves nothing to hold.
        guard let document, let before, let now = document.range(of: before, in: old) else { return clear() }
        switch drag {
        case .words(let word): drag = .words(document.range(of: word, in: old) ?? now)
        case .handle(let fixed, let grab):
            drag = .handle(fixed: fixed == before.location ? now.location : NSMaxRange(now), grab: grab)
        case nil: break
        }
        if now != range { select(now) }
    }

    /// Rows moved, or the selection did.
    func refresh() {
        guard isActive || !shown.isEmpty else { return }
        let size = CGSize(width: columns.collectionViewContentSize.width, height: columns.rowsEnd)
        if frame.size != size {
            frame.size = size
            underlay.frame.size = size
        }
        let rects = range.map(rects) ?? []
        guard rects != shown || rects.isEmpty != isHidden else { return }
        shown = rects
        isHidden = rects.isEmpty
        display.isActivated = !rects.isEmpty
        display.setNeedsSelectionUpdate()
        display.layoutManagedSubviews()
        if isTested { describeForTests() }
    }

    /// Where the handles are in the window, then the selected text.
    private func describeForTests() {
        guard let range, let text = document?.copied(range) else {
            list?.accessibilityValue = nil
            return
        }
        let ends = [caret(at: range.location), caret(at: NSMaxRange(range))].map { convert($0, to: nil) }
        list?.accessibilityValue = ends.map { "\(Int($0.midX)) \(Int($0.midY))" }.joined(separator: " ") + "\n" + text
    }

    // MARK: Where the text is

    private func layout(of part: LabSelectionDocument.Part) -> LabNativeLayout? {
        if layoutsMetrics != transcript.metrics {
            layoutsMetrics = transcript.metrics
            layouts = [:]
        }
        if let known = layouts[part.block.id], known.version == part.version { return known.layout }
        guard let layout = LabNativeLayout(part.block.content, transcript.metrics) else { return nil }
        if layouts.count > 16 { layouts = [:] }
        layouts[part.block.id] = (part.version, layout)
        return layout
    }

    private var columnWidth: CGFloat { transcript.metrics.width }

    /// Lines for the rows the selection starts and ends in, one block for
    /// everything between, so a long selection costs no more than a short one.
    private func rects(for range: NSRange) -> [CGRect] {
        guard let document else { return [] }
        let left: CGFloat = 16
        let right = columnWidth - 16
        var result: [CGRect] = []
        var isBlock = false
        for (index, part) in document.parts.enumerated() {
            guard let piece = part.covered(by: range) else {
                isBlock = false
                continue
            }
            let row = columns.frame(ofRow: document.firstRow + index)
            let isFirst = range.location >= part.start
            let isLast = NSMaxRange(range) <= part.end
            guard part.kind == .text, isFirst || isLast, let layout = layout(of: part) else {
                let block = CGRect(x: left, y: row.minY, width: right - left, height: row.height)
                if isBlock, let last = result.last { result[result.count - 1] = last.union(block) } else { result.append(block) }
                isBlock = true
                continue
            }
            isBlock = false
            for line in layout.lines {
                guard let part = line.range.intersection(piece), part.length > 0 else { continue }
                let endsLine = NSMaxRange(piece) > NSMaxRange(line.range)
                    || (NSMaxRange(line.range) == layout.text.length && !isLast)
                let from = part.location == line.range.location && !(isFirst && part.location == piece.location)
                    ? left : layout.x(of: part.location, in: line)
                let to = endsLine ? right : layout.x(of: NSMaxRange(part), in: line)
                var rect = CGRect(x: from, y: line.frame.minY, width: max(1, to - from), height: line.frame.height)
                if line.range.location == 0, !isFirst { rect = rect.union(CGRect(x: from, y: 0, width: 1, height: 1)) }
                if endsLine, NSMaxRange(line.range) == layout.text.length { rect.size.height = row.height - rect.minY }
                result.append(rect.offsetBy(dx: 0, dy: row.minY))
            }
        }
        return withLineAtEachEnd(result, of: range)
    }

    /// The system makes a handle as tall as the rectangle it is on, so code or a
    /// table at an end gives it one line of its own.
    private func withLineAtEachEnd(_ rects: [CGRect], of range: NSRange) -> [CGRect] {
        guard let document, !rects.isEmpty else { return rects }
        let line = UIFont.preferredFont(forTextStyle: .body, compatibleWith: traitCollection).lineHeight
        let covered = document.parts.filter { $0.covered(by: range) != nil }
        var rects = rects
        if covered.first?.kind == .whole, rects[0].height > 2 * line {
            let split = rects[0].divided(atDistance: line, from: .minYEdge)
            rects.replaceSubrange(0...0, with: [split.slice, split.remainder])
        }
        if covered.last?.kind == .whole, let last = rects.last, last.height > 2 * line {
            let split = last.divided(atDistance: line, from: .maxYEdge)
            rects.replaceSubrange((rects.count - 1)..., with: [split.remainder, split.slice])
        }
        return rects
    }

    private func caret(at offset: Int) -> CGRect {
        guard let document, let place = document.place(at: offset),
              let index = document.parts.firstIndex(where: { $0.block.id == place.id }) else { return .zero }
        let part = document.parts[index]
        let row = columns.frame(ofRow: document.firstRow + index)
        guard part.kind == .text, let layout = layout(of: part) else {
            let x = place.offset == 0 ? 16 : columnWidth - 18
            return CGRect(x: x, y: row.minY, width: 2, height: row.height)
        }
        return layout.caret(at: place.offset).offsetBy(dx: 0, dy: row.minY)
    }

    /// The place in the reply nearest to a point.
    private func offset(near point: CGPoint) -> Int? {
        guard let document else { return nil }
        let index = min(max(columns.row(at: point.y) - document.firstRow, 0), document.parts.count - 1)
        let part = document.parts[index]
        let row = columns.frame(ofRow: document.firstRow + index)
        let isAbove = point.y < row.midY
        switch part.kind {
        case .text:
            guard let layout = layout(of: part) else { return nil }
            return part.start + layout.index(near: CGPoint(x: point.x, y: point.y - row.minY))
        case .whole:
            return isAbove ? part.start : part.end
        case .skipped:
            let before = document.parts[..<index].last { $0.kind != .skipped }?.end
            let after = document.parts[(index + 1)...].first { $0.kind != .skipped }?.start
            return isAbove ? before ?? after : after ?? before
        }
    }

    /// The word at a place, or all of the code or table there.
    private func word(at offset: Int) -> NSRange? {
        guard let document, let place = document.place(at: offset),
              let part = document.parts.first(where: { $0.block.id == place.id }), part.text.length > 0
        else { return nil }
        guard part.kind == .text else { return NSRange(location: part.start, length: part.text.length) }
        let local = min(place.offset, part.text.length - 1)
        let whole = CFRange(location: 0, length: part.text.length)
        let words = CFStringTokenizerCreate(nil, part.text, whole, kCFStringTokenizerUnitWord, nil)
        // On a space, the word beside it.
        for index in [local, local - 1, local + 1] where (0..<part.text.length).contains(index) {
            guard !CFStringTokenizerGoToTokenAtIndex(words, index).isEmpty else { continue }
            let word = CFStringTokenizerGetCurrentTokenRange(words)
            return NSRange(location: part.start + word.location, length: word.length)
        }
        let range = part.text.rangeOfComposedCharacterSequence(at: local)
        return NSRange(location: part.start + range.location, length: range.length)
    }

    // MARK: Touches

    override func point(inside point: CGPoint, with event: UIEvent?) -> Bool { !isHidden && handle(at: point) != nil }

    private enum Handle { case from, to }

    private func handle(at point: CGPoint) -> Handle? {
        guard let first = shown.first, let last = shown.last else { return nil }
        // The knobs sit above the start and below the end.
        let from = CGRect(x: first.minX, y: first.minY - 10, width: 0, height: min(first.height, 60) + 10)
        let to = CGRect(x: last.maxX, y: last.maxY - min(last.height, 60), width: 0, height: min(last.height, 60) + 10)
        func distance(_ rect: CGRect) -> CGFloat {
            hypot(max(rect.minX - point.x, 0, point.x - rect.maxX), max(rect.minY - point.y, 0, point.y - rect.maxY))
        }
        let nearest = min(distance(from), distance(to))
        guard nearest <= 22 else { return nil }
        return distance(from) < distance(to) ? .from : .to
    }

    @objc private func handleDragged(_ recognizer: UIGestureRecognizer) {
        let point = recognizer.location(in: self)
        if recognizer.state == .began, let range, let handle = handle(at: point) {
            let caret = caret(at: handle == .from ? range.location : NSMaxRange(range))
            drag = .handle(
                fixed: handle == .from ? NSMaxRange(range) : range.location,
                grab: CGVector(dx: caret.midX - point.x, dy: caret.midY - point.y)
            )
        }
        follow(recognizer)
    }

    @objc private func held(_ recognizer: UIGestureRecognizer) {
        if recognizer.state == .began {
            let point = recognizer.location(in: self)
            clear()
            document = LabSelectionDocument(around: columns.row(at: point.y), in: transcript.blocks)
            guard let word = offset(near: point).flatMap(word) else {
                document = nil
                return
            }
            // Text that keeps arriving must not move what is being held.
            transcript.isPinned = false
            drag = .words(word)
            UISelectionFeedbackGenerator().selectionChanged()
            select(word)
        }
        follow(recognizer)
    }

    private func follow(_ recognizer: UIGestureRecognizer) {
        guard drag != nil else { return }
        fingerInWindow = recognizer.location(in: nil)
        switch recognizer.state {
        case .began:
            menu.dismissMenu()
            loupe = UITextLoupeSession.begin(at: recognizer.location(in: self), fromSelectionWidgetView: nil, in: self)
        case .changed:
            extend()
            scrollIfNearEdge()
        case .ended, .cancelled, .failed:
            endDrag()
            showMenu()
        default: break
        }
    }

    private func extend() {
        let point = convert(fingerInWindow, from: nil)
        var moved: Int?
        switch drag {
        case .words(let base):
            guard let word = offset(near: point).flatMap(word) else { return }
            select(base.union(word))
            moved = word.location < base.location ? word.location : NSMaxRange(word)
        case .handle(let fixed, let grab):
            guard let offset = offset(near: CGPoint(x: point.x + grab.dx, y: point.y + grab.dy)), offset != fixed
            else { return }
            select(NSRange(location: min(offset, fixed), length: abs(offset - fixed)))
            moved = offset
        case nil: return
        }
        if let moved { loupe?.move(to: point, withCaretRect: caret(at: moved), trackingCaret: true) }
    }

    private func endDrag() {
        drag = nil
        loupe?.invalidate()
        loupe = nil
        scrolling?.invalidate()
        scrolling = nil
    }

    /// Dragging to the top or bottom edge scrolls the list under the finger.
    private func scrollIfNearEdge() {
        guard scrolling == nil, scrollSpeed != 0 else { return }
        let link = CADisplayLink(target: self, selector: #selector(scrollStep))
        link.add(to: .main, forMode: .common)
        scrolling = link
    }

    private var scrollSpeed: CGFloat {
        guard let list, drag != nil else { return 0 }
        let visible = list.convert(list.bounds, to: nil).inset(by: list.adjustedContentInset)
        let above = visible.minY + 60 - fingerInWindow.y
        let below = fingerInWindow.y - (visible.maxY - 60)
        return above > 0 ? -min(above, 100) * 10 : below > 0 ? min(below, 100) * 10 : 0
    }

    @objc private func scrollStep(_ link: CADisplayLink) {
        guard let list, scrollSpeed != 0 else {
            scrolling?.invalidate()
            scrolling = nil
            return
        }
        let y = list.contentOffset.y + scrollSpeed * (link.targetTimestamp - link.timestamp)
        list.contentOffset.y = min(max(y, -list.adjustedContentInset.top), list.endOffset)
        extend()
    }

    @objc private func tapped(_ recognizer: UIGestureRecognizer) {
        let point = recognizer.location(in: self)
        if shown.contains(where: { $0.contains(point) }) {
            showMenu()
        } else if document != nil {
            clear()
        } else if let link = link(at: point) {
            UIApplication.shared.open(link)
        }
    }

    private func link(at point: CGPoint) -> URL? {
        let row = columns.row(at: point.y)
        guard transcript.blocks.indices.contains(row) else { return nil }
        let place = CGPoint(x: point.x, y: point.y - columns.frame(ofRow: row).minY)
        return LabNativeLayout(transcript.blocks[row].content, transcript.metrics)?.link(at: place)
    }

    // MARK: Menu

    func dismissMenu() {
        if document != nil { menu.dismissMenu() }
    }

    func showMenu() {
        guard drag == nil, let target = visibleSelection else { return }
        menu.presentEditMenu(with: UIEditMenuConfiguration(
            identifier: nil, sourcePoint: CGPoint(x: target.midX, y: target.minY)
        ))
    }

    private var visibleSelection: CGRect? {
        guard let list, let first = shown.first else { return nil }
        let visible = list.bounds.inset(by: list.adjustedContentInset)
        let part = shown.reduce(first) { $0.union($1) }.intersection(visible)
        return part.isEmpty ? nil : part
    }

    private func copySelection() {
        let text = range.flatMap { document?.copied($0) }
        UIPasteboard.general.string = text
        if isTested { list?.accessibilityLabel = text }
    }

    /// The whole reply around a row, for VoiceOver, which cannot drag handles.
    func copyReply(around row: Int) {
        guard let document = LabSelectionDocument(around: row, in: transcript.blocks) else { return }
        UIPasteboard.general.string = document.copied(NSRange(location: 0, length: document.length))
    }
}

extension LabSelectionView: UIGestureRecognizerDelegate {
    override func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
        guard recognizer is UITapGestureRecognizer else { return true }
        return document != nil || link(at: recognizer.location(in: self)) != nil
    }
}

extension LabSelectionView: UITextSelectionDisplayInteractionDelegate {
    func selectionContainerViewBelowText(for interaction: UITextSelectionDisplayInteraction) -> UIView? { underlay }
}

extension LabSelectionView: UIEditMenuInteractionDelegate {
    func editMenuInteraction(
        _ interaction: UIEditMenuInteraction, menuFor configuration: UIEditMenuConfiguration,
        suggestedActions: [UIMenuElement]
    ) -> UIMenu? {
        UIMenu(children: [
            UIAction(title: "Copy") { [weak self] _ in self?.copySelection() },
            UIAction(title: "Select All") { [weak self] _ in
                guard let self, let document else { return }
                select(NSRange(location: 0, length: document.length))
                DispatchQueue.main.async { self.showMenu() }
            },
        ])
    }

    func editMenuInteraction(
        _ interaction: UIEditMenuInteraction, targetRectFor configuration: UIEditMenuConfiguration
    ) -> CGRect { visibleSelection ?? .null }
}

/// Read only: enough for the system to draw the selection.
extension LabSelectionView: UITextInput {
    override var canBecomeFirstResponder: Bool { false }

    private func offset(_ position: UITextPosition) -> Int { (position as? LabTextPosition)?.offset ?? 0 }
    private var length: Int { document?.length ?? 0 }
    private func position(_ offset: Int) -> LabTextPosition { LabTextPosition(min(max(offset, 0), length)) }

    var selectedTextRange: UITextRange? {
        get { range.map(LabTextRange.init) }
        set { if let new = newValue as? LabTextRange { select(new.range) } }
    }

    func selectionRects(for range: UITextRange) -> [UITextSelectionRect] {
        guard let range = (range as? LabTextRange)?.range else { return [] }
        let rects = range == self.range ? shown : rects(for: range)
        return rects.enumerated().map { index, rect in
            LabSelectionRect(rect, isFirst: index == 0, isLast: index == rects.count - 1)
        }
    }

    func caretRect(for position: UITextPosition) -> CGRect { caret(at: offset(position)) }
    func firstRect(for range: UITextRange) -> CGRect { selectionRects(for: range).first?.rect ?? .null }
    func text(in range: UITextRange) -> String? { (range as? LabTextRange).flatMap { document?.text(in: $0.range) } }

    func closestPosition(to point: CGPoint) -> UITextPosition? { offset(near: point).map(LabTextPosition.init) }
    func closestPosition(to point: CGPoint, within range: UITextRange) -> UITextPosition? {
        offset(near: point).map { LabTextPosition(min(max($0, offset(range.start)), offset(range.end))) }
    }
    func characterRange(at point: CGPoint) -> UITextRange? {
        offset(near: point).map { LabTextRange(NSRange(location: $0, length: min(1, length - $0))) }
    }

    var beginningOfDocument: UITextPosition { LabTextPosition(0) }
    var endOfDocument: UITextPosition { LabTextPosition(length) }
    func textRange(from: UITextPosition, to: UITextPosition) -> UITextRange? {
        let ends = [offset(from), offset(to)].sorted()
        return LabTextRange(NSRange(location: ends[0], length: ends[1] - ends[0]))
    }
    func position(from position: UITextPosition, offset: Int) -> UITextPosition? {
        let moved = self.offset(position) + offset
        return (0...length).contains(moved) ? LabTextPosition(moved) : nil
    }
    func position(from position: UITextPosition, in direction: UITextLayoutDirection, offset: Int) -> UITextPosition? {
        self.position(from: position, offset: direction == .left || direction == .up ? -offset : offset)
    }
    func compare(_ position: UITextPosition, to other: UITextPosition) -> ComparisonResult {
        let (a, b) = (offset(position), offset(other))
        return a < b ? .orderedAscending : a > b ? .orderedDescending : .orderedSame
    }
    func offset(from: UITextPosition, to: UITextPosition) -> Int { offset(to) - offset(from) }
    func position(within range: UITextRange, farthestIn direction: UITextLayoutDirection) -> UITextPosition? {
        direction == .left || direction == .up ? range.start : range.end
    }
    func characterRange(byExtending position: UITextPosition, in direction: UITextLayoutDirection) -> UITextRange? {
        let at = offset(position)
        let other = direction == .left || direction == .up ? at - 1 : at + 1
        return textRange(from: position, to: self.position(other))
    }

    func baseWritingDirection(for position: UITextPosition, in direction: UITextStorageDirection) -> NSWritingDirection {
        .leftToRight
    }
    func setBaseWritingDirection(_ writingDirection: NSWritingDirection, for range: UITextRange) {}

    var tokenizer: UITextInputTokenizer { UITextInputStringTokenizer(textInput: self) }
    var inputDelegate: UITextInputDelegate? {
        get { nil }
        set {}
    }
    var markedTextRange: UITextRange? { nil }
    var markedTextStyle: [NSAttributedString.Key: Any]? {
        get { nil }
        set {}
    }
    func setMarkedText(_ markedText: String?, selectedRange: NSRange) {}
    func unmarkText() {}
    var hasText: Bool { length > 0 }
    func insertText(_ text: String) {}
    func deleteBackward() {}
    func replace(_ range: UITextRange, withText text: String) {}
}
#endif
