import Foundation
import FreedomDeskCore

/// The gesture recogniser and zoom/pan transform of the Rust core. Use from one thread.
final class TouchGestures {
    enum Phase: Int32 { case began = 0, moved, ended, cancelled }

    private let ptr: OpaquePointer
    private(set) var screen: (w: UInt32, h: UInt32)
    private(set) var viewport: CGRect

    init?(viewport v: CGRect, screen s: (w: UInt32, h: UInt32)) {
        guard let p = fd_gestures_new(Float(v.minX), Float(v.minY), Float(v.width), Float(v.height), s.w, s.h) else { return nil }
        ptr = p
        screen = s
        viewport = v
    }

    deinit { fd_gestures_free(ptr) }

    func setViewport(_ v: CGRect, keepScale: Bool) {
        viewport = v
        fd_gestures_set_viewport(ptr, Float(v.minX), Float(v.minY), Float(v.width), Float(v.height), keepScale ? 1 : 0)
    }

    func setScreen(_ s: (w: UInt32, h: UInt32)) {
        screen = s
        fd_gestures_set_screen(ptr, s.w, s.h)
    }

    /// All touches of one UI event together.
    func touch(_ events: [FdTouch]) { fd_gestures_touch(ptr, events, events.count) }
    func tick(nowMs: UInt64) { fd_gestures_tick(ptr, nowMs) }

    func nextAction() -> FdAction? {
        var a = FdAction()
        return fd_gestures_next_action(ptr, &a) == 1 ? a : nil
    }

    var view: FdView {
        var v = FdView()
        _ = fd_gestures_view(ptr, &v)
        return v
    }

    func zoomReset() { fd_gestures_zoom_reset(ptr) }
    func zoom(by factor: Float, at p: CGPoint) { fd_gestures_zoom_at(ptr, factor, Float(p.x), Float(p.y)) }
    func center(onX x: UInt16, y: UInt16) { fd_gestures_center_on(ptr, x, y) }
    func setPanMode(_ on: Bool) { fd_gestures_set_pan_mode(ptr, on ? 1 : 0) }

    var rightOnce: Bool {
        get { fd_gestures_right_once(ptr) != 0 }
        set { fd_gestures_set_right_once(ptr, newValue ? 1 : 0) }
    }

    /// Host pixel to a point inside the viewport (relative to its top-left corner).
    func point(hostX x: CGFloat, hostY y: CGFloat) -> CGPoint {
        let v = view
        return CGPoint(x: (x - CGFloat(v.origin_x)) * CGFloat(v.scale), y: (y - CGFloat(v.origin_y)) * CGFloat(v.scale))
    }

    /// Wire position (0...65535) to a point inside the viewport.
    func point(normX x: UInt16, normY y: UInt16) -> CGPoint {
        point(
            hostX: CGFloat(x) / 65535 * CGFloat(max(screen.w, 2) - 1),
            hostY: CGFloat(y) / 65535 * CGFloat(max(screen.h, 2) - 1))
    }

    /// The `SetView` that makes the host send exactly what is visible, sharp at `displayScale`.
    func viewRequest(displayScale: CGFloat) -> ViewRequest {
        let v = view
        let scale = Float(displayScale)
        return ViewRequest(
            x: v.x, y: v.y, w: v.w, h: v.h,
            maxWidth: ViewRequest.pixels(norm: v.w, screen: screen.w, scale: v.scale, displayScale: scale, limit: 3840),
            maxHeight: ViewRequest.pixels(norm: v.h, screen: screen.h, scale: v.scale, displayScale: scale, limit: 2160))
    }
}
