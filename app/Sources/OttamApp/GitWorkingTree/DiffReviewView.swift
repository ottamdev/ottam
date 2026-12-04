import OttamAccessibility
import SwiftUI
import OttamCore

/// The diff content layer stays transparent at the pane level; each changed-file card
/// provides the opaque editor surface over the AppKit background extension.
struct DiffReviewView: View {
    @Bindable var model: DiffReviewModel
    let comments: DiffCommentStage
    let selectTarget: (ReviewTarget) -> Void
    @State private var collapsedFiles: Set<String> = []
    @State private var pinnedHeaderPaths: Set<String> = []
    @State private var finder = DiffFindController()

    private let scrollCoordinateSpace = "diff-review-scroll"

    var body: some View {
        VStack(spacing: 0) {
            DiffReviewHeader(model: model, selectTarget: selectTarget)
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(Color.clear)
    }

    private var content: some View {
        Group {
            if let errorText = model.errorText {
                DiffMessageView(
                    icon: "exclamationmark.triangle",
                    title: "Diff unavailable",
                    detail: errorText
                )
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier(AccessibilityID.conversationToolsReview)
                .accessibilityLabel("Review")
            } else if !model.hasSnapshot {
                ProgressView("Loading diff…")
                    .controlSize(.small)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .accessibilityIdentifier(AccessibilityID.conversationToolsReview)
                    .accessibilityLabel("Review")
            } else if model.visibleFiles.isEmpty {
                DiffMessageView(
                    icon: "checkmark.circle",
                    title: "No changes",
                    detail: model.repoDisplayPath
                )
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier(AccessibilityID.conversationToolsReview)
                .accessibilityLabel("Review")
            } else {
                VStack(spacing: 0) {
                    if finder.isFindBarVisible, let bar = finder.findBarView {
                        DiffFindBar(controller: finder, bar: bar)
                    }
                    // A new target starts at the top.
                    diffScroll.id(model.snapshotTarget)
                }
            }
        }
    }

    private var diffScroll: some View {
        ScrollViewReader { proxy in
            ScrollView {
                // `pinnedViews: [.sectionHeaders]` gives the Xcode behavior: the file header
                // for whatever you're currently scrolling through stays pinned at the top
                // until the next file's header pushes it off. The card look is preserved by
                // rounding only the header's top corners and only the body's bottom corners,
                // so at rest they read as one container.
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                    if !model.omittedFiles.isEmpty {
                        OmittedFilesNotice(omittedFiles: model.omittedFiles)
                            .padding(.bottom, 12)
                    }

                    ForEach(model.visibleFiles, id: \.path) { file in
                        let canExpand = model.hasRenderableDiff(file)
                        let collapsed = canExpand && collapsedFiles.contains(file.path)
                        Section {
                            if canExpand && !collapsed {
                                FileBodyCard(
                                    model: model,
                                    file: file,
                                    finder: finder,
                                    comments: comments.reviewing(model.snapshotTarget)
                                )
                                .padding(.bottom, 12)
                            }
                        } header: {
                            StickyFileHeader(
                                file: file,
                                isCollapsed: collapsed,
                                canExpand: canExpand,
                                isPinned: pinnedHeaderPaths.contains(file.path),
                                toggle: { toggleCollapse(file.path, proxy: proxy) }
                            )
                            .padding(.bottom, canExpand && !collapsed ? 0 : 12)
                            .id(file.path)
                            .background {
                                GeometryReader { proxy in
                                    Color.clear.preference(
                                        key: HeaderTopPreferenceKey.self,
                                        value: [
                                            file.path: proxy.frame(
                                                in: .named(scrollCoordinateSpace)
                                            ).minY
                                        ]
                                    )
                                }
                            }
                        }
                    }
                }
                .padding(14)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier(AccessibilityID.conversationToolsReview)
                .accessibilityLabel("Review")
            }
            .coordinateSpace(name: scrollCoordinateSpace)
            .toolbarScrollEdge()
            .onPreferenceChange(HeaderTopPreferenceKey.self) { positions in
                pinnedHeaderPaths = Set(
                    positions.compactMap { path, minY in
                        minY <= 0.5 ? path : nil
                    }
                )
            }
            .onChange(of: model.selectedFilePath) { _, newValue in
                guard let newValue else { return }
                var transaction = Transaction(animation: nil)
                transaction.disablesAnimations = true
                withTransaction(transaction) {
                    proxy.scrollTo(newValue, anchor: .top)
                }
            }
        }
    }

    /// Collapsing a file the reader is scrolled into keeps its header at the
    /// top. Left alone, the offset stays put while the content above it
    /// shrinks, landing in a later file or on a blank stretch the lazy stack
    /// has not measured. Scrolling to the header first, while the file is
    /// still open, leaves the collapse only content below the top to remove.
    private func toggleCollapse(_ path: String, proxy: ScrollViewProxy) {
        guard !collapsedFiles.contains(path) else {
            collapsedFiles.remove(path)
            return
        }
        var transaction = Transaction(animation: nil)
        transaction.disablesAnimations = true
        guard pinnedHeaderPaths.contains(path) else {
            withTransaction(transaction) { _ = collapsedFiles.insert(path) }
            return
        }
        withTransaction(transaction) {
            proxy.scrollTo(path, anchor: .top)
        }
        Task { @MainActor in
            withTransaction(transaction) {
                _ = collapsedFiles.insert(path)
                // The jump back may not report header positions again, so a
                // later expand would otherwise open with square corners at rest.
                pinnedHeaderPaths.remove(path)
            }
        }
    }
}

// MARK: - Sticky card pieces (live scroll)

/// Pinned section header styled as the top of a card: top corners rounded, hairline border.
/// When SwiftUI pins it to the top edge, square the top corners so row colors underneath
/// cannot show through the clipped rounded corner.
private struct StickyFileHeader: View {
    let file: CoreDiffFile
    let isCollapsed: Bool
    let canExpand: Bool
    let isPinned: Bool
    let toggle: () -> Void

    var body: some View {
        // A header with no body below it is never pinned over rows, so it
        // keeps its corners even when it rests at the top edge.
        if !canExpand || isCollapsed {
            styled(RoundedRectangle(cornerRadius: 8, style: .continuous))
        } else if isPinned {
            styled(Rectangle())
        } else {
            styled(
                UnevenRoundedRectangle(
                    topLeadingRadius: 8,
                    topTrailingRadius: 8,
                    style: .continuous
                )
            )
        }
    }

    private func styled<S: InsettableShape>(_ shape: S) -> some View {
        FileSectionHeader(file: file, isCollapsed: isCollapsed, canExpand: canExpand, toggle: toggle)
            .clipShape(shape)
            .overlay {
                shape.strokeBorder(ReviewColors.cardBorder, lineWidth: 1)
            }
    }
}

private struct HeaderTopPreferenceKey: PreferenceKey {
    static var defaultValue: [String: CGFloat] = [:]

    static func reduce(value: inout [String: CGFloat], nextValue: () -> [String: CGFloat]) {
        value.merge(nextValue()) { _, newValue in newValue }
    }
}

/// The diff body styled as the bottom of a card: bottom corners rounded, hairline border.
private struct FileBodyCard: View {
    let model: DiffReviewModel
    let file: CoreDiffFile
    let finder: DiffFindController
    let comments: DiffCommentStage

    private let shape = UnevenRoundedRectangle(
        bottomLeadingRadius: 8,
        bottomTrailingRadius: 8,
        style: .continuous
    )

    var body: some View {
        FileDiffBody(highlighter: model.highlighter, file: file, finder: finder, comments: comments)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(ReviewColors.editorBackground)
            .clipShape(shape)
            .overlay {
                shape.strokeBorder(ReviewColors.cardBorder, lineWidth: 1)
            }
    }
}

// MARK: - Per-file body

/// One file's diff as one text view. The highlighter, not the model: the body
/// needs one cache lookup, and holding the model would make it an observer of
/// everything the model tracks. See `DiffHighlightStore`.
struct FileDiffBody: View {
    @Environment(\.appTypography) private var typography

    let highlighter: DiffHighlightStore
    let file: CoreDiffFile
    let finder: DiffFindController
    let comments: DiffCommentStage
    /// Plugging in a mouse can switch scrollers to legacy, which take room
    /// below the text.
    @State private var scrollerStyle = NSScroller.preferredScrollerStyle

    var body: some View {
        DiffFileTextView(
            text: highlighter.text(for: file, typography: typography),
            path: file.path,
            finder: finder,
            scrollerStyle: scrollerStyle,
            comments: comments.comments(on: file.path),
            onComment: comments.add
        )
        .onReceive(NotificationCenter.default.publisher(
            for: NSScroller.preferredScrollerStyleDidChangeNotification
        )) { _ in
            scrollerStyle = NSScroller.preferredScrollerStyle
        }
        .padding(.vertical, DiffEdgeBands.height)
        .background { DiffEdgeBands(text: highlighter.text(for: file, typography: typography)) }
    }
}

/// The space above and below a file's text, in the colors of the lines it
/// touches, so a changed first or last line reaches the card's edge.
private struct DiffEdgeBands: View {
    static let height: CGFloat = 4

    let text: DiffFileText

    var body: some View {
        GeometryReader { geometry in
            // A scroller's room separates the last line from the lower space.
            let touchesLastLine = geometry.size.height < text.height + 2 * Self.height + 1
            VStack(spacing: 0) {
                band(text.lines.first)
                Spacer(minLength: 0)
                band(touchesLastLine ? text.lines.last : nil)
            }
        }
    }

    private func band(_ line: DiffFileText.Line?) -> some View {
        Color(nsColor: line.flatMap { DiffLineStyle.background(for: $0.kind) } ?? .clear)
            .overlay(alignment: .leading) {
                Color(nsColor: line.flatMap { DiffLineStyle.marker(for: $0.kind) } ?? .clear)
                    .frame(width: DiffTextMetrics.markerWidth)
            }
            .frame(height: Self.height)
    }
}

// MARK: - Sticky file header

/// A file's header. When the file has a line diff, the whole row is its
/// disclosure button, so a click anywhere on it collapses or expands it.
struct FileSectionHeader: View {
    let file: CoreDiffFile
    let isCollapsed: Bool
    let canExpand: Bool
    let toggle: () -> Void

    /// The disclosure glyph's square, which takes the room of the row's
    /// leading padding and the gap before the icon.
    private static let disclosureSide: CGFloat = 22

    var body: some View {
        if canExpand {
            Button(action: toggle) { row }
                .buttonStyle(.plain)
                .accessibilityLabel(Self.accessibilityLabel(for: file))
                .accessibilityValue(isCollapsed ? "Collapsed" : "Expanded")
                .accessibilityHint(isCollapsed ? "Expands the file" : "Collapses the file")
        } else {
            row
        }
    }

    private var row: some View {
        let state = DiffFileDisplayState(file: file)
        return HStack(spacing: 8) {
            HStack(spacing: 4) {
                Image(systemName: disclosureSymbol)
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(canExpand ? ReviewColors.secondaryText : ReviewColors.tertiaryText)
                    .frame(width: Self.disclosureSide, height: Self.disclosureSide)

                Image(systemName: icon.symbol)
                    .font(.system(size: 12))
                    .foregroundStyle(icon.color)
                    .frame(width: 16)
            }

            VStack(alignment: .leading, spacing: 1) {
                Text(file.path)
                    .appFont(.code, .bold)
                    .foregroundStyle(ReviewColors.primaryText)
                    .lineLimit(1)
                    .truncationMode(.middle)

                if let secondaryText = state.secondaryText {
                    Text(secondaryText)
                        .appFont(.codeMeta)
                        .foregroundStyle(ReviewColors.tertiaryText)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            .padding(.vertical, 3)

            Spacer(minLength: 8)

            if let label = state.label {
                DiffStatusBadge(label: label)
            }
            if !canExpand {
                DiffStatusBadge(label: "No line diff")
            }
            DiffCountBadge(additions: file.additions, deletions: file.deletions)
        }
        .padding(.leading, 8)
        .padding(.trailing, 12)
        .padding(.vertical, 4)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(ReviewColors.fileHeaderBackground)
        .contentShape(Rectangle())
    }

    /// What the row's button reads: its label replaces the children's, so it
    /// carries what the row shows, the path, status and line counts.
    static func accessibilityLabel(for file: CoreDiffFile) -> String {
        let state = DiffFileDisplayState(file: file)
        func count(_ value: Int, _ noun: String) -> String {
            "\(value) \(noun)\(value == 1 ? "" : "s")"
        }
        let parts: [String?] = [
            file.path,
            state.label,
            state.secondaryText,
            "\(count(file.additions, "addition")), \(count(file.deletions, "deletion"))",
        ]
        return parts.compactMap { $0 }.joined(separator: ", ")
    }

    private var disclosureSymbol: String {
        guard canExpand else { return "minus" }
        return isCollapsed ? "chevron.right" : "chevron.down"
    }

    private var icon: (symbol: String, color: Color) {
        switch DiffFileDisplayState(file: file) {
        case .deleted:
            return ("trash", ReviewColors.deletionAccent)
        case .renamed:
            return ("arrow.right", .orange)
        default:
            break
        }

        switch (file.path as NSString).pathExtension.lowercased() {
        case "swift": return ("swift", .orange)
        case "md", "markdown": return ("doc.richtext", .green)
        case "sh", "bash", "zsh": return ("terminal", .teal)
        case "go": return ("curlybraces", .blue)
        case "json", "plist", "yaml", "yml": return ("curlybraces.square", .purple)
        default: return ("doc", ReviewColors.secondaryText)
        }
    }
}

// MARK: - Shared pieces

private struct OmittedFilesNotice: View {
    let omittedFiles: [CoreDiffOmittedFile]

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle")
                .foregroundStyle(ReviewColors.secondaryText)
            Text(summary)
                .appFont(.callout)
                .foregroundStyle(ReviewColors.secondaryText)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(ReviewColors.separatorBackground.opacity(0.65))
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(ReviewColors.cardBorder, lineWidth: 1)
        }
        .help(omittedFiles.map { "\($0.path): \($0.reason)" }.joined(separator: "\n"))
    }

    private var summary: String {
        let count = omittedFiles.count
        return "\(count) changed file\(count == 1 ? "" : "s") omitted from the rendered diff"
    }
}

struct DiffCountBadge: View {
    let additions: Int
    let deletions: Int

    var body: some View {
        HStack(spacing: 6) {
            Text("+\(additions)")
                .foregroundStyle(ReviewColors.additionAccent)
            Text("−\(deletions)")
                .foregroundStyle(ReviewColors.deletionAccent)
        }
        .appFont(.codeDiff, .bold)
    }
}

private struct DiffStatusBadge: View {
    let label: String

    var body: some View {
        Text(label)
            .appFont(.caption, .bold)
            .foregroundStyle(ReviewColors.secondaryText)
            .lineLimit(1)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(ReviewColors.separatorBackground.opacity(0.7))
            .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
    }
}

private struct DiffMessageView: View {
    let icon: String
    let title: String
    let detail: String

    var body: some View {
        VStack(spacing: 10) {
            Image(systemName: icon)
                .font(.system(size: 28, weight: .light))
                .foregroundStyle(ReviewColors.secondaryText)
            Text(title)
                .appFont(.title, .bold)
                .foregroundStyle(ReviewColors.primaryText)
            Text(detail)
                .appFont(.callout)
                .foregroundStyle(ReviewColors.secondaryText)
                .multilineTextAlignment(.center)
                .textSelection(.enabled)
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
