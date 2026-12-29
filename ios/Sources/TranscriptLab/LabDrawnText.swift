#if DEBUG
import SwiftUI

/// The turns whose text says where it was drawn: the one still arriving, so it
/// can fade in, and the one text is selected in. No other row pays for it.
@Observable
final class LabArming {
    var running: Int?
    var selecting: Int?

    func contains(_ turn: Int) -> Bool { turn == running || turn == selecting }
}

extension EnvironmentValues {
    @Entry var labArming: LabArming?
}

/// Where SwiftUI drew each character of one `Text`, from the layout it drew with.
/// Nothing is laid out a second time, so this cannot disagree with the screen.
struct LabDrawnText {
    struct Line {
        let range: NSRange
        let frame: CGRect
        fileprivate let drawn: Text.Layout.Line
        /// Where its paragraph starts in the text.
        fileprivate let paragraph: Int
    }

    let text: NSString
    private(set) var lines: [Line] = []
    private let origin: CGPoint
    /// A paragraph's first character. The layout counts from it, and says only
    /// how far apart two characters are.
    private let zero: Text.Layout.CharacterIndex?

    init(_ text: NSString, _ layout: Text.Layout, at origin: CGPoint) {
        self.text = text
        self.origin = origin
        zero = layout.first.flatMap(Self.firstCharacter)
        guard let zero else { return }

        var starts: [(at: Int, paragraph: Int, line: Text.Layout.Line)] = []
        var paragraph = 0
        for line in layout {
            guard let first = Self.firstCharacter(of: line) else { continue }
            var start = paragraph + zero.distance(to: first)
            // The count starts over after each line break in the text.
            while let last = starts.last, start <= last.at {
                let rest = NSRange(location: paragraph, length: text.length - paragraph)
                let end = text.rangeOfCharacter(from: .newlines, range: rest)
                guard end.location != NSNotFound else { break }
                paragraph = NSMaxRange(end)
                start = paragraph + zero.distance(to: first)
            }
            starts.append((start, paragraph, line))
        }
        for (index, start) in starts.enumerated() {
            let end = index + 1 < starts.count ? starts[index + 1].at : text.length
            lines.append(Line(
                range: NSRange(location: start.at, length: max(0, end - start.at)),
                frame: start.line.typographicBounds.rect.offsetBy(dx: origin.x, dy: origin.y),
                drawn: start.line, paragraph: start.paragraph
            ))
        }
    }

    private static func firstCharacter(of line: Text.Layout.Line) -> Text.Layout.CharacterIndex? {
        line.compactMap { $0.characterIndices.min() }.min()
    }

    /// Where a character starts. A character drawn as part of another, such as
    /// the rest of an emoji, starts where that one ends.
    func x(of index: Int, in line: Line) -> CGFloat {
        guard let zero else { return line.frame.minX }
        let target = index - line.paragraph
        var before: (at: Int, end: CGFloat)?
        for run in line.drawn {
            for (glyph, character) in zip(run.indices, run.characterIndices) {
                let at = zero.distance(to: character)
                if at == target { return run[glyph].typographicBounds.rect.minX + origin.x }
                if at < target, at > before?.at ?? -1 { before = (at, run[glyph].typographicBounds.rect.maxX + origin.x) }
            }
        }
        return NSMaxRange(line.range) <= index ? line.frame.maxX : before?.end ?? line.frame.minX
    }

    /// Where a range of the text is, one rectangle for each line it touches.
    func rects(for range: NSRange) -> [CGRect] {
        lines.compactMap { line in
            guard let part = line.range.intersection(range), part.length > 0 else { return nil }
            let from = x(of: part.location, in: line)
            let to = NSMaxRange(part) == NSMaxRange(line.range) ? line.frame.maxX : x(of: NSMaxRange(part), in: line)
            return CGRect(x: min(from, to), y: line.frame.minY, width: abs(to - from), height: line.frame.height)
        }
    }
}

/// Lies over one `Text`, holding the layout it was drawn with, and fades in what
/// has just arrived.
struct LabTextAnchor: UIViewRepresentable {
    let block: LabBlock
    let text: AttributedString
    let layout: Text.Layout
    let origin: CGPoint

    final class Anchor: UIView {
        private let fade = LabArrivalFade()

        func show(_ drawn: LabDrawnText, of block: LabBlock) {
            fade.update(over: self, showing: block.arrival(in: drawn.text), in: drawn.text, drawn.rects)
        }
    }

    func makeUIView(context: Context) -> Anchor {
        let view = Anchor()
        view.isUserInteractionEnabled = false
        return view
    }

    func updateUIView(_ view: Anchor, context: Context) {
        view.show(LabDrawnText(String(text.characters) as NSString, layout, at: origin), of: block)
    }
}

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

    static var current = LabFade.today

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
