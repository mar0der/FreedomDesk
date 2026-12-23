import Foundation

/// What kind of computer a machine is. Cosmetic only. The guess follows platform.rs.
enum Platform: String, Codable, CaseIterable, Identifiable {
    case macMini = "mac-mini"
    case mac
    case linux
    case windows
    case other

    var id: String { rawValue }

    var label: String {
        switch self {
        case .macMini: return "Mac mini"
        case .mac: return "Mac"
        case .linux: return "Linux"
        case .windows: return "Windows"
        case .other: return "Computer"
        }
    }

    var symbol: String {
        switch self {
        case .macMini: return "macmini.fill"
        case .mac: return "laptopcomputer"
        case .linux: return "terminal.fill"
        case .windows: return "square.grid.2x2.fill"
        case .other: return "desktopcomputer"
        }
    }

    /// Same colors as the desktop launcher.
    var lightRGB: UInt32 {
        switch self {
        case .macMini: return 0xC93A16
        case .mac: return 0x6D3FE0
        case .linux: return 0x0B7A75
        case .windows: return 0x0369A1
        case .other: return 0x526079
        }
    }

    var darkRGB: UInt32 {
        switch self {
        case .macMini: return 0xFF8A65
        case .mac: return 0xB094FF
        case .linux: return 0x3DD6C4
        case .windows: return 0x5CB8FF
        case .other: return 0xA3B0C8
        }
    }

    /// Guess from the name; if that says nothing, from the address.
    static func detect(name: String, address: String) -> Platform {
        guess(name) ?? guess(address) ?? .other
    }

    private static func guess(_ raw: String) -> Platform? {
        let text = raw.lowercased()
        let words = text.split { !$0.isLetter && !$0.isNumber }.map(String.init)
        // `key`, or `key` followed by a number ("mini2", "win11").
        func word(_ key: String) -> Bool {
            words.contains { $0.hasPrefix(key) && $0.dropFirst(key.count).allSatisfy { ("0"..."9").contains($0) } }
        }
        func any(_ keys: [String]) -> Bool { keys.contains { text.contains($0) } }

        let isMac = word("mac") || words.contains { $0.hasSuffix("mac") }
            || any(["macbook", "imac", "macos", "macstudio", "macpro", "osx"])
        let isMini = word("mini") || words.contains { $0.hasSuffix("mini") && $0 != "gemini" }
        let isLinux = any(["linux", "ubuntu", "debian", "fedora", "raspberry"])
            || word("the18th") || word("the20th") || word("the21th")
        let isWindows = text.contains("windows") || word("win")

        if text.contains("macmini") || (isMac && isMini) { return .macMini }
        if isWindows { return .windows }
        if isLinux { return .linux }
        if isMini { return .macMini }
        if isMac { return .mac }
        return nil
    }
}
