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

    /// What is new in the text now on screen, once. Text that came while the row
    /// was out of sight is not news.
    func arrival(in text: NSString) -> NSRange? {
        defer { seen = text as String }
        return CACurrentMediaTime() - arrivedAt < 0.1 ? text.rangeAdded(to: seen) : nil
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

    func prepend(_ rows: [LabRowData]) async {
        let added = await Self.measured(rows, metrics)
        blocks.insert(contentsOf: added, at: 0)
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

/// Streams the fixture reply the way the Mac scenarios do: 64-byte chunks every
/// 20 ms, published at most 30 times a second. Chunks are due by the clock, so a
/// slow renderer gets larger commits instead of a slower stream.
final class LabStreamer {
    private let transcript: LabTranscript
    private let chunks: [String]
    private let turn: Int
    private let base: Int
    private let parser = LabBackgroundParser()
    private var isParsing = false
    private var delivered = 0
    private var started: CFTimeInterval = 0
    private var link: CADisplayLink?
    private var finished: CheckedContinuation<Void, Never>?

    private(set) var commits = 0
    /// Time the main thread spent updating the model, which every renderer pays.
    private(set) var modelSeconds: CFTimeInterval = 0
    /// Time spent parsing, off the main thread.
    private(set) var parseSeconds: CFTimeInterval = 0

    static let interval: CFTimeInterval = 0.02

    init(_ fixture: LabFixture, into transcript: LabTranscript, seconds: Double? = nil) {
        let all = StreamChunking.chunks(of: fixture.reply, fixedSize: 64)
        chunks = seconds.map { Array(all.prefix(Int($0 / Self.interval))) } ?? all
        turn = fixture.replyTurn
        self.transcript = transcript
        transcript.append(LabFixture.opening(turn: turn))
        base = transcript.blocks.count
    }

    /// The reply parsed in pieces must equal the reply parsed whole.
    var matchesFullParse: Bool {
        let whole = MarkdownBlockTreeParser.nodes(from: parser.source).map(LabContent.markdown)
        return whole == transcript.blocks[base...].map(\.content)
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

    /// Shows what was parsed since the last tick, then hands over what is due now.
    @objc private func tick() {
        if let parsed = parser.take() {
            isParsing = false
            let begin = CACurrentMediaTime()
            transcript.replaceTail(from: base + parsed.start, with: parsed.nodes.enumerated().map { offset, node in
                LabRowData(id: .init(turn: turn, part: .reply, index: parsed.start + offset), content: .markdown(node))
            })
            commits += 1
            modelSeconds += CACurrentMediaTime() - begin
            parseSeconds += parsed.seconds
        }
        guard !isParsing else { return }
        let due = min(chunks.count, Int((CACurrentMediaTime() - started) / Self.interval) + 1)
        if due > delivered {
            isParsing = true
            parser.submit(chunks[delivered..<due].joined())
            delivered = due
        } else if delivered == chunks.count {
            link?.invalidate()
            link = nil
            transcript.isRunning = false
            finished?.resume()
            finished = nil
        }
    }
}
#endif
