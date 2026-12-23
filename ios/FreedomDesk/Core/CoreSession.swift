import Foundation
import FreedomDeskCore

/// Swift face of the C ABI in freedomdesk.h. Everything the library returns is copied or wrapped
/// here, so no other file handles its pointers.
struct CoreError: LocalizedError {
    var message: String
    var errorDescription: String? { message }
}

/// Copies a string returned by the library and frees the original.
private func take(_ p: UnsafeMutablePointer<CChar>?) -> String? {
    guard let p else { return nil }
    defer { fd_string_free(p) }
    return String(cString: p)
}

/// Calls `body` with an error slot; a nil result becomes a thrown `CoreError`.
private func check<T>(_ body: (UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>) -> T?) throws -> T {
    var err: UnsafeMutablePointer<CChar>?
    let result = body(&err)
    let message = take(err)
    guard let result else { throw CoreError(message: message ?? "unknown error") }
    return result
}

enum CoreIdentity {
    /// New private key as text. Secret: goes to the Keychain and nowhere else.
    static func generate() throws -> String {
        try check { take(fd_identity_generate($0)) }
    }

    /// Public fingerprint of an identity text.
    static func fingerprint(of identity: String) throws -> String {
        try check { take(fd_identity_fingerprint(identity, $0)) }
    }
}

/// Aborts a pending `CoreSession.connect` from any thread.
final class CancelHandle: @unchecked Sendable {
    fileprivate let ptr = fd_cancel_new()
    deinit { fd_cancel_free(ptr) }
    func cancel() { fd_cancel_trigger(ptr) }
}

struct ConnectRequest: Sendable {
    var address: HostAddress
    var identity: String
    /// Pinned key. With a pin nobody is asked anything: the key matches or the connect fails.
    var pin: String?
    var viewerName: String
}

/// A decoded picture. Owns the library's buffer until it is freed or handed over.
final class CoreFrame {
    private var ptr: UnsafeMutablePointer<FdFrame>?
    let width: Int
    let height: Int
    /// Part of the host screen shown, and the size of that screen, in host pixels.
    let region: (x: UInt32, y: UInt32, w: UInt32, h: UInt32)
    let screen: (w: UInt32, h: UInt32)

    fileprivate init(_ p: UnsafeMutablePointer<FdFrame>) {
        ptr = p
        let f = p.pointee
        width = Int(f.width)
        height = Int(f.height)
        region = (f.region_x, f.region_y, f.region_w, f.region_h)
        screen = (f.screen_width, f.screen_height)
    }

    deinit { fd_frame_free(ptr) }

    /// Gives up ownership: the caller must call `fd_frame_free`.
    func release() -> UnsafeMutablePointer<FdFrame>? {
        defer { ptr = nil }
        return ptr
    }
}

struct CoreCursorShape {
    var width: Int
    var height: Int
    var hotX: Int
    var hotY: Int
    var rgba: Data
}

/// A live session. The library functions are thread-safe; the last reference going away closes it.
final class CoreSession: @unchecked Sendable {
    enum Event { case timeout, frame, cursorShape, cursorMoved, ended }

    private let ptr: OpaquePointer
    let hostName: String
    let hostFingerprint: String
    let screen: (w: UInt32, h: UInt32)
    let viewOnly: Bool

    private init(_ p: OpaquePointer) {
        ptr = p
        hostName = take(fd_session_host_name(p)) ?? ""
        hostFingerprint = take(fd_session_host_fingerprint(p)) ?? ""
        var info = FdHostInfo()
        _ = fd_session_host_info(p, &info)
        screen = (info.screen_width, info.screen_height)
        viewOnly = info.view_only != 0
    }

    deinit {
        // Joins the library's threads, which can take a moment on a dead link: not on the main thread.
        let bits = UInt(bitPattern: ptr)
        DispatchQueue.global(qos: .utility).async { fd_session_close(OpaquePointer(bitPattern: bits)) }
    }

    /// Blocks, possibly for minutes while someone at the host answers the consent prompt.
    /// `trust` is called on this thread with the host's fingerprint, only when there is no pin.
    static func connect(_ r: ConnectRequest, cancel: CancelHandle, trust: @escaping (String) -> Bool) throws -> CoreSession {
        final class Asker {
            let ask: (String) -> Bool
            init(_ ask: @escaping (String) -> Bool) { self.ask = ask }
        }
        let asker = Asker(trust)
        let session = try withExtendedLifetime((asker, cancel)) {
            try check { err in
                fd_session_connect(
                    r.address.host, r.address.port, r.identity, r.pin, r.viewerName,
                    { user, fingerprint in
                        guard let user, let fingerprint else { return 0 }
                        let asker = Unmanaged<Asker>.fromOpaque(user).takeUnretainedValue()
                        return asker.ask(String(cString: fingerprint)) ? 1 : 0
                    },
                    Unmanaged.passUnretained(asker).toOpaque(), cancel.ptr, err)
            }
        }
        return CoreSession(session)
    }

    /// Waits for the next event. After the end it returns `.ended` immediately, every time.
    func poll(timeoutMs: UInt32) -> Event {
        switch Int(fd_session_poll_event(ptr, timeoutMs)) {
        case Int(FD_EVENT_TIMEOUT): return .timeout
        case Int(FD_EVENT_FRAME): return .frame
        case Int(FD_EVENT_CURSOR_SHAPE): return .cursorShape
        case Int(FD_EVENT_CURSOR_MOVED): return .cursorMoved
        default: return .ended
        }
    }

    var endReason: String? { take(fd_session_end_reason(ptr)) }

    var rttMs: Double? {
        let ms = fd_session_rtt_ms(ptr)
        return ms < 0 ? nil : ms
    }

    /// Says goodbye without waiting for it to be sent.
    func requestClose() { fd_session_request_close(ptr) }

    func takeFrame() -> CoreFrame? { fd_session_take_frame(ptr).map(CoreFrame.init) }

    func cursorShape() -> CoreCursorShape? {
        guard let c = fd_session_cursor_shape(ptr) else { return nil }
        defer { fd_cursor_shape_free(c) }
        let s = c.pointee
        guard let rgba = s.rgba else { return nil }
        return CoreCursorShape(
            width: Int(s.width), height: Int(s.height), hotX: Int(s.xhot), hotY: Int(s.yhot),
            rgba: Data(bytes: rgba, count: s.rgba_len))
    }

    func cursorPosition() -> (x: Int32, y: Int32, visible: Bool)? {
        var p = FdCursorPos()
        guard fd_session_cursor_pos(ptr, &p) == 1 else { return nil }
        return (p.x, p.y, p.visible != 0)
    }

    func send(_ action: FdAction) {
        var a = action
        _ = fd_session_apply_action(ptr, &a)
    }

    func send(_ steps: [KeyStep]) {
        for step in steps {
            switch step {
            case .key(let keysym, let down): _ = fd_send_key(ptr, keysym, down ? 1 : 0)
            case .text(let scalar): _ = fd_send_text(ptr, scalar.value)
            }
        }
    }

    func setView(_ v: ViewRequest) {
        _ = fd_set_view(ptr, v.x, v.y, v.w, v.h, v.maxWidth, v.maxHeight)
    }
}
