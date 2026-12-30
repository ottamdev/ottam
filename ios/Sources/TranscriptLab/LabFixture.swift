#if DEBUG
import Foundation
import OttamMarkdownParser
import OttamTranscriptFixtures
import QuartzCore
import Synchronization

/// One row's identity: where it sits in the conversation, never its index in the
/// whole transcript, so rows keep it when older turns load above them.
nonisolated struct LabBlockID: Hashable, Sendable {
    enum Part: Int, Sendable { case prompt, tool, reply }

    var turn: Int
    var part: Part
    var index: Int
}

nonisolated struct LabTool: Equatable, Sendable {
    var title: String
    var output: String?
    var isRunning = false
}

nonisolated enum LabContent: Equatable, Sendable {
    case prompt(String)
    case tool(LabTool)
    case markdown(MarkdownBlockNode)
    /// Text blocks that follow each other, drawn as one row.
    case run([MarkdownBlockNode])

    /// One row for each block, or with `merging` one for each run of text.
    static func rows(of nodes: some Collection<MarkdownBlockNode>, merging: Bool) -> [LabContent] {
        var rows: [LabContent] = []
        var run: [MarkdownBlockNode] = []
        var length = 0
        func endRun() {
            if !run.isEmpty { rows.append(.run(run)) }
            run = []
            length = 0
        }
        for node in nodes {
            let row = LabContent.markdown(node)
            guard merging, row.isPlainText else {
                endRun()
                rows.append(row)
                continue
            }
            if endsRun(of: length, before: node) { endRun() }
            run.append(node)
            length += node.inline.characters.count
        }
        endRun()
        return rows
    }

    /// Every update costs as much as the run it changes is long, so a long one
    /// ends at the next heading, or without one between two paragraphs. Looks
    /// only at what came before, so a reply that grows keeps its runs.
    private static func endsRun(of length: Int, before node: MarkdownBlockNode) -> Bool {
        switch node.kind {
        case .heading: length > 1_500
        case .listItem: false
        default: length > 3_000
        }
    }

    var blockCount: Int { if case .run(let nodes) = self { nodes.count } else { 1 } }

    enum Kind: CaseIterable { case prompt, tool, code, table, text }

    /// What a row is made of, however it is drawn.
    var kind: Kind {
        switch self {
        case .prompt: .prompt
        case .tool: .tool
        case .markdown(let node):
            switch node.kind {
            case .codeBlock: .code
            case .table: .table
            default: .text
            }
        case .run: .text
        }
    }
}

nonisolated struct LabRowData: Sendable {
    var id: LabBlockID
    var content: LabContent
}

/// The conversation a run replays: the repository's frozen transcript corpora,
/// with a prompt and two tool cards added before each reply.
nonisolated struct LabFixture: Sendable {
    enum History: String, CaseIterable, Sendable {
        /// 40 turns, 250 KB.
        case short
        /// 500 turns, 4 MB.
        case long
    }

    enum Reply: String, CaseIterable, Sendable {
        /// Every kind of block the corpus has.
        case mixed
        /// Only what is drawn as plain text: no code, tables or images.
        case text
        /// A code block of 400 lines.
        case code

        var markdown: String {
            switch self {
            case .mixed: TranscriptFixtureCatalog.singleReply()
            case .text: Self.textOnly
            case .code: "Here is the file:\n\n```swift\n" + (1...400).map { line in
                "    let value\(line) = compute(\(line * 37 % 911), for: request) // step \(line)"
            }.joined(separator: "\n") + "\n```\n"
            }
        }

        /// The same corpus without those sections, and as long as the mixed
        /// reply, so both stream for the same time. No section holds a blank line.
        private static let textOnly: String = {
            let size = TranscriptFixtureCatalog.singleReplyBytes
            let sections = MarkdownCorpus
                .transcriptStreaming(minimumBytes: 4 * size, seed: TranscriptFixtureCatalog.streamingCorpusSeed)
                .components(separatedBy: "\n\n")
                .filter { section in !["```", "|", "!["].contains { section.hasPrefix($0) } }
            var bytes = 0
            return sections.prefix { section in
                defer { bytes += section.utf8.count + 2 }
                return bytes < size
            }.joined(separator: "\n\n")
        }()
    }

    /// Turns not shown at first, for loading an older page above the reader.
    var older: [LabRowData]
    var history: [LabRowData]
    /// Markdown to stream after the history.
    var reply: String
    var replyTurn: Int

    static let olderTurns = 20

    @concurrent
    static func load(_ history: History, reply: Reply, merging: Bool) async -> LabFixture {
        let replies = switch history {
        case .short: TranscriptFixtureCatalog.streamingTurns()
        case .long: TranscriptFixtureCatalog.longHistoryReplies()
        }
        let turns = await withTaskGroup(of: (Int, [LabRowData]).self) { group in
            for (turn, reply) in replies.enumerated() {
                group.addTask { (turn, rows(turn: turn, reply: reply, merging: merging)) }
            }
            var turns = [[LabRowData]](repeating: [], count: replies.count)
            for await (turn, rows) in group { turns[turn] = rows }
            return turns
        }
        return LabFixture(
            older: turns.prefix(olderTurns).flatMap(\.self),
            history: turns.dropFirst(olderTurns).flatMap(\.self),
            reply: reply.markdown,
            replyTurn: replies.count
        )
    }

    static func opening(turn: Int) -> [LabRowData] {
        var random = SeededRandom(state: 0x1AB ^ UInt64(turn))
        let words = ["queue", "parser", "cache", "session", "index", "router"]
        let prompt = (0...random.below(3)).map { _ in
            "Check why the \(random.pick(words)) drops the \(random.pick(words)) after a restart."
        }.joined(separator: " ")
        let output = (0..<(2 + random.below(5))).map { line in
            "Sources/\(random.pick(words)).swift:\(random.below(900)): match \(line)"
        }.joined(separator: "\n")
        return [
            LabRowData(id: .init(turn: turn, part: .prompt, index: 0), content: .prompt(prompt)),
            LabRowData(
                id: .init(turn: turn, part: .tool, index: 0),
                content: .tool(.init(title: "rg \(random.pick(words)) Sources", output: output))
            ),
            LabRowData(
                id: .init(turn: turn, part: .tool, index: 1),
                content: .tool(.init(title: "Read \(random.pick(words)).swift"))
            ),
        ]
    }

    private static func rows(turn: Int, reply: String, merging: Bool) -> [LabRowData] {
        let content = LabContent.rows(of: MarkdownBlockTreeParser.nodes(from: reply), merging: merging)
        return opening(turn: turn) + content.enumerated().map { index, content in
            LabRowData(id: .init(turn: turn, part: .reply, index: index), content: content)
        }
    }
}

/// Parses a reply as it streams. Text before the last blank line outside a fence
/// is final, so a commit parses only what follows it and cost does not grow with
/// the reply. That holds for this corpus; a list whose items are separated by
/// blank lines would need the real projector.
nonisolated struct LabReplyParser {
    private(set) var source = ""
    private var tail = ""
    private var sealed = 0

    /// Adds text and returns the blocks from `start` on, which replace whatever
    /// was there.
    mutating func append(_ text: String) -> (start: Int, nodes: [MarkdownBlockNode]) {
        source += text
        tail += text
        let start = sealed
        var nodes: [MarkdownBlockNode] = []
        if let cut = Self.lastBoundary(in: tail) {
            nodes = MarkdownBlockTreeParser.nodes(from: String(tail[..<cut]))
            sealed += nodes.count
            tail = String(tail[cut...])
        }
        nodes += MarkdownBlockTreeParser.nodes(from: tail)
        return (start, nodes)
    }

    private static func lastBoundary(in text: String) -> String.Index? {
        var boundary: String.Index?
        var inFence = false
        var line = text.startIndex
        while let end = text[line...].firstIndex(of: "\n") {
            let next = text.index(after: end)
            if text[line..<end].hasPrefix("```") { inFence.toggle() }
            if line == end, !inFence, line != text.startIndex { boundary = next }
            line = next
        }
        return boundary
    }
}

/// Parses a streaming reply on its own thread, one piece at a time.
///
/// It leaves the result to be fetched instead of calling back, so the main
/// thread takes it at the start of a frame and wakes for nothing else.
nonisolated final class LabBackgroundParser: Sendable {
    /// The blocks that differ from the last result: they replace all from `start` on.
    struct Result {
        var start: Int
        var nodes: [MarkdownBlockNode]
        var seconds: CFTimeInterval
    }

    private struct State {
        var parser = LabReplyParser()
        var start = 0
        var nodes: [MarkdownBlockNode] = []
    }

    private let queue = DispatchQueue(label: "lab.parser", qos: .userInteractive)
    private let state = Mutex(State())
    private let result = Mutex<Result?>(nil)

    func submit(_ text: String) {
        queue.async { [self] in
            let parsed = state.withLock { state in
                let began = CACurrentMediaTime()
                let (start, nodes) = state.parser.append(text)
                let same = zip(state.nodes.dropFirst(start - state.start), nodes).prefix { $0 == $1 }.count
                (state.start, state.nodes) = (start, nodes)
                return Result(
                    start: start + same, nodes: Array(nodes.dropFirst(same)), seconds: CACurrentMediaTime() - began
                )
            }
            result.withLock { $0 = parsed }
        }
    }

    /// The result, once.
    func take() -> Result? {
        result.withLock { result in
            defer { result = nil }
            return result
        }
    }

    var source: String { state.withLock(\.parser.source) }
}
#endif
