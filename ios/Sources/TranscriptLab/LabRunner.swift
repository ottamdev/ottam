#if DEBUG
import SwiftUI

enum LabScenario: String, CaseIterable {
    /// Streams and stays open, for hands and UI tests.
    case open
    /// Following the end while the reply streams.
    case stream
    /// Scrolled away while the reply streams.
    case detached
    /// The same with everything the reply has after two seconds selected.
    /// Native text only.
    case selected
    /// Nothing but the running turn's trailer, for 15 seconds: what an agent that
    /// is thinking costs.
    case idle
    /// A steady scroll up through rows never shown, then back down.
    case scroll
    /// A thousand screenfuls up, one per frame, or to the start: for memory.
    case scan
    /// Whether the end stays in view while a reply streams.
    case follow
    /// Whether rows move by what was asked while scrolling back.
    case back
    /// Whether the reading row stays put when rows above it change. Valid for
    /// the collection view only: SwiftUI needs a real touch first.
    case hold
    /// How smooth it is under a finger, for 15 seconds from the first touch.
    case fling
}

struct LabOptions {
    var container = LabContainer.stack
    var text = LabTextKind.swiftUI
    var history = LabFixture.History.short
    var reply = LabFixture.Reply.mixed
    var scenario = LabScenario.open
    var isAnimated = true
    var speed = LabSpeed()
    var fade = LabFade.today
    /// Whether text blocks that follow each other are one row.
    var merges: Bool { text == .run && container == .collection }
    /// How much of the reply to stream when open, in seconds; all of it if nil.
    var seconds: Double?

    /// Set by launch arguments such as `-lab-container collection`.
    static let launch: LabOptions? = {
        let defaults = UserDefaults.standard
        guard let container = defaults.string(forKey: "lab-container").flatMap(LabContainer.init) else { return nil }
        var options = LabOptions(container: container)
        options.text = defaults.string(forKey: "lab-text").flatMap(LabTextKind.init) ?? options.text
        options.history = defaults.string(forKey: "lab-history").flatMap(LabFixture.History.init) ?? options.history
        options.reply = defaults.string(forKey: "lab-reply").flatMap(LabFixture.Reply.init) ?? options.reply
        options.scenario = defaults.string(forKey: "lab-scenario").flatMap(LabScenario.init) ?? options.scenario
        options.isAnimated = defaults.string(forKey: "lab-animations") != "off"
        if defaults.double(forKey: "lab-speed") > 0 { options.speed.tokensPerSecond = defaults.double(forKey: "lab-speed") }
        options.speed.isUneven = defaults.string(forKey: "lab-arrival") == "uneven"
        options.speed.head = defaults.integer(forKey: "lab-head")
        if defaults.double(forKey: "lab-pace") > 0 {
            options.speed.secondsBetweenUpdates = defaults.double(forKey: "lab-pace") / 1_000
        }
        options.fade = defaults.string(forKey: "lab-fade").flatMap(LabFade.init) ?? options.fade
        options.seconds = defaults.object(forKey: "lab-seconds").map { _ in defaults.double(forKey: "lab-seconds") }
        return options
    }()
}

/// Replays one scenario into the mounted transcript and reports what it saw.
@Observable
final class LabRunner {
    let options: LabOptions
    private(set) var transcript: LabTranscript?
    private(set) var summary: String?
    private(set) var place: LabPlaceWatcher?
    @ObservationIgnored private var older: [LabRowData] = []
    @ObservationIgnored private var report: [String: Any] = [:]

    init(_ options: LabOptions) { self.options = options }

    func run() async {
        UIApplication.shared.isIdleTimerDisabled = true
        describeRun()
        LabFade.current = options.fade
        recordMemory("launch")
        let fixture = await LabFixture.load(options.history, reply: options.reply, merging: options.merges)
        older = fixture.older
        recordMemory("model")
        let measuringAt = CACurrentMediaTime()
        let metrics = options.text == .native && options.container == .collection
            ? Self.window.map { LabNativeMetrics(width: $0.bounds.width, traits: $0.traitCollection) } : nil
        let transcript = await LabTranscript(fixture.history, metrics: metrics, isAnimated: options.isAnimated)
        report["measureMs"] = 1_000 * (CACurrentMediaTime() - measuringAt)
        report["rows"] = transcript.blocks.count
        let mountedAt = CACurrentMediaTime()
        self.transcript = transcript
        await frame()
        await frame()
        report["openMs"] = 1_000 * (CACurrentMediaTime() - mountedAt)
        await pause(1.5)
        recordMemory("open")

        guard let scroll = Self.scrollView else { return finish(failure: "no scroll view") }
        report["openedAtEnd"] = abs(scroll.endOffset - scroll.contentOffset.y) <= 1

        switch options.scenario {
        case .open:
            place = LabPlaceWatcher(scroll, transcript)
            let streamer = LabStreamer(
                fixture, into: transcript, at: options.speed, merging: options.merges, seconds: options.seconds
            )
            await streamer.run()
            precondition(streamer.endsAtLastRow, "Rows went missing from the reply")
        case .stream: await stream(fixture, transcript)
        case .detached, .selected:
            transcript.isPinned = false
            await frame()
            // The prompt of the last turn, whose reply is several screens long.
            if let prompt = transcript.blocks.last(where: { $0.id.part == .prompt }) { transcript.show?(prompt.id) }
            await pause(0.5)
            let start = scroll.contentOffset.y
            report["detachedFromEnd"] = Double(scroll.endOffset - start)
            if options.scenario == .selected {
                Task {
                    await pause(2)
                    transcript.selectLastReply?()
                }
            }
            await stream(fixture, transcript)
            if options.scenario == .selected { report["selectedCharacters"] = transcript.selectedCharacters?() ?? 0 }
            report["detachedMoved"] = Double(scroll.contentOffset.y - start)
        case .idle: await idle(transcript)
        case .scroll: await steadyScroll(scroll, transcript)
        case .scan: await scan(scroll, transcript)
        case .follow: await follow(scroll, transcript, fixture)
        case .back: await scrollBack(scroll, transcript)
        case .hold: await hold(scroll, transcript)
        case .fling: await fling(scroll)
        }
        await pause(1)
        recordMemory("end")
        report["thermalAtEnd"] = ProcessInfo.processInfo.thermalState.rawValue
        finish()
    }

    // MARK: - Things that move the reader, tried by hand or by a UI test

    /// Turns the row just above the screen into a finished tool card with a long
    /// output, the closest a change can be without being on screen.
    func growRowAbove() {
        guard let transcript, let scroll = Self.scrollView, let id = place?.id,
              let row = transcript.blocks.firstIndex(where: { $0.id == id }) else { return }
        let top = scroll.convert(scroll.bounds, to: nil).minY + scroll.adjustedContentInset.top
        let above = transcript.blocks[..<row].lastIndex { block in
            LabRowTag.view(for: block.id).map { $0.convert($0.bounds, to: nil).maxY <= top } ?? true
        }
        guard let above else { return }
        let output = (0..<12).map { "line \($0) of the finished command" }.joined(separator: "\n")
        transcript.setContent(.tool(.init(title: "finished", output: output)), at: above)
    }

    /// One page of five turns.
    func loadOlder() {
        let turns = Set(older.map(\.id.turn)).sorted().suffix(5)
        guard let first = turns.first else { return }
        let page = older.filter { $0.id.turn >= first }
        older.removeAll { $0.id.turn >= first }
        Task { await transcript?.prepend(page) }
    }

    func useLargestText() {
        Self.window?.traitOverrides.preferredContentSizeCategory = .accessibilityExtraExtraExtraLarge
    }

    // MARK: - Speed and memory

    private func stream(_ fixture: LabFixture, _ transcript: LabTranscript) async {
        let streamer = LabStreamer(fixture, into: transcript, at: options.speed, merging: options.merges, seconds: 20)
        let probe = LabProbe()
        streamer.start()
        if options.speed.head > 0 { await pause(1) }
        probe.begin()
        await streamer.finish()
        report["phase"] = probe.end()
        report["tokens"] = streamer.tokenCount
        report["characters"] = streamer.characters
        report["commits"] = streamer.commits
        report["modelMsPerCommit"] = 1_000 * streamer.modelSeconds / Double(max(1, streamer.commits))
        report["parseMsPerCommit"] = 1_000 * streamer.parseSeconds / Double(max(1, streamer.commits))
        report["replyMatchesFullParse"] = streamer.matchesFullParse
        report["wrongestHeight"] = transcript.wrongestHeight
    }

    private func idle(_ transcript: LabTranscript) async {
        transcript.isRunning = true
        await pause(1)
        let probe = LabProbe()
        probe.begin(watchingFrames: false)
        await pause(15)
        report["phase"] = probe.end()
        transcript.isRunning = false
    }

    private func steadyScroll(_ scroll: UIScrollView, _ transcript: LabTranscript) async {
        transcript.isPinned = false
        for (name, speed) in [("up", -4_000.0), ("down", 4_000.0)] {
            let probe = LabProbe()
            probe.begin()
            let from = scroll.contentOffset.y
            await LabFrames.run(seconds: 6) { elapsed in scroll.contentOffset.y += speed * elapsed }
            report["phase-\(name)"] = probe.end()
            report["distance-\(name)"] = Double(scroll.contentOffset.y - from)
        }
    }

    private func fling(_ scroll: UIScrollView) async {
        while !scroll.isDragging { await frame() }
        let probe = LabProbe()
        probe.begin()
        await pause(15)
        report["phase"] = probe.end()
    }

    private func scan(_ scroll: UIScrollView, _ transcript: LabTranscript) async {
        transcript.isPinned = false
        var steps = 0
        let top = -scroll.adjustedContentInset.top
        while scroll.contentOffset.y > top + 1, steps < 1_000 {
            scroll.contentOffset.y = max(top, scroll.contentOffset.y - scroll.bounds.height)
            steps += 1
            await frame()
        }
        report["scanSteps"] = steps
    }

    // MARK: - Reading position

    private func follow(_ scroll: UIScrollView, _ transcript: LabTranscript, _ fixture: LabFixture) async {
        let watcher = LabPlaceWatcher(scroll, transcript, onlyLooks: true)
        await LabStreamer(fixture, into: transcript, at: options.speed, merging: options.merges, seconds: 8).run()
        let gaps = watcher.endGaps
        let off = gaps.compactMap(\.self).sorted()
        report["follow"] = String(
            format: "end off by %.0f pt typically, %.0f at worst; over 1 pt in %d of %d turns, last row missing in %d, "
                + "rows sliding in %d",
            off.isEmpty ? -1 : off[off.count / 2], off.last ?? -1,
            off.count { $0 > 1 }, gaps.count, gaps.count { $0 == nil }, watcher.slidingTurns
        )
    }

    /// Scrolls up through rows never laid out, checking each frame that the row
    /// being read moved by exactly what was asked.
    private func scrollBack(_ scroll: UIScrollView, _ transcript: LabTranscript) async {
        transcript.isPinned = false
        let step: CGFloat = 24
        var worst: CGFloat = 0
        var jumps = 0
        var frames = 0
        var watched: (id: LabBlockID, y: CGFloat)?
        await LabFrames.run(seconds: 8) { _ in
            if let row = watched, let y = LabRowTag.y(of: row.id) {
                let error = abs(y - row.y - step)
                worst = max(worst, error)
                if error > 1 { jumps += 1 }
                frames += 1
            }
            watched = LabRowTag.middleRow(in: scroll)
            scroll.contentOffset.y -= step
        }
        report["back"] = String(format: "%.1f pt worst, %d of %d frames off", worst, jumps, frames)
    }

    private func hold(_ scroll: UIScrollView, _ transcript: LabTranscript) async {
        transcript.isPinned = false
        await move(scroll, by: -3 * scroll.bounds.height, perFrame: 60)
        await pause(0.5)
        let watcher = LabPlaceWatcher(scroll, transcript)
        place = watcher
        await pause(0.5)
        var seen: [String] = []
        let grows = (1...8).map { ("grow \($0)", growRowAbove) }
        let pages = (1...4).map { ("older \($0)", loadOlder) }
        for (name, change) in grows + pages {
            await move(scroll, by: -0.37 * scroll.bounds.height, perFrame: 60)
            watcher.restart()
            await pause(0.5)
            change()
            await pause(1.5)
            seen.append("\(name): \(watcher.summary)")
        }
        // Larger text pushes the rest of the screen down, so what should stay is
        // the line at the top.
        let row = LabRowTag.topRow(in: scroll)
        useLargestText()
        await pause(1.5)
        scroll.layoutIfNeeded()
        let moved = row.flatMap { row in LabRowTag.y(of: row.id).map { abs($0 - row.y) } }
        seen.append("largest: " + (moved.map { String(format: "top row moved %.1f pt", $0) } ?? "Lost the row"))
        report["hold"] = seen.joined(separator: "; ")
    }

    private func move(_ scroll: UIScrollView, by distance: CGFloat, perFrame step: CGFloat) async {
        var left = abs(distance)
        while left > 0 {
            let part = min(step, left)
            scroll.contentOffset.y += distance < 0 ? -part : part
            left -= part
            await frame()
        }
    }

    // MARK: - Report

    private func describeRun() {
        let process = ProcessInfo.processInfo
        report["container"] = options.container.rawValue
        report["text"] = options.text.rawValue
        report["history"] = options.history.rawValue
        report["animations"] = options.isAnimated ? "on" : "off"
        report["reply"] = options.reply.rawValue
        report["paceMs"] = 1_000 * options.speed.secondsBetweenUpdates
        report["head"] = options.speed.head
        report["fade"] = options.fade.rawValue
        report["replyBytes"] = options.reply.markdown.utf8.count
        report["scenario"] = options.scenario.rawValue
        report["os"] = process.operatingSystemVersionString
        report["device"] = process.environment["SIMULATOR_MODEL_IDENTIFIER"].map { "simulator \($0)" } ?? Self.model
        report["maximumHz"] = Self.window?.screen.maximumFramesPerSecond ?? 0
        report["thermalAtStart"] = process.thermalState.rawValue
        report["lowPower"] = process.isLowPowerModeEnabled
        report["textSize"] = UIApplication.shared.preferredContentSizeCategory.rawValue
    }

    private func recordMemory(_ moment: String) {
        let memory = LabProbe.memory
        report["memory-\(moment)"] = memory.now
        report["memory-peak"] = memory.peak
    }

    private func finish(failure: String? = nil) {
        report["failure"] = failure
        guard let data = try? JSONSerialization.data(withJSONObject: report, options: .sortedKeys) else { return }
        summary = String(decoding: data, as: UTF8.self)
        guard LabOptions.launch != nil, options.scenario != .open else { return }
        print("LAB_RESULT \(summary ?? "")")
        fflush(stdout)
        exit(0)
    }

    private static var model: String {
        var info = utsname()
        uname(&info)
        return withUnsafeBytes(of: &info.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
    }

    private static var window: UIWindow? {
        UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first
    }

    /// The transcript's own scroll view: the first one that is not nested in
    /// another, so never a code block's.
    private static var scrollView: UIScrollView? {
        var queue: [UIView] = window.map { [$0] } ?? []
        while !queue.isEmpty {
            let view = queue.removeFirst()
            if let scroll = view as? UIScrollView, scroll.bounds.height > 300 { return scroll }
            queue += view.subviews
        }
        return nil
    }

    private func pause(_ seconds: Double) async { try? await Task.sleep(for: .seconds(seconds)) }
    private func frame() async { await LabFrames.run(seconds: 0) { _ in } }
}

private extension LabStreamer {
    func run() async {
        start()
        await finish()
    }
}

/// Calls back on every display frame for a while.
private final class LabFrames {
    private let body: (CFTimeInterval) -> Void
    private let seconds: CFTimeInterval
    private var began: CFTimeInterval?
    private var last: CFTimeInterval = 0
    private var done: CheckedContinuation<Void, Never>?

    private init(seconds: CFTimeInterval, body: @escaping (CFTimeInterval) -> Void) {
        self.seconds = seconds
        self.body = body
    }

    /// `body` gets the seconds since the frame before.
    static func run(seconds: CFTimeInterval, _ body: @escaping (CFTimeInterval) -> Void) async {
        let frames = LabFrames(seconds: seconds, body: body)
        await withCheckedContinuation { done in
            frames.done = done
            let link = CADisplayLink(target: frames, selector: #selector(tick))
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
            link.add(to: .main, forMode: .common)
        }
    }

    @objc private func tick(_ link: CADisplayLink) {
        defer { last = link.timestamp }
        guard let began else { return began = link.timestamp }
        body(link.timestamp - last)
        if link.timestamp - began >= seconds {
            link.invalidate()
            done?.resume()
            done = nil
        }
    }
}
#endif
