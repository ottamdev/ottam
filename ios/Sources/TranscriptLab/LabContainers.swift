#if DEBUG
import OttamMarkdownParser
import SwiftUI

enum LabContainer: String, CaseIterable {
    /// `ScrollView` with a `LazyVStack`.
    case stack
    /// `List`.
    case list
    /// `UICollectionView` hosting the same rows.
    case collection
}

struct LabTranscriptView: View {
    let container: LabContainer
    let transcript: LabTranscript

    var body: some View {
        switch container {
        case .stack: LabStack(transcript: transcript).scrollEdgeEffectStyle(.soft, for: .top)
        case .list: LabList(transcript: transcript).scrollEdgeEffectStyle(.soft, for: .top)
        case .collection: LabCollection(transcript: transcript).ignoresSafeArea()
        }
    }
}

// MARK: - SwiftUI

private struct LabStack: View {
    let transcript: LabTranscript
    @State private var position = ScrollPosition(idType: LabBlockID.self)

    var body: some View {
        ScrollView {
            LazyVStack(spacing: 0) {
                ForEach(transcript.blocks) { LabRow(block: $0) }
            }
            .scrollTargetLayout()
        }
        .scrollPosition($position)
        .modifier(FollowsEnd(transcript: transcript))
        .onAppear { transcript.show = { position.scrollTo(id: $0, anchor: .top) } }
    }
}

private struct LabList: View {
    let transcript: LabTranscript

    // List ignores defaultScrollAnchor, so it has to be told to go to the end:
    // once when it opens, then whenever its content grows.
    var body: some View {
        ScrollViewReader { proxy in
            List {
                ForEach(transcript.blocks) { block in
                    LabRow(block: block)
                        .listRowInsets(EdgeInsets())
                        .listRowSeparator(.hidden)
                }
            }
            .listStyle(.plain)
            .environment(\.defaultMinListRowHeight, 1)
            .modifier(FollowsEnd(transcript: transcript))
            .onAppear {
                showEnd(proxy)
                transcript.show = { proxy.scrollTo($0, anchor: .top) }
            }
            .onScrollGeometryChange(for: CGFloat.self, of: \.contentSize.height) { _, _ in showEnd(proxy) }
        }
    }

    private func showEnd(_ proxy: ScrollViewProxy) {
        guard transcript.isPinned, let last = transcript.blocks.last?.id else { return }
        proxy.scrollTo(last, anchor: .bottom)
    }
}

/// Opens at the end and stays there as text arrives, until the reader scrolls
/// away.
private struct FollowsEnd: ViewModifier {
    let transcript: LabTranscript

    func body(content: Content) -> some View {
        content
            .defaultScrollAnchor(.bottom, for: .initialOffset)
            .defaultScrollAnchor(transcript.isPinned ? .bottom : nil, for: .sizeChanges)
            .onScrollPhaseChange { _, phase, context in
                switch phase {
                case .interacting:
                    transcript.isPinned = false
                case .idle:
                    let geometry = context.geometry
                    let end = geometry.contentSize.height + geometry.contentInsets.bottom
                    if geometry.visibleRect.maxY >= end - 40 { transcript.isPinned = true }
                default:
                    break
                }
            }
    }
}

// MARK: - UIKit

private struct LabCollection: UIViewRepresentable {
    let transcript: LabTranscript

    func makeCoordinator() -> LabCollectionCoordinator {
        LabCollectionCoordinator(transcript: transcript)
    }

    func makeUIView(context: Context) -> UICollectionView {
        context.coordinator.environment = context.environment
        return context.coordinator.makeView()
    }

    func updateUIView(_ view: UICollectionView, context: Context) {
        context.coordinator.environment = context.environment
    }
}

private final class LabCollectionCoordinator: NSObject, UICollectionViewDataSource, UICollectionViewDelegate {
    private let transcript: LabTranscript
    var environment = EnvironmentValues()
    /// What the collection view has been told about; the transcript is already
    /// ahead of it when a change arrives.
    private var count: Int
    private let layout = LabColumnLayout()
    private weak var view: EndFollowingCollectionView?
    /// Native rows the reply just added, laid out to get their height and not
    /// on screen yet. Their text fades in when they are.
    private var arriving: [LabBlockID: LabNativeLayout] = [:]

    /// Each kind of row has cells of its own. A cell that showed code is filled
    /// with other code; one that showed something else builds its views again,
    /// which on an iPhone 17 misses a frame for nearly every card that arrives.
    private lazy var registrations = Dictionary(
        uniqueKeysWithValues: LabContent.Kind.allCases.map { ($0, rowRegistration()) }
    )

    private func rowRegistration() -> UICollectionView.CellRegistration<LabRowCell, LabBlock> {
        .init { [unowned self] cell, _, block in fill(cell, with: block) }
    }

    private func fill(_ cell: LabRowCell, with block: LabBlock) {
        let environment = environment
        let arming = transcript.arming
        cell.contentConfiguration = UIHostingConfiguration {
            LabRow(block: block)
                .environment(\.labArming, arming)
                .environment(\.labTextKind, environment.labTextKind)
                .environment(\.labTagsRows, environment.labTagsRows)
        }
        .margins(.all, 0)
        .minSize(width: 0, height: 0)
    }

    private lazy var nativeRegistration = UICollectionView.CellRegistration<LabNativeCell, LabBlock> {
        [unowned self] cell, _, block in
        if environment.labTagsRows { cell.tagRow() }
        cell.onCopyReply = { [weak self] in
            guard let self, let row = transcript.blocks.firstIndex(where: { $0 === block }) else { return }
            view?.selection?.copyReply(around: row)
        }
        fill(cell, with: block)
    }

    private lazy var runRegistration = UICollectionView.CellRegistration<LabRunCell, LabBlock> {
        [unowned self] cell, _, block in
        guard case .run(let nodes) = block.content else { return }
        if environment.labTagsRows { cell.tagRow() }
        cell.show(block, nodes, fades: transcript.isAnimated && block.hasJustArrived, width: view?.bounds.width ?? 0)
    }

    init(transcript: LabTranscript) {
        self.transcript = transcript
        count = transcript.blocks.count
        super.init()
        layout.insert(transcript.blocks.map(\.height), at: 0)
        _ = registrations
        _ = nativeRegistration
        _ = runRegistration
        transcript.onChange = { [weak self] in self?.apply($0) }
        transcript.show = { [weak self] id in
            guard let self, let row = transcript.blocks.firstIndex(where: { $0.id == id }) else { return }
            view?.scrollToItem(at: IndexPath(item: row, section: 0), at: .top, animated: false)
        }
        transcript.selectLastReply = { [weak self] in self?.view?.selection?.selectLastReply() }
        transcript.selectedCharacters = { [weak self] in self?.view?.selection?.selectedCharacters ?? 0 }
    }

    func makeView() -> UICollectionView {
        let view = EndFollowingCollectionView(frame: .zero, collectionViewLayout: layout)
        view.transcript = transcript
        view.backgroundColor = .systemBackground
        // Automatic is a hard cutoff with a line since iOS 27.
        view.topEdgeEffect.style = .soft
        view.allowsSelection = false
        view.dataSource = self
        view.delegate = self
        view.onResize = { [weak self] in self?.measureAgain() }
        if transcript.metrics != nil {
            view.selection = LabSelectionView(
                list: view, columns: layout, transcript: transcript, isTested: environment.labTagsRows
            )
        }
        self.view = view
        return view
    }

    private func apply(_ change: LabChange) {
        guard let view else { return }
        UIView.performWithoutAnimation {
            switch change {
            case .update(let row, let old): update(row, from: old, in: view)
            case .append(let added): insert(added, at: count, into: view)
            case .prepend(let added): view.keepingPlace(shiftedBy: added) { insert(added, at: 0, into: view) }
            case .removeLast(let removed):
                view.performBatchUpdates {
                    count -= removed
                    layout.removeLast(removed)
                    view.deleteItems(at: (count..<count + removed).map { IndexPath(item: $0, section: 0) })
                }
            case .running: showTrailer(transcript.isAnimated && transcript.isRunning, in: view)
            }
        }
        view.selection?.update()
    }

    private func insert(_ added: Int, at first: Int, into view: UICollectionView) {
        // Whatever did not reach the screen by now is not news any more.
        arriving = [:]
        let heights = transcript.blocks[first..<first + added].map { block in
            if block.height == nil, let row = native(block) {
                block.height = row.height
                if transcript.isAnimated, transcript.isPinned { arriving[block.id] = row }
            }
            return block.height
        }
        view.performBatchUpdates {
            count += added
            layout.insert(heights, at: first)
            view.insertItems(at: (first..<first + added).map { IndexPath(item: $0, section: 0) })
        }
    }

    // MARK: Native rows

    private func native(_ block: LabBlock) -> LabNativeLayout? {
        transcript.metrics.flatMap { LabNativeLayout(block.content, $0) }
    }

    private func fill(_ cell: LabNativeCell, with block: LabBlock) {
        let arrived = arriving.removeValue(forKey: block.id)
        guard let row = arrived ?? native(block) else { return }
        cell.show(block, row, fades: arrived != nil)
    }

    /// Text that grew goes straight to its cell and to the layout: nothing is
    /// inserted, reloaded or asked to measure itself.
    private func update(_ row: Int, from old: LabContent, in view: UICollectionView) {
        if case .run(let nodes) = transcript.blocks[row].content {
            return update(row, to: nodes, from: old, in: view)
        }
        if case .run = old { return view.reloadItems(at: [IndexPath(item: row, section: 0)]) }
        guard transcript.metrics != nil else { return }
        let block = transcript.blocks[row]
        let path = IndexPath(item: row, section: 0)
        let new = native(block)
        block.height = new?.height
        arriving[block.id] = nil
        guard old.isPlainText == (new != nil) else {
            if let new { layout.setHeight(new.height, at: row) }
            return view.reloadItems(at: [path])
        }
        guard let new else { return }
        (view.cellForItem(at: path) as? LabNativeCell)?.show(block, new, fades: transcript.isAnimated)
        if layout.setHeight(new.height, at: row) { layout.invalidateLayout() }
    }

    /// A run out of sight catches up when it comes back.
    private func update(_ row: Int, to nodes: [MarkdownBlockNode], from old: LabContent, in view: UICollectionView) {
        let path = IndexPath(item: row, section: 0)
        guard case .run = old else { return view.reloadItems(at: [path]) }
        guard let cell = view.cellForItem(at: path) as? LabRunCell else { return }
        let block = transcript.blocks[row]
        let height = cell.show(block, nodes, fades: transcript.isAnimated, width: view.bounds.width)
        if layout.setHeight(height, at: row) { layout.invalidateLayout() }
        if checksHeights {
            let fresh = LabRunTextView()
            fresh.show(nodes, fades: false)
            let right = fresh.height(at: view.bounds.width)
            transcript.wrongestHeight = max(transcript.wrongestHeight, abs(height - right))
        }
    }

    /// Lays every update out a second time from nothing, so not for timing.
    private let checksHeights = UserDefaults.standard.bool(forKey: "lab-check-heights")

    /// The width or the text size changed, so every known height is wrong.
    private func measureAgain() {
        if let view { measureTrailer(in: view) }
        if let view, environment.labTextKind == .run { return view.keepingPlace { view.reloadData() } }
        guard let old = transcript.metrics, let view, view.bounds.width > 0 else { return }
        let metrics = LabNativeMetrics(width: view.bounds.width, traits: view.traitCollection)
        guard metrics != old else { return }
        // Rows that change from here on are laid out for the new metrics.
        transcript.metrics = metrics
        let blocks = transcript.blocks
        let versions = blocks.map(\.version)
        Task {
            let heights = await metrics.heights(of: blocks.map(\.content))
            guard transcript.metrics == metrics else { return }
            for (row, block) in blocks.enumerated() where block.version == versions[row] {
                block.height = heights[row]
            }
            view.keepingPlace {
                layout.setHeights(transcript.blocks.map(\.height))
                view.reloadData()
            }
        }
    }

    // MARK: The running turn's trailer

    private func showTrailer(_ isShown: Bool, in view: EndFollowingCollectionView) {
        view.trailer?.removeFromSuperview()
        view.trailer = isShown ? LabTrailerView() : nil
        if let trailer = view.trailer { view.addSubview(trailer) }
        measureTrailer(in: view)
    }

    private func measureTrailer(in view: EndFollowingCollectionView) {
        let height = view.trailer?.height ?? 0
        guard layout.footer != height else { return }
        layout.footer = height
        transcript.trailerHeight = height
        layout.invalidateLayout()
    }

    // MARK: Data source and scrolling

    func collectionView(_ view: UICollectionView, numberOfItemsInSection section: Int) -> Int { count }

    func collectionView(_ view: UICollectionView, cellForItemAt path: IndexPath) -> UICollectionViewCell {
        let block = transcript.blocks[path.item]
        if case .run = block.content {
            return view.dequeueConfiguredReusableCell(using: runRegistration, for: path, item: block)
        }
        return transcript.metrics != nil && block.content.isPlainText
            ? view.dequeueConfiguredReusableCell(using: nativeRegistration, for: path, item: block)
            : view.dequeueConfiguredReusableCell(using: registrations[block.content.kind]!, for: path, item: block)
    }

    /// A cell made ahead of time misses changes until it is on screen.
    func collectionView(
        _ view: UICollectionView, willDisplay cell: UICollectionViewCell, forItemAt path: IndexPath
    ) {
        guard path.item < count else { return }
        let block = transcript.blocks[path.item]
        if let cell = cell as? LabNativeCell, !cell.shows(block) { fill(cell, with: block) }
        if let cell = cell as? LabRunCell, !cell.shows(block), case .run(let nodes) = block.content {
            let height = cell.show(block, nodes, fades: false, width: view.bounds.width)
            if layout.setHeight(height, at: path.item) { layout.invalidateLayout() }
        }
    }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        transcript.isPinned = false
        view?.selection?.dismissMenu()
    }

    func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate: Bool) {
        if !willDecelerate { followIfAtEnd(scrollView) }
    }

    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
        followIfAtEnd(scrollView)
    }

    private func followIfAtEnd(_ scrollView: UIScrollView) {
        // Text being selected must not start moving.
        if view?.selection?.isActive == true { return view?.selection?.showMenu() ?? () }
        if scrollView.contentOffset.y >= scrollView.endOffset - 40 { transcript.isPinned = true }
    }
}

/// Measures its height at the full width it is given.
private final class LabRowCell: UICollectionViewCell {
    override func preferredLayoutAttributesFitting(
        _ attributes: UICollectionViewLayoutAttributes
    ) -> UICollectionViewLayoutAttributes {
        let fitted = attributes.copy() as! UICollectionViewLayoutAttributes
        fitted.size.height = contentView.systemLayoutSizeFitting(
            CGSize(width: attributes.size.width, height: UIView.layoutFittingCompressedSize.height),
            withHorizontalFittingPriority: .required,
            verticalFittingPriority: .fittingSizeLevel
        ).height
        return fitted
    }
}

/// One full-width column of rows, each as tall as it was measured beforehand or
/// as it measures itself on screen.
///
/// UICollectionViewCompositionalLayout solves every row again when one is
/// inserted, so streaming slows down as the conversation grows. Here a change
/// only moves the rows below it.
final class LabColumnLayout: UICollectionViewLayout {
    /// For a row nobody measured, until it has been on screen.
    private static let estimate: CGFloat = 60
    private var heights: [CGFloat] = []
    /// Where each row starts, then where the last one ends.
    private var tops: [CGFloat] = [0]
    /// Room below the last row.
    var footer: CGFloat = 0
    var rowsEnd: CGFloat { tops[heights.count] }

    func frame(ofRow row: Int) -> CGRect {
        CGRect(x: 0, y: tops[row], width: collectionView?.bounds.width ?? 0, height: heights[row])
    }

    /// The row at a height, or the nearest one.
    func row(at y: CGFloat) -> Int {
        var low = 0
        var high = max(0, heights.count - 1)
        while low < high {
            let middle = (low + high) / 2
            if tops[middle + 1] <= y { low = middle + 1 } else { high = middle }
        }
        return low
    }

    func insert(_ added: [CGFloat?], at row: Int) {
        heights.insert(contentsOf: added.map { $0 ?? Self.estimate }, at: row)
        stack(from: row)
    }

    func removeLast(_ removed: Int) {
        heights.removeLast(removed)
        stack(from: heights.count)
    }

    /// Rows nobody measured keep the height they had.
    func setHeights(_ all: [CGFloat?]) {
        heights = zip(all, heights).map { $0 ?? $1 }
        stack(from: 0)
    }

    /// Says whether that moved anything.
    @discardableResult
    func setHeight(_ height: CGFloat, at row: Int) -> Bool {
        guard heights[row] != height else { return false }
        heights[row] = height
        stack(from: row)
        return true
    }

    private func stack(from row: Int) {
        tops.removeSubrange((row + 1)...)
        for height in heights[row...] { tops.append(tops[tops.count - 1] + height) }
    }

    override var collectionViewContentSize: CGSize {
        CGSize(width: collectionView?.bounds.width ?? 0, height: rowsEnd + footer)
    }

    override func layoutAttributesForItem(at path: IndexPath) -> UICollectionViewLayoutAttributes? {
        guard heights.indices.contains(path.item) else { return nil }
        let attributes = UICollectionViewLayoutAttributes(forCellWith: path)
        attributes.frame = frame(ofRow: path.item)
        return attributes
    }

    override func layoutAttributesForElements(in rect: CGRect) -> [UICollectionViewLayoutAttributes]? {
        (row(at: rect.minY)..<heights.count).prefix { tops[$0] < rect.maxY }.compactMap {
            layoutAttributesForItem(at: IndexPath(item: $0, section: 0))
        }
    }

    override func shouldInvalidateLayout(forBoundsChange bounds: CGRect) -> Bool {
        bounds.width != collectionView?.bounds.width
    }

    override func shouldInvalidateLayout(
        forPreferredLayoutAttributes preferred: UICollectionViewLayoutAttributes,
        withOriginalAttributes original: UICollectionViewLayoutAttributes
    ) -> Bool {
        let row = preferred.indexPath.item
        return heights.indices.contains(row) && abs(preferred.size.height - heights[row]) > 0.1
    }

    override func invalidationContext(
        forPreferredLayoutAttributes preferred: UICollectionViewLayoutAttributes,
        withOriginalAttributes original: UICollectionViewLayoutAttributes
    ) -> UICollectionViewLayoutInvalidationContext {
        let context = super.invalidationContext(forPreferredLayoutAttributes: preferred, withOriginalAttributes: original)
        heights[preferred.indexPath.item] = preferred.size.height
        stack(from: preferred.indexPath.item)
        return context
    }
}

private final class EndFollowingCollectionView: UICollectionView {
    weak var transcript: LabTranscript?
    /// Sits below the last row.
    var trailer: LabTrailerView?
    var selection: LabSelectionView?
    /// The width or the text size changed.
    var onResize: (() -> Void)?
    private var laidOutWidth: CGFloat = 0
    private var isKeepingPlace = false

    override init(frame: CGRect, collectionViewLayout layout: UICollectionViewLayout) {
        super.init(frame: frame, collectionViewLayout: layout)
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (self: Self, _) in self.onResize?() }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// The collection view animates a cell that resizes itself, and the rows below
    /// it. The new text is already drawn by then, so a streaming row would slide
    /// into place at every new line, on top of the row above it.
    override func layoutSubviews() {
        UIView.performWithoutAnimation { layOut() }
    }

    private func layOut() {
        if bounds.width != laidOutWidth {
            laidOutWidth = bounds.width
            onResize?()
        }
        if transcript?.isPinned == true {
            // The layout often knows the new end already, so the rows are laid
            // out once, where they stay.
            showEnd()
            super.layoutSubviews()
            showEnd()
        } else if isKeepingPlace {
            super.layoutSubviews()
        } else {
            // Rows are measured, and grow, during layout.
            holdPlace { super.layoutSubviews() }
        }
        if let trailer, let layout = collectionViewLayout as? LabColumnLayout {
            let place = CGRect(x: 0, y: layout.rowsEnd, width: bounds.width, height: layout.footer)
            if trailer.frame != place { trailer.frame = place }
        }
        selection?.refresh()
    }

    /// The handles come before the rows under them.
    override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
        if let selection, selection.point(inside: convert(point, to: selection), with: event) { return selection }
        return super.hitTest(point, with: event)
    }

    private func showEnd() {
        let end = endOffset(contentHeight: collectionViewLayout.collectionViewContentSize.height)
        if abs(contentOffset.y - end) > 0.5 { contentOffset.y = end }
    }

    /// Changes rows and, in the same frame, moves the offset by as much as the
    /// row being read moved. `added` rows went in above it.
    func keepingPlace(shiftedBy added: Int = 0, _ change: () -> Void) {
        isKeepingPlace = true
        holdPlace(shiftedBy: added) {
            change()
            layoutIfNeeded()
        }
        isKeepingPlace = false
    }

    /// Leaves the first whole row on screen where it is.
    private func holdPlace(shiftedBy added: Int = 0, _ change: () -> Void) {
        let top = contentOffset.y + adjustedContentInset.top
        let cells = visibleCells.sorted { $0.frame.minY < $1.frame.minY }
        guard transcript?.isPinned == false, let cell = cells.first(where: { $0.frame.minY >= top }) ?? cells.last,
              let path = indexPath(for: cell)
        else { return change() }
        let place = cell.frame.minY - contentOffset.y
        change()
        let row = IndexPath(item: path.item + added, section: path.section)
        guard let now = layoutAttributesForItem(at: row)?.frame.minY else { return }
        if abs(now - contentOffset.y - place) > 0.1 { contentOffset.y = now - place }
    }
}

extension UIScrollView {
    /// The offset that shows the end of the content.
    var endOffset: CGFloat { endOffset(contentHeight: contentSize.height) }

    func endOffset(contentHeight: CGFloat) -> CGFloat {
        max(-adjustedContentInset.top, contentHeight + adjustedContentInset.bottom - bounds.height)
    }
}
#endif
