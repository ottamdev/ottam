#if DEBUG
import UIKit

extension NSString {
    /// What follows the part it shares with `old`, or nil when that is all of it.
    func rangeAdded(to old: String) -> NSRange? {
        let start = (commonPrefix(with: old, options: .literal) as NSString).length
        return start < length ? NSRange(location: start, length: length - start) : nil
    }
}

/// How new text comes in.
enum LabFade: String, CaseIterable {
    /// The Mac app's: 0.12 s, and a third there from the start.
    case today
    /// 0.2 s from nothing, all that arrived at once. OpenCode's numbers.
    case piece
    /// 0.3 s from nothing, a word at a time over the time until the next update.
    case sweep

    static var current = LabFade.sweep

    var name: String {
        switch self {
        case .today: "As on the Mac"
        case .piece: "Whole pieces, slower"
        case .sweep: "Word by word"
        }
    }

    var seconds: CFTimeInterval {
        switch self {
        case .today: 0.12
        case .piece: 0.2
        case .sweep: 0.3
        }
    }

    /// How much of the text a cover hides at first.
    var cover: Float { self == .today ? 0.65 : 1 }
}

/// Fades in text that has just arrived.
///
/// The text is drawn once, at full strength. A cover in the background's colour
/// lies over the new part and fades away, so nothing is drawn for the fade and
/// Core Animation runs it, whatever the main thread is doing. This needs a plain
/// background, which a transcript has.
final class LabArrivalFade {
    private struct Cover {
        let range: NSRange
        let endsAt: CFTimeInterval
        let layer: CALayer
    }

    /// The most words one update brings in one by one.
    private static let mostSteps = 24
    private var covers: [Cover] = []
    private var updatedAt: CFTimeInterval = 0

    /// Call whenever the text or its layout changed. `arrived` is what is new.
    func update(over view: UIView, showing arrived: NSRange?, in text: NSString, _ rects: (NSRange) -> [CGRect]) {
        guard arrived != nil || !covers.isEmpty else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        let now = CACurrentMediaTime()
        remove { $0.endsAt <= now }
        let color = UIColor.systemBackground.resolvedColor(with: view.traitCollection).cgColor
        // The last word may have moved to the next line since its fade began.
        for cover in covers { Self.place(cover, on: rects(cover.range), color) }
        guard let arrived, arrived.length > 0, !UIAccessibility.isReduceMotionEnabled else { return }

        let fade = LabFade.current
        let steps = fade == .sweep ? Self.words(of: text, in: arrived) : [arrived]
        let gap = min(0.12, now - updatedAt)
        updatedAt = now
        for (index, range) in steps.enumerated() {
            let delay = gap * Double(index) / Double(steps.count)
            let cover = Cover(range: range, endsAt: now + delay + fade.seconds, layer: CALayer())
            // Gone but for its animation, so one that nobody removes shows nothing.
            cover.layer.opacity = 0
            let animation = CABasicAnimation(keyPath: "opacity")
            animation.fromValue = fade.cover
            animation.toValue = 0
            animation.beginTime = now + delay
            animation.fillMode = .backwards
            animation.duration = fade.seconds
            animation.timingFunction = CAMediaTimingFunction(name: .easeOut)
            cover.layer.add(animation, forKey: "fade")
            view.layer.addSublayer(cover.layer)
            covers.append(cover)
            Self.place(cover, on: rects(range), color)
        }
    }

    /// Splits a range after its spaces.
    private static func words(of text: NSString, in range: NSRange) -> [NSRange] {
        var words: [NSRange] = []
        var start = range.location
        while start < NSMaxRange(range) {
            let rest = NSRange(location: start, length: NSMaxRange(range) - start)
            let space = text.rangeOfCharacter(from: .whitespacesAndNewlines, range: rest)
            let end = space.location == NSNotFound ? NSMaxRange(range) : NSMaxRange(space)
            words.append(NSRange(location: start, length: end - start))
            start = end
        }
        guard words.count > mostSteps else { return words }
        let size = (words.count + mostSteps - 1) / mostSteps
        return stride(from: 0, to: words.count, by: size).map { first in
            words[first..<min(first + size, words.count)].reduce(words[first]) { NSUnionRange($0, $1) }
        }
    }

    func clear() { remove { _ in true } }

    private static func place(_ cover: Cover, on rects: [CGRect], _ color: CGColor) {
        let lines = cover.layer.sublayers ?? []
        for (index, rect) in rects.enumerated() {
            let line = index < lines.count ? lines[index] : CALayer()
            line.frame = rect
            line.backgroundColor = color
            if line.superlayer == nil { cover.layer.addSublayer(line) }
        }
        for line in lines.dropFirst(rects.count) { line.removeFromSuperlayer() }
    }

    private func remove(_ isDone: (Cover) -> Bool) {
        covers.removeAll { cover in
            guard isDone(cover) else { return false }
            cover.layer.removeFromSuperlayer()
            return true
        }
    }
}
#endif
