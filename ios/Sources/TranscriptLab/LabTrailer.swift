#if DEBUG
import UIKit

/// Below a reply that is still arriving: the Mac transcript's trailer card.
///
/// It moves down every time the reply grows, so it is a plain view: a hosted
/// SwiftUI one would run SwiftUI for each move.
final class LabTrailerView: UIView {
    private let spinner = LabThreadSpinnerView()
    private let label = UILabel()

    init() {
        super.init(frame: .zero)
        label.text = "Agent is working"
        label.font = .preferredFont(forTextStyle: .callout)
        label.adjustsFontForContentSizeCategory = true
        label.textColor = .secondaryLabel
        addSubview(spinner)
        addSubview(label)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    var height: CGFloat { max(16, label.intrinsicContentSize.height) + 20 }

    override func layoutSubviews() {
        super.layoutSubviews()
        spinner.frame = CGRect(x: 16, y: (bounds.height - 16) / 2, width: 16, height: 16)
        label.frame = CGRect(x: 40, y: 0, width: max(0, bounds.width - 56), height: bounds.height)
    }
}

/// The Ottam thread, drawing itself in and out. The Mac's `ThreadSpinner` has the
/// same geometry and timing. Core Animation runs it; the app does nothing.
private final class LabThreadSpinnerView: UIView {
    override static var layerClass: AnyClass { CAShapeLayer.self }
    private var thread: CAShapeLayer { layer as! CAShapeLayer }

    init() {
        super.init(frame: .zero)
        thread.fillColor = nil
        thread.lineCap = .round
        thread.lineJoin = .round
        applyColor()
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (self: Self, _) in self.applyColor() }
        NotificationCenter.default.addObserver(
            self, selector: #selector(animate), name: UIAccessibility.reduceMotionStatusDidChangeNotification, object: nil
        )
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    private func applyColor() {
        thread.strokeColor = UIColor.secondaryLabel.resolvedColor(with: traitCollection).cgColor
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let unit = min(bounds.width, bounds.height) / 100
        let center = CGPoint(x: bounds.midX, y: bounds.midY)
        let base = center.y + 24 * unit
        let path = UIBezierPath()
        path.move(to: CGPoint(x: center.x - 38 * unit, y: base))
        path.addLine(to: CGPoint(x: center.x, y: base))
        path.addArc(withCenter: center, radius: 24 * unit, startAngle: .pi / 2, endAngle: -.pi * 3 / 2, clockwise: false)
        path.addLine(to: CGPoint(x: center.x + 38 * unit, y: base))
        thread.path = path.cgPath
        thread.lineWidth = 9.5 * unit
    }

    /// Core Animation drops a layer's animations when it leaves the window.
    override func didMoveToWindow() {
        super.didMoveToWindow()
        animate()
    }

    @objc private func animate() {
        thread.removeAnimation(forKey: "thread")
        guard !UIAccessibility.isReduceMotionEnabled, window != nil else { return }
        let travel = 0.7, hold = 0.1, gap = 0.2
        let period = 2 * travel + hold + gap
        let ease = CAMediaTimingFunction(controlPoints: 0.65, 0, 0.35, 1)
        let linear = CAMediaTimingFunction(name: .linear)
        let end = CAKeyframeAnimation(keyPath: "strokeEnd")
        end.values = [0, 1, 1]
        end.keyTimes = [0, NSNumber(value: travel / period), 1]
        end.timingFunctions = [ease, linear]
        let start = CAKeyframeAnimation(keyPath: "strokeStart")
        start.values = [0, 0, 1, 1]
        start.keyTimes = [0, NSNumber(value: (travel + hold) / period), NSNumber(value: (2 * travel + hold) / period), 1]
        start.timingFunctions = [linear, ease, linear]
        let cycle = CAAnimationGroup()
        cycle.animations = [end, start]
        cycle.duration = period
        cycle.repeatCount = .infinity
        // It plays for as long as the agent thinks, so it must not keep a 120 Hz
        // display at full rate.
        cycle.preferredFrameRateRange = CAFrameRateRange(minimum: 20, maximum: 30, preferred: 30)
        thread.add(cycle, forKey: "thread")
    }
}
#endif
