#if DEBUG
import Foundation
import Observation
import OttamMarkdownParser
import OttamTranscriptFixtures
import QuartzCore
import UIKit

/// One transcript row. Streamed text changes `content` in place, so only the
/// row showing it updates.
@Observable
final class LabBlock: Identifiable {
    let id: LabBlockID
    fileprivate(set) var content: LabContent
    /// Counts the changes to `content`, so a view can tell whether it is behind.
    @ObservationIgnored fileprivate(set) var version = 0
    /// How tall the row is for the transcript's metrics, if it is a native one.
    @ObservationIgnored var height: CGFloat?
    /// When text last arrived, and the text that was on screen before it.
    @ObservationIgnored private var arrivedAt: CFTimeInterval = 0
    @ObservationIgnored private var seen = ""

    init(_ data: LabRowData, height: CGFloat? = nil) {
        id = data.id
        content = data.content
        self.height = height
    }

    fileprivate func markArrival() { arrivedAt = CACurrentMediaTime() }
    var hasJustArrived: Bool { CACurrentMediaTime() - arrivedAt < 0.1 }

    /// What is new in the text now on screen, once. Text that came while the row
    /// was out of sight is not news.
    func arrival(in text: NSString) -> NSRange? {
        defer { seen = text as String }
        return hasJustArrived ? text.rangeAdded(to: seen) : nil
    }
}

/// What changed. SwiftUI rows see their own text change, so only views that
/// draw rows themselves need `update`.
enum LabChange {
    case update(Int, from: LabContent)
    case append(Int)
    case prepend(Int)
    case removeLast(Int)
    case running
}

@Observable
final class LabTranscript {
    private(set) var blocks: [LabBlock]
    /// Whether the view follows the end. The reader scrolling away clears it.
    var isPinned = true
    /// What native rows are measured for; nil when every row is SwiftUI.
    @ObservationIgnored var metrics: LabNativeMetrics?
    /// Whether text fades in and a trailer shows that the agent is working.
    @ObservationIgnored let isAnimated: Bool
    /// Whether a reply is streaming.
    var isRunning = false {
        didSet {
            onChange?(.running)
            guard isAnimated else { return }
            if isRunning { return arming.running = blocks.last?.id.turn }
            // The last words are still fading in.
            Task {
                try? await Task.sleep(for: .seconds(0.3))
                if !isRunning { arming.running = nil }
            }
        }
    }
    /// Which turns' text says where it is on screen.
    @ObservationIgnored let arming = LabArming()
    /// How far above the end of the content the last row ends.
    @ObservationIgnored var trailerHeight: CGFloat = 0
    @ObservationIgnored var onChange: ((LabChange) -> Void)?
    /// Puts a row at the top of the screen, by the container's own means.
    @ObservationIgnored var show: ((LabBlockID) -> Void)?
    /// The most a run of text's height was off, with `-lab-check-heights YES`.
    @ObservationIgnored var wrongestHeight: Double = 0
    /// Selects all the last reply has, and says how much is selected.
    @ObservationIgnored var selectLastReply: (() -> Void)?
    @ObservationIgnored var selectedCharacters: (() -> Int)?

    /// Opens with rows measured beforehand, off the main thread.
    init(_ rows: [LabRowData], metrics: LabNativeMetrics? = nil, isAnimated: Bool = false) async {
        self.metrics = metrics
        self.isAnimated = isAnimated
        blocks = await Self.measured(rows, metrics)
    }

    private static func measured(_ rows: [LabRowData], _ metrics: LabNativeMetrics?) async -> [LabBlock] {
        guard let metrics else { return rows.map { LabBlock($0) } }
        let heights = await metrics.heights(of: rows.map(\.content))
        return zip(rows, heights).map { LabBlock($0, height: $1) }
    }

    func append(_ rows: [LabRowData]) {
        let added = rows.map { LabBlock($0) }
        if isRunning { added.forEach { $0.markArrival() } }
        blocks += added
        onChange?(.append(rows.count))
    }

    /// How many rows older pages have put above the ones there at the start.
    @ObservationIgnored private(set) var prepended = 0

    func prepend(_ rows: [LabRowData]) async {
        let added = await Self.measured(rows, metrics)
        blocks.insert(contentsOf: added, at: 0)
        prepended += rows.count
        onChange?(.prepend(rows.count))
    }

    func setContent(_ content: LabContent, at row: Int) {
        let block = blocks[row]
        let old = block.content
        guard old != content else { return }
        if isRunning { block.markArrival() }
        block.content = content
        block.version += 1
        block.height = nil
        onChange?(.update(row, from: old))
    }

    /// Replaces the rows from `start` on, reusing the ones already there.
    func replaceTail(from start: Int, with rows: [LabRowData]) {
        let kept = min(rows.count, blocks.count - start)
        for offset in 0..<kept { setContent(rows[offset].content, at: start + offset) }
        let surplus = blocks.count - start - kept
        if surplus > 0 {
            blocks.removeLast(surplus)
            onChange?(.removeLast(surplus))
        }
        if rows.count > kept { append(Array(rows[kept...])) }
    }
}

/// How a reply arrives.
struct LabSpeed: Hashable {
    /// A model writes 50 to 150, the fastest 300 to 400. The Mac scenarios stream
    /// 64 bytes every 20 ms, which is about 800: a stress test.
    var tokensPerSecond = 800.0
    /// Whether tokens come a handful at a time, 30 to 170 ms apart: a guess at
    /// what a network does, not measured. Otherwise each comes alone, evenly.
    var isUneven = false
    /// The least time between two updates of the screen. Core sends text every
    /// 33 ms and the Mac app shows it as often; a third of that costs less and
    /// leaves time to see the fade.
    var secondsBetweenUpdates = 1.0 / 10
    /// How many tokens are there from the start, for a reply already long.
    var head = 0

    /// Cuts text about as a tokenizer does: a word with the space before it, in
    /// pieces of at most six letters, or a run of one other character.
    nonisolated static func tokens(of text: String) -> [String] {
        var tokens: [String] = []
        var token = ""
        for character in text {
            let isWord = character.isLetter || character.isNumber
            let fits = switch token.last {
            case nil: true
            case let last? where isWord: last == " " || ((last.isLetter || last.isNumber) && token.count < 6)
            case let last?: last == character
            }
            if !fits {
                tokens.append(token)
                token = ""
            }
            token.append(character)
        }
        return token.isEmpty ? tokens : tokens + [token]
    }

    /// When each of `count` tokens arrives, in seconds from the start.
    func arrivals(_ count: Int) -> [CFTimeInterval] {
        let even = (0..<count).map { Double(max(0, $0 - head)) / tokensPerSecond }
        guard isUneven else { return even }
        var random = SeededRandom(state: 0x70CE)
        var handful = 0.0
        return even.map { due in
            while handful < due { handful += 0.03 + 0.14 * Double(random.below(1_000)) / 1_000 }
            return handful
        }
    }
}

/// Streams the fixture reply, published at most 30 times a second. Tokens are due
/// by the clock, so a slow renderer gets larger commits instead of a slower stream.
final class LabStreamer {
    private let transcript: LabTranscript
    private let tokens: [String]
    private let arrivals: [CFTimeInterval]
    private let speed: LabSpeed
    private let merging: Bool
    private let turn: Int
    private let firstRow: Int
    /// The reply's blocks, and the first block of each row.
    private var nodes: [MarkdownBlockNode] = []
    private var firstNodes: [Int] = []
    private var updatedAt: CFTimeInterval = 0
    /// Where the reply starts now.
    private var base: Int { firstRow + transcript.prepended }
    private let parser = LabBackgroundParser()
    private var isParsing = false
    private var delivered = 0
    private var started: CFTimeInterval = 0
    private var link: CADisplayLink?
    private var finished: CheckedContinuation<Void, Never>?

    private(set) var commits = 0
    var characters: Int { tokens.reduce(0) { $0 + $1.count } }
    var tokenCount: Int { tokens.count }
    /// Time the main thread spent updating the model, which every renderer pays.
    private(set) var modelSeconds: CFTimeInterval = 0
    /// Time spent parsing, off the main thread.
    private(set) var parseSeconds: CFTimeInterval = 0

    /// Streams for `seconds`, or until the reply ends.
    init(
        _ fixture: LabFixture, into transcript: LabTranscript, at speed: LabSpeed, merging: Bool, seconds: Double? = nil
    ) {
        self.speed = speed
        self.merging = merging
        let all = LabSpeed.tokens(of: fixture.reply)
        arrivals = Array(speed.arrivals(all.count).prefix { $0 <= seconds ?? .infinity })
        tokens = Array(all.prefix(arrivals.count))
        turn = fixture.replyTurn
        self.transcript = transcript
        transcript.append(LabFixture.opening(turn: turn))
        firstRow = transcript.blocks.count - transcript.prepended
    }

    /// The reply parsed in pieces must equal the reply parsed whole.
    var matchesFullParse: Bool {
        let whole = LabContent.rows(of: MarkdownBlockTreeParser.nodes(from: parser.source), merging: merging)
        return whole == transcript.blocks[base...].map(\.content)
    }

    /// Whether the last row is the reply's last one, whatever went in above.
    var endsAtLastRow: Bool {
        let rows = LabContent.rows(of: MarkdownBlockTreeParser.nodes(from: parser.source), merging: merging).count
        return transcript.blocks.last?.id == .init(turn: turn, part: .reply, index: rows - 1)
    }

    func start() {
        started = CACurrentMediaTime()
        transcript.isRunning = true
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 30, maximum: 30, preferred: 30)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func finish() async {
        guard link != nil else { return }
        await withCheckedContinuation { finished = $0 }
    }

    private func show(_ parsed: LabBackgroundParser.Result) {
        nodes.replaceSubrange(parsed.start..., with: parsed.nodes)
        // The row before may take the new text in.
        var row = firstNodes.lastIndex { $0 <= parsed.start } ?? 0
        if row > 0, firstNodes[row] == parsed.start { row -= 1 }
        var node = row < firstNodes.count ? firstNodes[row] : 0
        let rows = LabContent.rows(of: nodes[node...], merging: merging)
        firstNodes.removeSubrange(row...)
        for content in rows {
            firstNodes.append(node)
            node += content.blockCount
        }
        transcript.replaceTail(from: base + row, with: rows.enumerated().map { offset, content in
            LabRowData(id: .init(turn: turn, part: .reply, index: row + offset), content: content)
        })
    }

    /// Shows what was parsed since the last tick, then hands over what is due now.
    @objc private func tick() {
        if let parsed = parser.take() {
            isParsing = false
            let begin = CACurrentMediaTime()
            show(parsed)
            commits += 1
            modelSeconds += CACurrentMediaTime() - begin
            parseSeconds += parsed.seconds
        }
        guard !isParsing else { return }
        let now = CACurrentMediaTime()
        // Ticks do not come at exact times.
        guard now - updatedAt > speed.secondsBetweenUpdates - 0.01 else { return }
        updatedAt = now
        let elapsed = now - started
        let due = tokens[delivered...].indices.first { arrivals[$0] > elapsed } ?? tokens.count
        if due > delivered {
            isParsing = true
            parser.submit(tokens[delivered..<due].joined())
            delivered = due
        } else if delivered == tokens.count {
            link?.invalidate()
            link = nil
            transcript.isRunning = false
            finished?.resume()
            finished = nil
        }
    }
}
#endif
