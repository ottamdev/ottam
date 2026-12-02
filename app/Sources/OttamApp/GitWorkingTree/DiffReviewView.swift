import OttamAccessibility
import SwiftUI
import OttamCore

/// The diff content layer stays transparent at the pane level; each changed-file card
/// provides the opaque editor surface over the AppKit background extension.
struct DiffReviewView: View {
    @Bindable var model: DiffReviewModel
    @State private var collapsedFiles: Set<String> = []
    @State private var pinnedHeaderPaths: Set<String> = []
    @State private var finder = DiffFindController()

    private let scrollCoordinateSpace = "diff-review-scroll"

    var body: some View {
        Group {
            if let errorText = model.errorText {
                DiffMessageView(
                    icon: "exclamationmark.triangle",
                    title: "Backend error",
                    detail: errorText
                )
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier(AccessibilityID.conversationToolsReview)
                .accessibilityLabel("Review")
            } else if model.isLoading && !model.hasSnapshot {
                ProgressView("Loading diff…")
                    .controlSize(.small)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .accessibilityIdentifier(AccessibilityID.conversationToolsReview)
                    .accessibilityLabel("Review")
            } else if model.visibleFiles.isEmpty {
                DiffMessageView(
                    icon: "checkmark.circle",
                    title: "No tracked changes",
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
                    diffScroll
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.clear)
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
                                FileBodyCard(model: model, file: file, finder: finder)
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
                .padding(.horizontal, 14)
                .padding(.bottom, 14)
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

    private let shape = UnevenRoundedRectangle(
        bottomLeadingRadius: 8,
        bottomTrailingRadius: 8,
        style: .continuous
    )

    var body: some View {
        FileDiffBody(highlighter: model.highlighter, file: file, finder: finder)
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

    var body: some View {
        DiffFileTextView(
            text: highlighter.text(for: file, typography: typography),
            path: file.path,
            finder: finder
        )
    }
}

// MARK: - Sticky file header

/// The header's disclosure chevron: a hit area larger than the glyph that
/// highlights on hover, as toolbar buttons do. The system accessory bar
/// style draws a wide capsule even at rest. A button takes clicks only
/// inside its laid-out frame, so the header makes room for the full square.
private struct DisclosureButtonStyle: ButtonStyle {
    static let side: CGFloat = 22

    func makeBody(configuration: Configuration) -> some View {
        Highlight(configuration: configuration)
    }

    private struct Highlight: View {
        let configuration: Configuration
        @State private var isHovered = false

        private let shape = RoundedRectangle(cornerRadius: 5, style: .continuous)

        var body: some View {
            configuration.label
                .frame(width: DisclosureButtonStyle.side, height: DisclosureButtonStyle.side)
                .background {
                    if configuration.isPressed {
                        shape.fill(.tertiary)
                    } else if isHovered {
                        shape.fill(.quaternary)
                    }
                }
                .contentShape(shape)
                .onHover { isHovered = $0 }
        }
    }
}

struct FileSectionHeader: View {
    let file: CoreDiffFile
    let isCollapsed: Bool
    let canExpand: Bool
    let toggle: () -> Void

    var body: some View {
        let state = DiffFileDisplayState(file: file)
        HStack(spacing: 8) {
            // The chevron's square takes the room of the header's leading
            // padding and the gap before the icon, so neither moves.
            HStack(spacing: 4) {
                if canExpand {
                    Button(action: toggle) {
                        Image(systemName: isCollapsed ? "chevron.right" : "chevron.down")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(ReviewColors.secondaryText)
                    }
                    .buttonStyle(DisclosureButtonStyle())
                    .accessibilityLabel(isCollapsed ? "Expand file" : "Collapse file")
                } else {
                    Image(systemName: "minus")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(ReviewColors.tertiaryText)
                        .frame(width: DisclosureButtonStyle.side)
                        .help("No line diff to expand")
                }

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
        .help(helpText(state: state))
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

    private func helpText(state: DiffFileDisplayState) -> String {
        switch state {
        case .renamed(let oldPath):
            if let oldPath, !oldPath.isEmpty {
                return "Renamed from \(oldPath) to \(file.path)"
            }
            return "Renamed \(file.path)"
        case .deleted:
            return "Deleted \(file.path)"
        case .added:
            return "Added \(file.path)"
        case .modified:
            return file.path
        case .other(let status):
            return "\(status.capitalized) \(file.path)"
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
