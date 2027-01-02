#if DEBUG
import QuartzCore
import UIKit

/// Main-thread smoothness and CPU over one phase.
///
/// A turn is one pass of the main run loop, from waking to sleeping, so it holds
/// everything a commit costs on the main thread, including layout that SwiftUI
/// or UIKit defers. The display link sees frames the main thread missed; it does
/// not see ones the render server missed, which needs Instruments.
final class LabProbe {
    private var observers: [CFRunLoopObserver] = []
    private var link: CADisplayLink?
    private var wokeAt: CFTimeInterval = 0
    private var turns: [Double] = []
    private var frames: [CFTimeInterval] = []
    private var began: CFTimeInterval = 0
    private var beganCPU = 0.0
    private var beganBodies = 0

    /// Watching frames keeps the display at full rate and costs CPU itself, so a
    /// phase in which nothing should happen goes without.
    func begin(watchingFrames: Bool = true) {
        turns.reserveCapacity(20_000)
        frames.reserveCapacity(20_000)
        observe(.afterWaiting, order: .min) { [unowned self] in wokeAt = CACurrentMediaTime() }
        // After Core Animation's own commit observer.
        observe(.beforeWaiting, order: .max) { [unowned self] in
            if wokeAt > 0 { turns.append(CACurrentMediaTime() - wokeAt) }
            wokeAt = 0
        }
        if watchingFrames {
            let link = CADisplayLink(target: self, selector: #selector(frame))
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
            link.add(to: .main, forMode: .common)
            self.link = link
        }
        beganCPU = Self.cpuSeconds
        beganBodies = LabCounters.rowBodies
        began = CACurrentMediaTime()
    }

    func end() -> [String: Double] {
        let seconds = CACurrentMediaTime() - began
        let cpu = Self.cpuSeconds - beganCPU
        observers.forEach { CFRunLoopRemoveObserver(CFRunLoopGetMain(), $0, .commonModes) }
        observers = []
        link?.invalidate()
        link = nil

        let gaps = zip(frames.dropFirst(), frames).map { $0 - $1 }
        let typical = gaps.sorted()[safe: gaps.count / 2] ?? 0
        // A callback a little late is jitter; half a frame late is a missed one.
        let late = gaps.map { $0 - typical }.filter { $0 > typical / 2 }
        let sorted = turns.sorted()
        func percentile(_ share: Double) -> Double {
            1_000 * (sorted[safe: Int(Double(sorted.count - 1) * share)] ?? 0)
        }
        return [
            "seconds": seconds,
            "cpuPercent": 100 * cpu / seconds,
            "frameHz": typical > 0 ? 1 / typical : 0,
            "hitchMsPerSecond": 1_000 * late.reduce(0, +) / seconds,
            // One long gap can miss several.
            "missedFrames": typical > 0 ? late.reduce(0) { $0 + ($1 / typical).rounded() } : 0,
            "worstFrameMs": 1_000 * (gaps.max() ?? 0),
            "turnP50Ms": percentile(0.5),
            "turnP95Ms": percentile(0.95),
            "turnP99Ms": percentile(0.99),
            "turnMaxMs": percentile(1),
            // A percentile falls when more short turns come between the long ones; these do not.
            "turnsPerSecond": Double(turns.count) / seconds,
            "slowTurnsPerSecond": Double(turns.count { $0 > 1.0 / 120 }) / seconds,
            "mainBusyPercent": 100 * turns.reduce(0, +) / seconds,
            "rowBodies": Double(LabCounters.rowBodies - beganBodies),
        ]
    }

    private func observe(_ activity: CFRunLoopActivity, order: CFIndex, _ body: @escaping @MainActor () -> Void) {
        let observer = CFRunLoopObserverCreateWithHandler(nil, activity.rawValue, true, order) { _, _ in
            MainActor.assumeIsolated(body)
        }
        guard let observer else { return }
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, .commonModes)
        observers.append(observer)
    }

    @objc private func frame(_ link: CADisplayLink) { frames.append(link.timestamp) }

    private static var cpuSeconds: Double {
        var usage = rusage()
        getrusage(RUSAGE_SELF, &usage)
        func seconds(_ time: timeval) -> Double { Double(time.tv_sec) + Double(time.tv_usec) / 1_000_000 }
        return seconds(usage.ru_utime) + seconds(usage.ru_stime)
    }

    /// What iOS counts against the app, now and at its highest, in MB.
    static var memory: (now: Double, peak: Double) {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
        let status = withUnsafeMutablePointer(to: &info) { pointer in
            pointer.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        guard status == KERN_SUCCESS else { return (0, 0) }
        return (Double(info.phys_footprint) / 1_048_576, Double(info.ledger_phys_footprint_peak) / 1_048_576)
    }
}

/// Watches where the row being read is on screen, at the end of every run loop
/// turn, after layout has been committed. While the reader drags or the view
/// follows the end there is nothing to hold, so it starts over when they stop.
@Observable
final class LabPlaceWatcher {
    /// How far the row has been from where the reader left it, for the screen.
    private(set) var summary = "Following"
    @ObservationIgnored private(set) var id: LabBlockID?
    @ObservationIgnored private var expected: CGFloat = 0
    @ObservationIgnored private var worst: CGFloat = 0
    @ObservationIgnored private var isFollowing = false
    @ObservationIgnored private weak var scroll: UIScrollView?
    @ObservationIgnored private let transcript: LabTranscript

    /// How far below or above its place the end was, after each turn that ended
    /// while following; nil when the last row was not laid out at all.
    @ObservationIgnored private(set) var endGaps: [CGFloat?] = []
    /// Turns after which a row on screen was still sliding to its place. Its frame
    /// is already right then, so only this shows it.
    @ObservationIgnored private(set) var slidingTurns = 0

    /// Laying out before looking also repairs what is late, so a run that asks
    /// whether anything was drawn too early only looks.
    @ObservationIgnored private let onlyLooks: Bool

    init(_ scroll: UIScrollView, _ transcript: LabTranscript, onlyLooks: Bool = false) {
        self.onlyLooks = onlyLooks
        self.scroll = scroll
        self.transcript = transcript
        let observer = CFRunLoopObserverCreateWithHandler(
            nil, CFRunLoopActivity.beforeWaiting.rawValue, true, .max
        ) { [weak self] observer, _ in
            let isAlive = MainActor.assumeIsolated { self?.check() != nil }
            if !isAlive, let observer { CFRunLoopObserverInvalidate(observer) }
        }
        CFRunLoopAddObserver(CFRunLoopGetMain(), observer, .commonModes)
    }

    private func check() {
        guard let scroll else { return }
        if LabRowTag.isSliding { slidingTurns += 1 }
        // A turn can end with layout still to come, which the next frame does
        // before it draws. What counts is what is drawn.
        if !onlyLooks { scroll.layoutIfNeeded() }
        if transcript.isPinned { return checkEnd(scroll) }
        if scroll.isTracking || scroll.isDragging || scroll.isDecelerating { return reset("Scrolling") }
        guard let id else {
            guard let row = LabRowTag.middleRow(in: scroll) else { return }
            self.id = row.id
            expected = row.y
            worst = 0
            return show("Held within 0.0 pt")
        }
        guard let y = LabRowTag.y(of: id) else { return show("Lost the row") }
        let moved = abs(y - expected)
        guard moved > worst + 0.05 else { return }
        worst = moved
        show(String(format: "Moved %.1f pt", worst))
    }

    /// While following, the last row should end where the visible area does.
    private func checkEnd(_ scroll: UIScrollView) {
        if id != nil || !isFollowing {
            id = nil
            worst = 0
            isFollowing = true
            show("Following")
        }
        guard let last = transcript.blocks.last?.id else { return }
        let end = scroll.convert(scroll.bounds, to: nil).maxY
            - scroll.adjustedContentInset.bottom - transcript.trailerHeight
        let off = LabRowTag.view(for: last).map { abs($0.convert($0.bounds, to: nil).maxY - end) }
        endGaps.append(off)
        guard let off else { return show("Following, end not shown") }
        guard off > worst + 0.5 else { return }
        worst = off
        show(String(format: "Following, off by %.0f pt", worst))
    }

    /// Watches afresh from wherever the reader is now.
    func restart() { reset("Scrolling") }

    /// Which row is being watched, to see how far a fling went.
    var rowNumber: Int? {
        _ = summary
        return id.flatMap { id in transcript.blocks.firstIndex { $0.id == id } }
    }

    private func reset(_ text: String) {
        id = nil
        isFollowing = false
        show(text)
    }

    private func show(_ text: String) {
        if summary != text { summary = text }
    }
}

extension LabRowTag {
    /// Whether a row on screen is drawn away from its place, on its way there.
    static var isSliding: Bool {
        onScreen.contains { row in
            guard let cell = sequence(first: row.view, next: \.superview).first(where: { $0 is UICollectionViewCell }),
                  let drawn = cell.layer.presentation()?.frame
            else { return false }
            return abs(drawn.minY - cell.layer.frame.minY) > 1 || abs(drawn.height - cell.layer.frame.height) > 1
        }
    }

    static func y(of id: LabBlockID) -> CGFloat? {
        view(for: id).map { $0.convert(CGPoint.zero, to: nil).y }
    }

    static func middleRow(in scroll: UIScrollView) -> (id: LabBlockID, y: CGFloat)? {
        let screen = scroll.convert(scroll.bounds, to: nil)
        let rows = onScreen.map { (id: $0.id, frame: $0.view.convert($0.view.bounds, to: nil)) }
        let whole = rows
            .filter { $0.frame.minY > screen.minY + 120 && $0.frame.minY < screen.maxY - 100 }
            .min { abs($0.frame.minY - screen.midY) < abs($1.frame.minY - screen.midY) }
        // At the largest text one row can fill the screen.
        let row = whole ?? rows.first { $0.frame.minY <= screen.midY && $0.frame.maxY > screen.midY }
        return row.map { ($0.id, $0.frame.minY) }
    }

    /// The first row that starts below the top bar.
    static func topRow(in scroll: UIScrollView) -> (id: LabBlockID, y: CGFloat)? {
        let top = scroll.convert(scroll.bounds, to: nil).minY + scroll.adjustedContentInset.top
        return onScreen.map { (id: $0.id, y: $0.view.convert(CGPoint.zero, to: nil).y) }
            .filter { $0.y >= top }.min { $0.y < $1.y }
    }
}

private extension Array {
    subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}
#endif
