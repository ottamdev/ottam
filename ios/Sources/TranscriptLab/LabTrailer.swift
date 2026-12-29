#if DEBUG
import SwiftUI

/// Below a reply that is still arriving: the Mac transcript's trailer card,
/// SwiftUI around a logo that Core Animation moves.
struct LabTrailer: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: 8) {
            LabThreadSpinner(isAnimated: !reduceMotion)
                .frame(width: 16, height: 16)
            Text("Agent is working")
                .font(.callout)
                .foregroundStyle(.secondary)
        }
        .padding(.horizontal)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The Ottam thread, drawing itself in and out. The Mac's `ThreadSpinner` has the
/// same geometry and timing.
private struct LabThreadSpinner: UIViewRepresentable {
    let isAnimated: Bool

    func makeUIView(context: Context) -> LabThreadSpinnerView { LabThreadSpinnerView() }

    func updateUIView(_ view: LabThreadSpinnerView, context: Context) { view.isAnimated = isAnimated }
}

private final class LabThreadSpinnerView: UIView {
    override static var layerClass: AnyClass { CAShapeLayer.self }
    private var thread: CAShapeLayer { layer as! CAShapeLayer }

    var isAnimated = true {
        didSet { if isAnimated != oldValue { animate() } }
    }

    init() {
        super.init(frame: .zero)
        thread.fillColor = nil
        thread.lineCap = .round
        thread.lineJoin = .round
        applyColor()
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (self: Self, _) in self.applyColor() }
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

    private func animate() {
        thread.removeAnimation(forKey: "thread")
        guard isAnimated, window != nil else { return }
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
        thread.add(cycle, forKey: "thread")
    }
}
#endif
