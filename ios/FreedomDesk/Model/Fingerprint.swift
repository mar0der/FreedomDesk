import Foundation

/// Key fingerprints as people see them: 24 base32 characters, `ABCD-EFGH-...`.
enum Fingerprint {
    struct Invalid: LocalizedError {
        var errorDescription: String? { "A fingerprint is 24 letters and digits, like ABCD-EFGH-IJKL-MNOP-QRST-UVWX." }
    }

    /// Canonical grouped form, `nil` for empty input.
    static func parse(_ text: String) throws -> String? {
        let plain = text.uppercased().unicodeScalars.filter { !" -\t\n\r".unicodeScalars.contains($0) }
        if plain.isEmpty { return nil }
        guard plain.count == 24, plain.allSatisfy({ ("A"..."Z").contains($0) || ("2"..."7").contains($0) }) else {
            throw Invalid()
        }
        let chars = plain.map { Character($0) }
        return stride(from: 0, to: 24, by: 4).map { String(chars[$0..<$0 + 4]) }.joined(separator: "-")
    }

    /// First and last group, for badges.
    static func short(_ fingerprint: String) -> String {
        let groups = fingerprint.split(separator: "-")
        guard let first = groups.first, let last = groups.last, groups.count > 2 else { return fingerprint }
        return "\(first)…\(last)"
    }
}
