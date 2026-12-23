import Foundation

/// A saved machine. Once `fingerprint` is set it is enforced on every connect.
struct Machine: Codable, Identifiable, Equatable {
    var id = UUID()
    var name: String
    var address: String
    var fingerprint: String?
    /// Picked by hand; `nil` = guess.
    var platformOverride: Platform?

    var platform: Platform { platformOverride ?? Platform.detect(name: name, address: address) }

    /// Validates and normalises user input.
    static func make(name: String, address: String, fingerprint: String, platform: Platform?) throws -> Machine {
        let address = address.trimmingCharacters(in: .whitespacesAndNewlines)
        _ = try HostAddress(address)
        let name = String(name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(64))
        return Machine(
            name: name.isEmpty ? address : name,
            address: address,
            fingerprint: try Fingerprint.parse(fingerprint),
            platformOverride: platform
        )
    }
}

/// Saved machines as a JSON file in the app container.
struct MachineFile {
    var url: URL

    static func standard() throws -> MachineFile {
        let dir = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        return MachineFile(url: dir.appendingPathComponent("machines.json"))
    }

    /// Empty if there is no file yet; throws if there is one that cannot be read.
    func load() throws -> [Machine] {
        guard FileManager.default.fileExists(atPath: url.path) else { return [] }
        return try JSONDecoder().decode([Machine].self, from: Data(contentsOf: url))
    }

    func save(_ machines: [Machine]) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        try encoder.encode(machines).write(to: url, options: .atomic)
    }
}
