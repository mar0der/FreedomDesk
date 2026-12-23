import Foundation

/// `name`, `1.2.3.4:port`, `[v6]:port` or a bare IPv6 address. Same rules as `split_host` in viewer.rs.
struct HostAddress: Equatable {
    static let defaultPort: UInt16 = 47801

    var host: String
    var port: UInt16

    struct Invalid: LocalizedError {
        var errorDescription: String?
    }

    init(_ text: String) throws {
        let s = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if s.isEmpty { throw Invalid(errorDescription: "The address is empty.") }
        if s.lowercased().hasPrefix("relay://") {
            throw Invalid(errorDescription: "Relay addresses do not work on the iPhone yet. Use the Tailscale or local address.")
        }
        let bad = CharacterSet.whitespacesAndNewlines.union(.controlCharacters)
        if s.count > 255 || s.contains("/") || s.unicodeScalars.contains(where: bad.contains) {
            throw Invalid(errorDescription: "Use a host name or IP address, optionally with :port.")
        }
        var name = s
        var portText: Substring?
        if s.hasPrefix("[") {
            guard let end = s.firstIndex(of: "]") else {
                throw Invalid(errorDescription: "The IPv6 address is missing its closing ].")
            }
            name = String(s[s.index(after: s.startIndex)..<end])
            let rest = s[s.index(after: end)...]
            if rest.hasPrefix(":") {
                portText = rest.dropFirst()
            } else if !rest.isEmpty {
                throw Invalid(errorDescription: "Unexpected text after ].")
            }
        } else if s.filter({ $0 == ":" }).count == 1, let colon = s.firstIndex(of: ":") {
            name = String(s[..<colon])
            portText = s[s.index(after: colon)...]
        }
        if name.isEmpty { throw Invalid(errorDescription: "The host name is empty.") }
        host = name
        port = Self.defaultPort
        if let portText {
            guard let p = UInt16(portText), p > 0 else {
                throw Invalid(errorDescription: "The port must be a number from 1 to 65535.")
            }
            port = p
        }
    }
}
