import Foundation

/// What we ask the host to send: a part of its screen (0...65535) and the pixel size to scale it to.
struct ViewRequest: Equatable {
    var x: UInt16
    var y: UInt16
    var w: UInt16
    var h: UInt16
    var maxWidth: UInt32
    var maxHeight: UInt32

    func sameSize(as other: ViewRequest) -> Bool { maxWidth == other.maxWidth && maxHeight == other.maxHeight }

    /// Device pixels, rounded so tiny zoom changes do not rebuild the host encoder. Same rule as viewer.rs.
    static func pixels(norm: UInt16, screen: UInt32, scale: Float, displayScale: Float, limit: UInt32) -> UInt32 {
        let px = Float(norm) / 65535 * Float(screen) * scale * displayScale
        guard px.isFinite else { return 64 }
        return min(max(UInt32(min(max(px / 16, 0), 4096).rounded()) * 16, 64), limit)
    }
}

/// Short, human error text for what the core reports.
enum ConnectFailure: Equatable {
    case keyMismatch(String)
    case other(String)

    init(coreMessage raw: String) {
        let s = raw.lowercased()
        if s.contains("host key mismatch") {
            self = .keyMismatch(raw)
        } else if s.contains("host denied") {
            self = .other(raw.prefix(1).uppercased() + raw.dropFirst())
        } else if s.contains("resolv") {
            self = .other("Could not find that host name. Is Tailscale connected on this iPhone?")
        } else if s.contains("connection refused") {
            self = .other("The computer is on, but FreedomDesk is not running there (connection refused).")
        } else if s.contains("no route to host") || s.contains("unreachable") {
            self = .other("No route to the computer. Check Tailscale or Wi-Fi, and Settings > Privacy & Security > Local Network.")
        } else if s.contains("connecting to") && s.contains("timed out") {
            self = .other("The computer did not answer. It may be off or asleep, or Tailscale is not connected.")
        } else if s.contains("secure handshake") {
            self = .other("The secure handshake failed. Is this address really a FreedomDesk host?")
        } else {
            self = .other(raw)
        }
    }
}
