import FreedomDeskCore
import XCTest
@testable import FreedomDesk

/// Swift against the real Rust library, without a network.
final class CoreTests: XCTestCase {
    private let area = CGRect(x: 10, y: 50, width: 400, height: 800)

    private func recogniser() throws -> TouchGestures {
        try XCTUnwrap(TouchGestures(viewport: area, screen: (1920, 1080)))
    }

    private func tap(_ g: TouchGestures, _ p: CGPoint, at t: UInt64 = 0) -> [FdAction] {
        for (phase, time) in [(TouchGestures.Phase.began, t), (.ended, t + 60)] {
            g.touch([FdTouch(id: 1, phase: phase.rawValue, x: Float(p.x), y: Float(p.y), t_ms: time)])
        }
        var out: [FdAction] = []
        while let a = g.nextAction() { out.append(a) }
        return out
    }

    /// The host pixel a tap lands on, as the host computes it.
    private func hostPixel(_ a: FdAction) -> CGPoint {
        CGPoint(x: CGFloat(a.a) / 65535 * 1919, y: CGFloat(a.b) / 65535 * 1079)
    }

    func testTapHitsTheHostPixelDrawnUnderTheFinger() throws {
        let g = try recogniser()
        for (x, y) in [(960.0, 540.0), (31.0, 17.0), (1890.0, 1060.0)] {
            g.zoomReset()
            g.zoom(by: 6, at: CGPoint(x: area.midX, y: area.midY))
            g.center(onX: UInt16(x / 1919 * 65535), y: UInt16(y / 1079 * 65535))
            while g.nextAction() != nil {}
            // Where the app draws that pixel, in view coordinates.
            let inside = g.point(hostX: x, hostY: y)
            let actions = tap(g, CGPoint(x: area.minX + inside.x, y: area.minY + inside.y))
            XCTAssertEqual(actions.map { Int($0.kind) }, [Int(FD_ACT_MOUSE_MOVE), Int(FD_ACT_MOUSE_BUTTON), Int(FD_ACT_MOUSE_BUTTON)])
            let hit = hostPixel(actions[0])
            XCTAssertEqual(hit.x, x, accuracy: 0.6)
            XCTAssertEqual(hit.y, y, accuracy: 0.6)
            // The ripple is drawn where the finger was.
            let ripple = g.point(normX: UInt16(actions[0].a), normY: UInt16(actions[0].b))
            XCTAssertEqual(ripple.x, inside.x, accuracy: 0.5)
            XCTAssertEqual(ripple.y, inside.y, accuracy: 0.5)
        }
    }

    func testRightOnce() throws {
        let g = try recogniser()
        g.rightOnce = true
        let center = CGPoint(x: area.midX, y: area.midY)
        XCTAssertEqual(tap(g, center).dropFirst().map(\.a), [2, 2])
        XCTAssertFalse(g.rightOnce)
        XCTAssertEqual(tap(g, center, at: 2000).dropFirst().map(\.a), [0, 0])
    }

    func testViewRequestIsWhatIsVisible() throws {
        let g = try recogniser()
        let whole = g.viewRequest(displayScale: 3)
        XCTAssertEqual([whole.x, whole.y, whole.w, whole.h], [0, 0, 65535, 65535])
        XCTAssertEqual(whole.maxWidth, 1200)
        g.zoom(by: 4, at: CGPoint(x: area.midX, y: area.midY))
        let part = g.viewRequest(displayScale: 3)
        XCTAssertEqual(Double(part.w), 65535 / 4, accuracy: 2)
        XCTAssertEqual(part.maxWidth, 1200)
        XCTAssertEqual(ViewRequest.pixels(norm: 65535, screen: 1920, scale: 8, displayScale: 3, limit: 3840), 3840)
        XCTAssertEqual(ViewRequest.pixels(norm: 0, screen: 1920, scale: .nan, displayScale: 3, limit: 3840), 64)
    }

    func testIdentity() throws {
        let a = try CoreIdentity.generate()
        let fingerprint = try CoreIdentity.fingerprint(of: a)
        XCTAssertEqual(try Fingerprint.parse(fingerprint), fingerprint)
        XCTAssertNotEqual(fingerprint, try CoreIdentity.fingerprint(of: CoreIdentity.generate()))
        XCTAssertThrowsError(try CoreIdentity.fingerprint(of: "junk"))
    }

    func testConnectReportsErrorsAndCancel() throws {
        let request = ConnectRequest(
            address: try HostAddress("127.0.0.1:1"), identity: try CoreIdentity.generate(), pin: nil, viewerName: "test")
        XCTAssertThrowsError(try CoreSession.connect(request, cancel: CancelHandle()) { _ in true }) {
            XCTAssertTrue($0.localizedDescription.contains("connecting to"), $0.localizedDescription)
        }
        let cancel = CancelHandle()
        cancel.cancel()
        XCTAssertThrowsError(try CoreSession.connect(request, cancel: cancel) { _ in true }) {
            XCTAssertEqual($0.localizedDescription, "cancelled")
        }
    }
}
