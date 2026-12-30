#if DEBUG
import OttamMarkdownParser
import SwiftUI

/// How many row bodies ran: it must follow the rows that changed, not the
/// length of the conversation.
enum LabCounters {
    static var rowBodies = 0
}

/// A prompt, a card, or a reply's code, table or image. `LabNativeCell` draws
/// the text.
struct LabRow: View {
    let block: LabBlock
    /// Lets a position run find the row on screen. Off while measuring speed.
    let isTagged: Bool

    var body: some View {
        let _ = LabCounters.rowBodies += 1
        content
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal)
            .padding(.vertical, 6)
            .background {
                if isTagged { LabRowTag(id: block.id) }
            }
    }

    @ViewBuilder
    private var content: some View {
        switch block.content {
        case .prompt(let text):
            Text(text)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(.fill.secondary, in: .rect(cornerRadius: 18))
                .frame(maxWidth: .infinity, alignment: .trailing)
                .padding(.leading, 40)
                .padding(.top, 12)
        case .tool(let tool):
            LabToolCard(tool: tool)
        case .markdown(let node):
            LabMarkdownBlock(node: node)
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
        Text(code).font(.footnote.monospaced()).fixedSize()
    }
}

private struct LabMarkdownBlock: View {
    let node: MarkdownBlockNode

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
        case .paragraph, .heading, .listItem:
            // Only a paragraph with an image is not plain text.
            Label(String(node.inline.characters), systemImage: "photo")
                .foregroundStyle(.secondary)
                .padding(12)
                .background(.fill.quaternary, in: .rect(cornerRadius: 12))
        case .codeBlock(let language, let code):
            LabCopyCard(title: language?.capitalized ?? "Code", text: { code }) {
                let pieces = Self.pieces(of: code)
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(pieces.indices, id: \.self) { LabCodePiece(code: pieces[$0]) }
                }
            }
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

/// Marks a row's place on screen with an empty view, so a run can read where the
/// row was really laid out.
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
