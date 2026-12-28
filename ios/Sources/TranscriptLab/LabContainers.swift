#if DEBUG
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
        case .stack: LabStack(transcript: transcript)
        case .list: LabList(transcript: transcript)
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

    private lazy var registration = UICollectionView.CellRegistration<LabRowCell, LabBlock> {
        [unowned self] cell, _, block in
        let environment = environment
        cell.contentConfiguration = UIHostingConfiguration {
            LabRow(block: block)
                .environment(\.labTextKind, environment.labTextKind)
                .environment(\.labTagsRows, environment.labTagsRows)
        }
        .margins(.all, 0)
        .minSize(width: 0, height: 0)
    }

    init(transcript: LabTranscript) {
        self.transcript = transcript
        count = transcript.blocks.count
        super.init()
        layout.insert(count, at: 0)
        _ = registration
        transcript.onChange = { [weak self] in self?.apply($0) }
        transcript.show = { [weak self] id in
            guard let self, let row = transcript.blocks.firstIndex(where: { $0.id == id }) else { return }
            view?.scrollToItem(at: IndexPath(item: row, section: 0), at: .top, animated: false)
        }
    }

    func makeView() -> UICollectionView {
        let view = EndFollowingCollectionView(frame: .zero, collectionViewLayout: layout)
        view.transcript = transcript
        view.backgroundColor = .systemBackground
        view.allowsSelection = false
        view.dataSource = self
        view.delegate = self
        self.view = view
        return view
    }

    private func apply(_ change: LabChange) {
        guard let view else { return }
        UIView.performWithoutAnimation {
            switch change {
            case .append(let added): insert(added, at: count, into: view)
            case .prepend(let added): view.insertAbove(added) { insert(added, at: 0, into: view) }
            case .removeLast(let removed):
                view.performBatchUpdates {
                    count -= removed
                    layout.removeLast(removed)
                    view.deleteItems(at: (count..<count + removed).map { IndexPath(item: $0, section: 0) })
                }
            }
        }
    }

    private func insert(_ added: Int, at first: Int, into view: UICollectionView) {
        view.performBatchUpdates {
            count += added
            layout.insert(added, at: first)
            view.insertItems(at: (first..<first + added).map { IndexPath(item: $0, section: 0) })
        }
    }

    func collectionView(_ view: UICollectionView, numberOfItemsInSection section: Int) -> Int { count }

    func collectionView(_ view: UICollectionView, cellForItemAt path: IndexPath) -> UICollectionViewCell {
        view.dequeueConfiguredReusableCell(using: registration, for: path, item: transcript.blocks[path.item])
    }

    func scrollViewWillBeginDragging(_ scrollView: UIScrollView) {
        transcript.isPinned = false
    }

    func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate: Bool) {
        if !willDecelerate { followIfAtEnd(scrollView) }
    }

    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
        followIfAtEnd(scrollView)
    }

    private func followIfAtEnd(_ scrollView: UIScrollView) {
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

/// One full-width column of self-sizing rows.
///
/// UICollectionViewCompositionalLayout solves every row again when one is
/// inserted, so streaming slows down as the conversation grows. Here a change
/// only moves the rows below it.
private final class LabColumnLayout: UICollectionViewLayout {
    /// Until a row has been on screen.
    private static let estimate: CGFloat = 60
    private var heights: [CGFloat] = []
    /// Where each row starts, then where the last one ends.
    private var tops: [CGFloat] = [0]

    func insert(_ added: Int, at row: Int) {
        heights.insert(contentsOf: repeatElement(Self.estimate, count: added), at: row)
        stack(from: row)
    }

    func removeLast(_ removed: Int) {
        heights.removeLast(removed)
        stack(from: heights.count)
    }

    private func stack(from row: Int) {
        tops.removeSubrange((row + 1)...)
        for height in heights[row...] { tops.append(tops[tops.count - 1] + height) }
    }

    override var collectionViewContentSize: CGSize {
        CGSize(width: collectionView?.bounds.width ?? 0, height: tops[heights.count])
    }

    override func layoutAttributesForItem(at path: IndexPath) -> UICollectionViewLayoutAttributes? {
        guard heights.indices.contains(path.item) else { return nil }
        let attributes = UICollectionViewLayoutAttributes(forCellWith: path)
        attributes.frame = CGRect(
            x: 0, y: tops[path.item], width: collectionViewContentSize.width, height: heights[path.item]
        )
        return attributes
    }

    override func layoutAttributesForElements(in rect: CGRect) -> [UICollectionViewLayoutAttributes]? {
        var low = 0
        var high = heights.count
        while low < high {
            let middle = (low + high) / 2
            if tops[middle + 1] <= rect.minY { low = middle + 1 } else { high = middle }
        }
        return (low..<heights.count).prefix { tops[$0] < rect.maxY }.compactMap {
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
    private var isInserting = false

    override func layoutSubviews() {
        if transcript?.isPinned == true {
            super.layoutSubviews()
            if abs(contentOffset.y - endOffset) > 0.5 { contentOffset.y = endOffset }
        } else if isInserting {
            super.layoutSubviews()
        } else {
            // Rows are measured, and grow, during layout.
            keepingPlace { super.layoutSubviews() }
        }
    }

    /// Rows inserted above push the content down; moves the offset by the same
    /// amount in the same frame.
    func insertAbove(_ added: Int, _ insert: () -> Void) {
        isInserting = true
        keepingPlace(shiftedBy: added) {
            insert()
            layoutIfNeeded()
        }
        isInserting = false
    }

    /// Leaves the first whole row on screen where it is.
    private func keepingPlace(shiftedBy added: Int = 0, _ change: () -> Void) {
        let top = contentOffset.y + adjustedContentInset.top
        let cells = visibleCells.sorted { $0.frame.minY < $1.frame.minY }
        guard let cell = cells.first(where: { $0.frame.minY >= top }) ?? cells.last,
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
    var endOffset: CGFloat {
        max(-adjustedContentInset.top, contentSize.height + adjustedContentInset.bottom - bounds.height)
    }
}
#endif
