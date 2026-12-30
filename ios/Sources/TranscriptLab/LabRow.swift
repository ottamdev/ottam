#if DEBUG
import OttamMarkdownParser
import SwiftUI

/// Which view draws selectable text.
enum LabTextKind: String, CaseIterable {
    /// `Text` with text selection on.
    case swiftUI = "swiftui"
    /// A `UITextView` that does not scroll.
    case uiKit = "uikit"
    /// A `UITextView` for each run of text blocks. Collection view only.
    case run
    /// A Core Text row with no SwiftUI in it, for plain text in the collection
    /// view. Code, tables, prompts and cards stay SwiftUI.
    case native
    /// `Text` that says where SwiftUI drew it, which is what the fade and a
    /// selection across the whole reply need. Collection view only.
    case drawn
}

extension EnvironmentValues {
    @Entry var labTextKind = LabTextKind.swiftUI
    /// Lets a position run find a row on screen. Off while measuring speed.
    @Entry var labTagsRows = false
}

/// How many row bodies ran: it must follow the rows that changed, not the
/// length of the conversation.
enum LabCounters {
    static var rowBodies = 0
}

/// One transcript row, the same in every container.
struct LabRow: View {
    let block: LabBlock
    @Environment(\.labTagsRows) private var tagsRows

    var body: some View {
        let _ = LabCounters.rowBodies += 1
        // A lazy stack finds and counts rows without building them only when each
        // is always one view, which a bare switch does not promise.
        VStack(spacing: 0) { content }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal)
            .padding(.vertical, 6)
            .background {
                if tagsRows { LabRowTag(id: block.id) }
            }
    }

    @ViewBuilder
    private var content: some View {
        switch block.content {
        case .prompt(let text):
            LabText(AttributedString(text))
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(.fill.secondary, in: .rect(cornerRadius: 18))
                .frame(maxWidth: .infinity, alignment: .trailing)
                .padding(.leading, 40)
                .padding(.top, 12)
        case .tool(let tool):
            LabToolCard(tool: tool)
        case .markdown(let node):
            LabMarkdownBlock(node: node, block: block)
        case .run:
            EmptyView()
        }
    }
}

private struct LabToolCard: View {
    let tool: LabTool

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label(tool.title, systemImage: "terminal")
                    .font(.subheadline.monospaced())
                Spacer(minLength: 0)
                if tool.isRunning { ProgressView().controlSize(.small) }
            }
            if let output = tool.output {
                Text(output)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
            }
        }
        .padding(12)
        .background(.fill.quaternary, in: .rect(cornerRadius: 12))
    }
}

/// Code or a table: scrolls sideways, and is copied whole with its button.
private struct LabCopyCard<Content: View>: View {
    let title: String
    let text: () -> String
    @ViewBuilder let content: Content
    @State private var isCopied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(title)
                Spacer()
                Button(action: copy) {
                    Image(systemName: isCopied ? "checkmark" : "square.on.square")
                        .frame(width: 44, height: 36)
                        .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Copy")
            }
            .font(.footnote)
            .foregroundStyle(.secondary)
            .padding(.leading, 12)
            ScrollView(.horizontal) { content.padding([.horizontal, .bottom], 12) }
                .scrollIndicators(.hidden)
        }
        .background(.fill.quaternary, in: .rect(cornerRadius: 12))
    }

    /// Modifiers for the feedback and the symbol would cost every card that
    /// arrives, for a tap that few get.
    private func copy() {
        UIPasteboard.general.string = text()
        UINotificationFeedbackGenerator().notificationOccurred(.success)
        isCopied = true
        Task {
            try? await Task.sleep(for: .seconds(1.5))
            isCopied = false
        }
    }
}

/// Takes a plain string, so SwiftUI sees which pieces did not change and leaves
/// them alone.
private struct LabCodePiece: View {
    let code: String

    var body: some View {
        LabText(AttributedString(code), style: .footnote, isMonospaced: true, wraps: false)
    }
}

private struct LabMarkdownBlock: View {
    let node: MarkdownBlockNode
    let block: LabBlock

    var body: some View {
        content
            .padding(.leading, CGFloat(node.quoteDepth) * 14)
            .overlay(alignment: .leading) {
                if node.quoteDepth > 0 {
                    Capsule().fill(.tertiary).frame(width: 3)
                }
            }
    }

    @ViewBuilder
    private var content: some View {
        switch node.kind {
        case .paragraph:
            if node.inline.runs.contains(where: { $0.imageURL != nil }) {
                Label(String(node.inline.characters), systemImage: "photo")
                    .foregroundStyle(.secondary)
                    .padding(12)
                    .background(.fill.quaternary, in: .rect(cornerRadius: 12))
            } else {
                LabText(node.inline, of: block)
            }
        case .heading(let level):
            LabText(node.inline, of: block, style: level < 3 ? .title3 : .headline, isBold: true)
                .accessibilityAddTraits(.isHeader)
                .padding(.top, 8)
        case .codeBlock(let language, let code):
            LabCopyCard(title: language?.capitalized ?? "Code", text: { code }) {
                let pieces = Self.pieces(of: code)
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(pieces.indices, id: \.self) { LabCodePiece(code: pieces[$0]) }
                }
            }
        case .listItem(let depth, let marker, let isContinuation):
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(isContinuation ? "" : marker.text)
                    .foregroundStyle(.secondary)
                    .frame(minWidth: 16, alignment: .trailing)
                LabText(node.inline, of: block)
            }
            .padding(.leading, CGFloat(depth - 1) * 20)
        case .thematicBreak:
            Divider()
        case .table(let header, let rows, _):
            LabCopyCard(title: "Table", text: { Self.tabbed(header, rows) }) {
                Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 20, verticalSpacing: 8) {
                    if let header {
                        cells(header).bold()
                        Divider()
                    }
                    ForEach(rows.indices, id: \.self) { cells(rows[$0]) }
                }
            }
        }
    }

    /// Code in pieces of 40 lines: while it streams, only the last is laid out
    /// again.
    private static func pieces(of code: String) -> [String] {
        let lines = code.split(separator: "\n", omittingEmptySubsequences: false)
        return stride(from: 0, to: lines.count, by: 40).map {
            lines[$0..<min($0 + 40, lines.count)].joined(separator: "\n")
        }
    }

    /// Cells between tabs, which spreadsheets and notes paste as a table.
    private static func tabbed(_ header: [AttributedString]?, _ rows: [[AttributedString]]) -> String {
        ((header.map { [$0] } ?? []) + rows)
            .map { $0.map { String($0.characters) }.joined(separator: "\t") }
            .joined(separator: "\n")
    }

    private func cells(_ row: [AttributedString]) -> some View {
        GridRow {
            ForEach(row.indices, id: \.self) { Text(row[$0]).fixedSize() }
        }
        .font(.subheadline)
    }
}

/// Selectable text, drawn by the view under test.
struct LabText: View {
    let text: AttributedString
    /// The row this is all the text of, if it is.
    let block: LabBlock?
    var style: UIFont.TextStyle
    var isBold: Bool
    var isMonospaced: Bool
    var wraps: Bool
    @Environment(\.labTextKind) private var kind
    @Environment(\.labArming) private var arming

    init(
        _ text: AttributedString,
        of block: LabBlock? = nil,
        style: UIFont.TextStyle = .body,
        isBold: Bool = false,
        isMonospaced: Bool = false,
        wraps: Bool = true
    ) {
        self.text = text
        self.block = block
        self.style = style
        self.isBold = isBold
        self.isMonospaced = isMonospaced
        self.wraps = wraps
    }

    var body: some View {
        switch kind {
        case .native where !wraps:
            // Code is selected with the reply around it, by `LabSelectionView`.
            swiftUIText
        case .drawn where !wraps:
            swiftUIText
        case .drawn:
            if let block { anchored(to: block) } else { swiftUIText.textSelection(.enabled) }
        case .run where !wraps:
            swiftUIText
        case .swiftUI, .native, .run:
            swiftUIText.textSelection(.enabled)
        case .uiKit:
            LabTextView(source: self)
        }
    }

    /// Arming changes only what lies over the text, never the text itself.
    private func anchored(to block: LabBlock) -> some View {
        let isArmed = arming?.contains(block.id.turn) == true
        return swiftUIText.overlayPreferenceValue(Text.LayoutKey.self) { layouts in
            if isArmed, let drawn = layouts.first {
                GeometryReader { proxy in
                    LabTextAnchor(block: block, text: text, layout: drawn.layout, origin: proxy[drawn.origin])
                }
                .accessibilityHidden(true)
            }
        }
    }

    private var swiftUIText: some View {
        Text(text)
            .font(font)
            .fixedSize(horizontal: !wraps, vertical: true)
    }

    private var font: Font {
        let base: Font = switch style {
        case .title3: .title3
        case .headline: .headline
        case .footnote: .footnote
        default: .body
        }
        return isMonospaced ? base.monospaced() : isBold ? base.bold() : base
    }
}

private struct LabTextView: UIViewRepresentable {
    let source: LabText

    final class Coordinator {
        var shown: AttributedString?
        var size: DynamicTypeSize?
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView(usingTextLayoutManager: true)
        view.isEditable = false
        view.isScrollEnabled = false
        view.backgroundColor = .clear
        view.textContainerInset = .zero
        view.textContainer.lineFragmentPadding = 0
        view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        let size = context.environment.dynamicTypeSize
        let coordinator = context.coordinator
        guard coordinator.shown != source.text || coordinator.size != size else { return }
        // Replacing the text drops the selection; the reader's survives a commit
        // that only adds to the end.
        let selection = view.selectedRange
        view.attributedText = styled(for: view.traitCollection)
        if selection.length > 0, NSMaxRange(selection) <= view.textStorage.length {
            view.selectedRange = selection
        }
        coordinator.shown = source.text
        coordinator.size = size
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UITextView, context: Context) -> CGSize? {
        let width = source.wraps ? proposal.width ?? .greatestFiniteMagnitude : .greatestFiniteMagnitude
        guard width > 0 else { return nil }
        return uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude))
    }

    private func styled(for traits: UITraitCollection) -> NSAttributedString {
        LabFonts(traits.preferredContentSizeCategory).styled(
            source.text, style: source.style, isBold: source.isBold, isMonospaced: source.isMonospaced
        )
    }
}

/// Marks a row's place on screen with an empty view, so a run can read where the
/// row was really laid out in either container.
struct LabRowTag: UIViewRepresentable {
    let id: LabBlockID

    final class Tag: UIView {
        private(set) var id: LabBlockID?

        func mark(_ id: LabBlockID) {
            self.id = id
            tags.add(self)
        }

        /// A cell waiting to be used again is still in the list, hidden.
        fileprivate var isOnScreen: Bool {
            window != nil && !sequence(first: self as UIView) { $0.superview }.contains { $0.isHidden }
        }
    }

    /// All of them: a list can hold two cells for a row, one of them unused.
    private static let tags = NSHashTable<Tag>.weakObjects()

    static func view(for id: LabBlockID) -> UIView? {
        tags.allObjects.first { $0.id == id && $0.isOnScreen }
    }

    static var onScreen: [(id: LabBlockID, view: UIView)] {
        tags.allObjects.compactMap { tag in tag.isOnScreen ? tag.id.map { ($0, tag) } : nil }
    }

    func makeUIView(context: Context) -> Tag {
        let view = Tag()
        view.isUserInteractionEnabled = false
        return view
    }

    func updateUIView(_ view: Tag, context: Context) {
        view.mark(id)
    }
}
#endif
