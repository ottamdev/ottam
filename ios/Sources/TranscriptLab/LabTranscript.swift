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

    init(_ data: LabRowData, height: CGFloat? = nil) {
        id = data.id
        content = data.content
        self.height = height
    }
}

/// What changed. A SwiftUI row sees its own content change; `update` is for the
/// native ones, and for a row that turns from one into the other.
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
    /// What native rows are measured for.
    @ObservationIgnored var metrics: LabNativeMetrics
    /// Whether text fades in and a trailer shows that the agent is working.
    @ObservationIgnored let isAnimated: Bool
    /// Whether a reply is streaming.
    var isRunning = false {
        didSet { onChange?(.running) }
    }
    /// How far above the end of the content the last row ends.
    @ObservationIgnored var trailerHeight: CGFloat = 0
    @ObservationIgnored var onChange: ((LabChange) -> Void)?
    /// Puts a row at the top of the screen.
    @ObservationIgnored var show: ((LabBlockID) -> Void)?
    /// Selects all the last reply has, and says how much is selected.
    @ObservationIgnored var selectLastReply: (() -> Void)?
    @ObservationIgnored var selectedCharacters: (() -> Int)?

    /// Opens with rows measured beforehand, off the main thread.
    init(_ rows: [LabRowData], metrics: LabNativeMetrics, isAnimated: Bool) async {
        self.metrics = metrics
        self.isAnimated = isAnimated
        blocks = await Self.measured(rows, metrics)
    }

    private static func measured(_ rows: [LabRowData], _ metrics: LabNativeMetrics) async -> [LabBlock] {
        let heights = await metrics.heights(of: rows.map(\.content))
        return zip(rows, heights).map { LabBlock($0, height: $1) }
    }

    func append(_ rows: [LabRowData]) {
        blocks += rows.map { LabBlock($0) }
        onChange?(.append(rows.count))
    }

    /// How many rows older pages have put above the ones there at the start.
    @ObservationIgnored private(set) var prepended = 0

    func prepend(_ rows: [LabRowData]) async {
        var used: LabNativeMetrics
        var added: [LabBlock]
        // Again if the phone was turned, or the text size changed, meanwhile.
        repeat {
            used = metrics
            added = await Self.measured(rows, used)
        } while used != metrics
        blocks.insert(contentsOf: added, at: 0)
        prepended += rows.count
        onChange?(.prepend(rows.count))
    }

    func setContent(_ content: LabContent, at row: Int) {
        let block = blocks[row]
        let old = block.content
        guard old != content else { return }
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

/// Streams the fixture reply. Tokens are due by the clock, so a slow renderer gets
/// larger commits instead of a slower stream.
final class LabStreamer {
    private let transcript: LabTranscript
    private let tokens: [String]
    private let arrivals: [CFTimeInterval]
    private let speed: LabSpeed
    private let turn: Int
    private let firstRow: Int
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
    init(_ fixture: LabFixture, into transcript: LabTranscript, at speed: LabSpeed, seconds: Double?) {
        self.speed = speed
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
        let whole = MarkdownBlockTreeParser.nodes(from: parser.source).map(LabContent.markdown)
        return whole == transcript.blocks[base...].map(\.content)
    }

    /// Whether the last row is the reply's last one, whatever went in above.
    var endsAtLastRow: Bool {
        let rows = MarkdownBlockTreeParser.nodes(from: parser.source).count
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

    /// Waits for the last token. Cancelling stops the stream and throws.
    func finish() async throws {
        await withTaskCancellationHandler {
            guard link != nil else { return }
            await withCheckedContinuation { finished = $0 }
        } onCancel: {
            Task { @MainActor in stop() }
        }
        try Task.checkCancellation()
    }

    func stop() {
        guard link != nil else { return }
        link?.invalidate()
        link = nil
        transcript.isRunning = false
        finished?.resume()
        finished = nil
    }

    private func show(_ parsed: LabBackgroundParser.Result) {
        transcript.replaceTail(from: base + parsed.start, with: parsed.nodes.enumerated().map { offset, node in
            LabRowData(id: .init(turn: turn, part: .reply, index: parsed.start + offset), content: .markdown(node))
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
            stop()
        }
    }
}
#endif
