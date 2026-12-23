import FreedomDeskCore
import SwiftUI
import UIKit

/// Shows the host's screen and turns touches and the iOS keyboard into input.
/// All geometry and gesture decisions are made by the Rust core (`TouchGestures`).
final class RemoteScreenView: UIView, UIKeyInput {
    weak var connection: RemoteConnection?

    /// Space above the iOS keyboard for the key bar of `SessionView`.
    static let keyBarHeight: CGFloat = 52

    /// Clips to the touchable area; the layers inside use coordinates relative to it.
    private let content = CALayer()
    /// The last picture of the whole screen. Shows through, dimmed, where the detail has not arrived.
    private let base = CALayer()
    /// The picture of just the zoomed part.
    private let detail = CALayer()
    private let cursor = CALayer()

    private var gestures: TouchGestures?
    private var detailRegion = CGRect.zero
    private var cursorShape: (size: CGSize, hot: CGPoint)?
    private var cursorPosition: (x: Int32, y: Int32, visible: Bool)?
    private var fingers = 0
    private var ticker: CADisplayLink?
    private var keyboardOverlap: CGFloat = 0
    private var laidOutForKeyboard = false
    private var pointer: (x: UInt16, y: UInt16) = (0, 0)
    private var lastClick: (x: UInt16, y: UInt16)?
    private let clickHaptic = UIImpactFeedbackGenerator(style: .light)
    private let rightClickHaptic = UIImpactFeedbackGenerator(style: .heavy)

    init() {
        super.init(frame: .zero)
        backgroundColor = .black
        isMultipleTouchEnabled = true
        isExclusiveTouch = true
        content.masksToBounds = true
        layer.addSublayer(content)
        for l in [base, detail, cursor] {
            l.contentsGravity = .resize
            l.magnificationFilter = .linear
            l.minificationFilter = .linear
            content.addSublayer(l)
        }
        cursor.isHidden = true
        cursor.zPosition = 1
        NotificationCenter.default.addObserver(
            self, selector: #selector(keyboardMoved(_:)),
            name: UIResponder.keyboardWillChangeFrameNotification, object: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    // MARK: picture

    /// A session starts. Zoom and the old picture survive a reconnect to the same screen.
    func start(screen: (w: UInt32, h: UInt32)) {
        if let g = gestures {
            if g.screen != screen { screenChanged(screen) }
        } else {
            gestures = TouchGestures(viewport: touchArea(), screen: screen)
            gestures?.setPanMode(connection?.panMode ?? false)
        }
        cursorPosition = nil
        updateGeometry()
    }

    func show(_ frame: CoreFrame) {
        guard let g = gestures else { return }
        let r = frame.region
        let screen = frame.screen
        guard let image = frame.makeImage() else { return }
        if g.screen != screen { screenChanged(screen) }
        withoutAnimation {
            // The host crops to even pixels, so "everything" may miss one.
            if r.x == 0, r.y == 0, r.w + 2 > screen.w, r.h + 2 > screen.h {
                base.contents = image
                detail.contents = nil
                base.opacity = 1
            } else {
                detail.contents = image
                detailRegion = CGRect(x: CGFloat(r.x), y: CGFloat(r.y), width: CGFloat(r.w), height: CGFloat(r.h))
                base.opacity = 0.5
            }
        }
        layoutPicture()
    }

    func show(_ shape: CoreCursorShape) {
        guard let image = shape.makeImage() else { return }
        cursorShape = (CGSize(width: shape.width, height: shape.height), CGPoint(x: shape.hotX, y: shape.hotY))
        withoutAnimation { cursor.contents = image }
        layoutPicture()
    }

    func moveCursor(x: Int32, y: Int32, visible: Bool) {
        cursorPosition = (x, y, visible)
        layoutPicture()
    }

    private func screenChanged(_ screen: (w: UInt32, h: UInt32)) {
        gestures?.setScreen(screen)
        lastClick = nil
        withoutAnimation {
            base.contents = nil
            detail.contents = nil
        }
        drain()
    }

    private func layoutPicture() {
        guard let g = gestures else { return }
        let v = g.view
        let scale = CGFloat(v.scale)
        func place(_ r: CGRect) -> CGRect {
            CGRect(origin: g.point(hostX: r.minX, hostY: r.minY), size: CGSize(width: r.width * scale, height: r.height * scale))
        }
        withoutAnimation {
            content.frame = g.viewport
            base.frame = place(CGRect(x: 0, y: 0, width: CGFloat(g.screen.w), height: CGFloat(g.screen.h)))
            if detail.contents != nil { detail.frame = place(detailRegion) }
            if let shape = cursorShape, let pos = cursorPosition, pos.visible {
                // Do not let the pointer shrink to a dot when the whole screen is shown.
                let k = max(scale, 0.6)
                let tip = g.point(hostX: CGFloat(pos.x), hostY: CGFloat(pos.y))
                cursor.frame = CGRect(
                    x: tip.x - shape.hot.x * k, y: tip.y - shape.hot.y * k,
                    width: shape.size.width * k, height: shape.size.height * k)
                cursor.isHidden = false
            } else {
                cursor.isHidden = true
            }
        }
    }

    private func withoutAnimation(_ body: () -> Void) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        body()
        CATransaction.commit()
    }

    // MARK: geometry

    /// Clear of the notch, the home indicator, and the keyboard with its key bar.
    private func touchArea() -> CGRect {
        var r = bounds.inset(by: safeAreaInsets)
        if keyboardOverlap > 0 {
            r.size.height = min(r.height, bounds.maxY - keyboardOverlap - Self.keyBarHeight - r.minY)
        }
        return CGRect(x: r.minX, y: r.minY, width: max(r.width, 1), height: max(r.height, 1))
    }

    private func updateGeometry() {
        guard let g = gestures else { return }
        let area = touchArea()
        if g.viewport != area {
            // The keyboard covers part of the view (and later uncovers it) instead of shrinking it.
            g.setViewport(area, keepScale: keyboardOverlap > 0 || laidOutForKeyboard)
        }
        laidOutForKeyboard = keyboardOverlap > 0
        drain()
        layoutPicture()
        connection?.wantView(g.viewRequest(displayScale: traitCollection.displayScale))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        updateGeometry()
    }

    override func safeAreaInsetsDidChange() {
        super.safeAreaInsetsDidChange()
        setNeedsLayout()
    }

    @objc private func keyboardMoved(_ note: Notification) {
        guard let window, let end = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect else { return }
        let frame = convert(end, from: window.screen.coordinateSpace)
        // A floating iPad keyboard is narrower and does not count.
        let docked = frame.width >= bounds.width && frame.intersects(bounds)
        let overlap = docked ? bounds.maxY - frame.minY : 0
        guard overlap != keyboardOverlap else { return }
        keyboardOverlap = overlap
        updateGeometry()
        if overlap > 0, let p = lastClick {
            // Keep the text field that was just clicked in sight.
            gestures?.center(onX: p.x, y: p.y)
            drain()
        }
    }

    // MARK: zoom and modes

    func setPanMode(_ on: Bool) { gestures?.setPanMode(on) }

    func setRightOnce(_ on: Bool) {
        gestures?.rightOnce = on
        drain()
    }

    func toggleZoom() {
        guard let g = gestures else { return }
        if g.view.zoom > 1.01 {
            g.zoomReset()
        } else {
            g.zoom(by: 3, at: CGPoint(x: g.viewport.midX, y: g.viewport.midY))
            if let p = lastClick { g.center(onX: p.x, y: p.y) }
        }
        drain()
    }

    // MARK: touches

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        fingers += touches.count
        feed(touches, .began)
        if ticker == nil {
            // Drives the long press while the finger rests.
            let link = CADisplayLink(target: self, selector: #selector(tick))
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 20, maximum: 30, preferred: 30)
            link.add(to: .main, forMode: .common)
            ticker = link
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) { feed(touches, .moved) }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        feed(touches, .ended)
        lifted(touches.count)
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        feed(touches, .cancelled)
        lifted(touches.count)
    }

    private func lifted(_ count: Int) {
        fingers = max(0, fingers - count)
        if fingers == 0 {
            ticker?.invalidate()
            ticker = nil
        }
    }

    @objc private func tick() {
        // Same clock as UITouch.timestamp.
        gestures?.tick(nowMs: UInt64(ProcessInfo.processInfo.systemUptime * 1000))
        drain()
    }

    private func feed(_ touches: Set<UITouch>, _ phase: TouchGestures.Phase) {
        guard let g = gestures else { return }
        g.touch(touches.map { t in
            let p = t.preciseLocation(in: self)
            return FdTouch(
                id: UInt64(UInt(bitPattern: ObjectIdentifier(t))), phase: phase.rawValue,
                x: Float(p.x), y: Float(p.y), t_ms: UInt64(t.timestamp * 1000))
        })
        drain()
    }

    /// Carries out what the recogniser decided.
    private func drain() {
        guard let g = gestures else { return }
        var viewChanged = false
        while let a = g.nextAction() {
            switch Int(a.kind) {
            case Int(FD_ACT_VIEW_CHANGED):
                viewChanged = true
                continue
            case Int(FD_ACT_MOUSE_MOVE):
                pointer = (UInt16(clamping: a.a), UInt16(clamping: a.b))
            case Int(FD_ACT_MOUSE_BUTTON) where a.down != 0 && connection?.acceptsInput == true:
                lastClick = pointer
                let right = a.a == 2
                ripple(at: g.point(normX: pointer.x, normY: pointer.y), color: right ? .systemOrange : .systemBlue)
                (right ? rightClickHaptic : clickHaptic).impactOccurred()
            default: break
            }
            connection?.send(a)
        }
        if viewChanged {
            layoutPicture()
            connection?.wantView(g.viewRequest(displayScale: traitCollection.displayScale))
        }
        connection?.gestureStateChanged(zoomed: g.view.zoom > 1.01, rightOnce: g.rightOnce)
    }

    /// Shows exactly where the click went.
    private func ripple(at p: CGPoint, color: UIColor) {
        let ring = CAShapeLayer()
        ring.path = UIBezierPath(ovalIn: CGRect(x: -16, y: -16, width: 32, height: 32)).cgPath
        ring.fillColor = color.withAlphaComponent(0.25).cgColor
        ring.strokeColor = color.cgColor
        ring.lineWidth = 2
        ring.position = p
        ring.zPosition = 2
        ring.opacity = 0
        let grow = CABasicAnimation(keyPath: "transform.scale")
        grow.fromValue = 0.25
        grow.toValue = 1.2
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 1
        fade.toValue = 0
        let both = CAAnimationGroup()
        both.animations = [grow, fade]
        both.duration = 0.45
        both.timingFunction = CAMediaTimingFunction(name: .easeOut)
        CATransaction.begin()
        CATransaction.setCompletionBlock { ring.removeFromSuperlayer() }
        content.addSublayer(ring)
        ring.add(both, forKey: "ripple")
        CATransaction.commit()
    }

    // MARK: iOS keyboard

    // Type exactly what was typed: no corrections or curly quotes on somebody's command line.
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no

    override var canBecomeFirstResponder: Bool { true }

    @discardableResult
    override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        connection?.keyboardChanged(isFirstResponder)
        return ok
    }

    @discardableResult
    override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        connection?.keyboardChanged(isFirstResponder)
        return ok
    }

    /// Always true, so Delete keeps working: what is on the host is unknown.
    var hasText: Bool { true }
    func insertText(_ text: String) { connection?.type(text) }
    func deleteBackward() { connection?.tapKey(Keysym.backspace) }
}

/// Puts the connection's screen view into SwiftUI.
struct RemoteScreen: UIViewRepresentable {
    let view: RemoteScreenView

    func makeUIView(context: Context) -> RemoteScreenView { view }
    func updateUIView(_ uiView: RemoteScreenView, context: Context) {}
}
