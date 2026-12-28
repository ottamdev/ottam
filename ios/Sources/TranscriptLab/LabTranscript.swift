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

    init(_ data: LabRowData) {
        id = data.id
        content = data.content
    }
}

/// How the row list itself changed. Text growing inside a row is not one.
enum LabChange {
    case append(Int)
    case prepend(Int)
    case removeLast(Int)
}

@Observable
final class LabTranscript {
    private(set) var blocks: [LabBlock]
    /// Whether the view follows the end. The reader scrolling away clears it.
    var isPinned = true
    @ObservationIgnored var onChange: ((LabChange) -> Void)?
    /// Puts a row at the top of the screen, by the container's own means.
    @ObservationIgnored var show: ((LabBlockID) -> Void)?

    init(_ rows: [LabRowData]) {
        blocks = rows.map(LabBlock.init)
    }

    func append(_ rows: [LabRowData]) {
        blocks += rows.map(LabBlock.init)
        onChange?(.append(rows.count))
    }

    func prepend(_ rows: [LabRowData]) {
        blocks.insert(contentsOf: rows.map(LabBlock.init), at: 0)
        onChange?(.prepend(rows.count))
    }

    func setContent(_ content: LabContent, of block: LabBlock) {
        if block.content != content { block.content = content }
    }

    /// Replaces the rows from `start` on, reusing the ones already there.
    func replaceTail(from start: Int, with rows: [LabRowData]) {
        let kept = min(rows.count, blocks.count - start)
        for offset in 0..<kept { setContent(rows[offset].content, of: blocks[start + offset]) }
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
    private var parser = LabReplyParser()
    private var delivered = 0
    private var started: CFTimeInterval = 0
    private var link: CADisplayLink?
    private var finished: CheckedContinuation<Void, Never>?

    private(set) var commits = 0
    /// Time spent parsing and updating the model, which every renderer pays.
    private(set) var modelSeconds: CFTimeInterval = 0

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
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 30, maximum: 30, preferred: 30)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    func finish() async {
        guard link != nil else { return }
        await withCheckedContinuation { finished = $0 }
    }

    @objc private func tick() {
        let due = min(chunks.count, Int((CACurrentMediaTime() - started) / Self.interval) + 1)
        guard due > delivered else { return }
        let begin = CACurrentMediaTime()
        let (start, nodes) = parser.append(chunks[delivered..<due].joined())
        delivered = due
        transcript.replaceTail(from: base + start, with: nodes.enumerated().map { offset, node in
            LabRowData(id: .init(turn: turn, part: .reply, index: start + offset), content: .markdown(node))
        })
        commits += 1
        modelSeconds += CACurrentMediaTime() - begin
        if delivered == chunks.count {
            link?.invalidate()
            link = nil
            finished?.resume()
            finished = nil
        }
    }
}
#endif
