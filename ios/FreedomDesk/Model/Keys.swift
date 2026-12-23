import Foundation

/// X11 keysyms, the key names of the FreedomDesk protocol.
enum Keysym {
    static let backspace: UInt32 = 0xff08
    static let tab: UInt32 = 0xff09
    static let enter: UInt32 = 0xff0d
    static let escape: UInt32 = 0xff1b
    static let left: UInt32 = 0xff51
    static let up: UInt32 = 0xff52
    static let right: UInt32 = 0xff53
    static let down: UInt32 = 0xff54

    /// Key that produces a character: Latin-1 is its own keysym, the rest is offset.
    static func forScalar(_ s: Unicode.Scalar) -> UInt32 {
        (0x20...0x7e).contains(s.value) || (0xa0...0xff).contains(s.value) ? s.value : 0x0100_0000 | s.value
    }
}

enum Modifier: CaseIterable, Identifiable {
    case control, alt, shift, command

    var id: Self { self }

    var keysym: UInt32 {
        switch self {
        case .control: return 0xffe3
        case .alt: return 0xffe9
        case .shift: return 0xffe1
        case .command: return 0xffeb
        }
    }

    var label: String {
        switch self {
        case .control: return "Ctrl"
        case .alt: return "Alt"
        case .shift: return "Shift"
        case .command: return "⌘/Win"
        }
    }
}

/// One step of typing on the host.
enum KeyStep: Equatable {
    case key(UInt32, down: Bool)
    case text(Unicode.Scalar)
}

enum KeyPlan {
    /// Press and release `keysym` with `modifiers` held around it.
    static func tap(_ keysym: UInt32, modifiers: Set<Modifier> = []) -> [KeyStep] {
        let held = Modifier.allCases.filter(modifiers.contains)
        return held.map { .key($0.keysym, down: true) }
            + [.key(keysym, down: true), .key(keysym, down: false)]
            + held.reversed().map { .key($0.keysym, down: false) }
    }

    /// Text from the iOS keyboard. With modifiers held the first character is a shortcut (Ctrl+C).
    static func type(_ text: String, modifiers: Set<Modifier> = []) -> [KeyStep] {
        var steps: [KeyStep] = []
        var modifiers = modifiers
        let unified = text.replacingOccurrences(of: "\r\n", with: "\n").precomposedStringWithCanonicalMapping
        for scalar in unified.unicodeScalars {
            switch scalar {
            case "\n", "\r": steps += tap(Keysym.enter, modifiers: modifiers)
            case "\t": steps += tap(Keysym.tab, modifiers: modifiers)
            case _ where !modifiers.isEmpty:
                // iOS may auto-capitalise; Shift has to be asked for explicitly in a shortcut.
                let lower = scalar.properties.lowercaseMapping.unicodeScalars.first ?? scalar
                steps += tap(Keysym.forScalar(lower), modifiers: modifiers)
            case _ where scalar.value < 0x20 || scalar.value == 0x7f: continue
            default: steps.append(.text(scalar))
            }
            modifiers = []
        }
        return steps
    }
}
