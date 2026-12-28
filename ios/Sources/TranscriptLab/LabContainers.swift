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
    /// Rows in each turn, one section per turn, as the collection view has been
    /// told: the transcript is already ahead of it when a change arrives. When a
    /// row changes height, the layout solves its whole section again.
    private var turns: [(turn: Int, count: Int)]
    private var starts: [Int] = []
    private weak var view: EndFollowingCollectionView?

    private lazy var registration = UICollectionView.CellRegistration<UICollectionViewCell, LabBlock> {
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
        turns = Self.turns(in: transcript.blocks[...])
        super.init()
        countRows()
        _ = registration
        transcript.onChange = { [weak self] in self?.apply($0) }
        transcript.show = { [weak self] id in
            guard let self, let row = transcript.blocks.firstIndex(where: { $0.id == id }),
                  let section = starts.lastIndex(where: { $0 <= row }) else { return }
            view?.scrollToItem(at: IndexPath(item: row - starts[section], section: section), at: .top, animated: false)
        }
    }

    func makeView() -> UICollectionView {
        let size = NSCollectionLayoutSize(widthDimension: .fractionalWidth(1), heightDimension: .estimated(60))
        let group = NSCollectionLayoutGroup.vertical(layoutSize: size, subitems: [.init(layoutSize: size)])
        let layout = UICollectionViewCompositionalLayout(section: .init(group: group))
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
            case .append(let added):
                view.performBatchUpdates {
                    for new in Self.turns(in: transcript.blocks.suffix(added)) {
                        if let last = turns.indices.last, turns[last].turn == new.turn {
                            let first = turns[last].count
                            turns[last].count += new.count
                            view.insertItems(at: (first..<turns[last].count).map { IndexPath(item: $0, section: last) })
                        } else {
                            view.insertSections([turns.count])
                            turns.append(new)
                        }
                    }
                    countRows()
                }
            case .removeLast(let removed):
                // Only the streaming reply, which is in the last turn, shrinks.
                let last = turns.count - 1
                let end = turns[last].count
                view.performBatchUpdates {
                    turns[last].count -= removed
                    view.deleteItems(at: (turns[last].count..<end).map { IndexPath(item: $0, section: last) })
                }
            case .prepend(let added):
                let new = Self.turns(in: transcript.blocks.prefix(added))
                view.insertAbove(sections: new.count) {
                    view.performBatchUpdates {
                        turns = new + turns
                        countRows()
                        view.insertSections(IndexSet(new.indices))
                    }
                }
            }
        }
    }

    private static func turns(in blocks: ArraySlice<LabBlock>) -> [(turn: Int, count: Int)] {
        blocks.reduce(into: []) { turns, block in
            if let last = turns.indices.last, turns[last].turn == block.id.turn {
                turns[last].count += 1
            } else {
                turns.append((block.id.turn, 1))
            }
        }
    }

    private func countRows() {
        var next = 0
        starts = turns.map { turn in
            defer { next += turn.count }
            return next
        }
    }

    func numberOfSections(in view: UICollectionView) -> Int { turns.count }

    func collectionView(_ view: UICollectionView, numberOfItemsInSection section: Int) -> Int { turns[section].count }

    func collectionView(_ view: UICollectionView, cellForItemAt path: IndexPath) -> UICollectionViewCell {
        view.dequeueConfiguredReusableCell(using: registration, for: path, item: transcript.blocks[starts[path.section] + path.item])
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
            // UIKit makes up for rows it measures for the first time, but not for
            // one above the screen that grows later.
            keepingPlace { super.layoutSubviews() }
        }
    }

    /// Rows inserted above push the content down; moves the offset by the same
    /// amount in the same frame.
    func insertAbove(sections added: Int, _ insert: () -> Void) {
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
        let row = IndexPath(item: path.item, section: path.section + added)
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
