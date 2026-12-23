import XCTest
@testable import FreedomDesk

final class ModelTests: XCTestCase {
    func testAddresses() throws {
        func parse(_ s: String) throws -> String {
            let a = try HostAddress(s)
            return "\(a.host)|\(a.port)"
        }
        XCTAssertEqual(try parse(" the20th "), "the20th|47801")
        XCTAssertEqual(try parse("100.1.2.3:5000"), "100.1.2.3|5000")
        XCTAssertEqual(try parse("fd7a::1"), "fd7a::1|47801")
        XCTAssertEqual(try parse("[fd7a::1]:99"), "fd7a::1|99")
        XCTAssertEqual(try parse("[fd7a::1]"), "fd7a::1|47801")
        for bad in ["", "a b", "host:", "host:0", "host:70000", "host:x", ":80", "[::1", "[::1]x", "relay://a@wss://b", "http://x"] {
            XCTAssertThrowsError(try HostAddress(bad), bad)
        }
    }

    func testFingerprints() throws {
        let canonical = "KESU-YEXL-QNSK-VV6G-UHNQ-RAHY"
        XCTAssertEqual(try Fingerprint.parse("kesuyexlqnskvv6guhnqrahy"), canonical)
        XCTAssertEqual(try Fingerprint.parse(" KESU YEXL-QNSK VV6G UHNQ RAHY\n"), canonical)
        XCTAssertNil(try Fingerprint.parse(" - "))
        XCTAssertEqual(Fingerprint.short(canonical), "KESU…RAHY")
        for bad in ["KESU", "KESUYEXLQNSKVV6GUHNQRAH1", "KESUYEXLQNSKVV6GUHNQRAHYA", "KESUYEXLQNSKVV6GUHNQRAHЖ"] {
            XCTAssertThrowsError(try Fingerprint.parse(bad), bad)
        }
    }

    func testPlatformGuess() {
        let cases: [(String, Platform)] = [
            ("Mac mini", .macMini), ("Petar's Mac-mini.local", .macMini), ("M4mini", .macMini), ("MacBook Air", .mac),
            ("the20th", .linux), ("ubuntu-mini", .linux), ("win11", .windows), ("windowsmini", .windows),
            ("gemini", .other), ("administrator", .other), ("winston", .other), ("Mum's laptop", .other),
        ]
        for (name, want) in cases {
            XCTAssertEqual(Platform.detect(name: name, address: "100.1.2.3"), want, name)
        }
        XCTAssertEqual(Platform.detect(name: "Office", address: "mac-mini.ts.net:47801"), .macMini)
    }

    func testMachineFile() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = MachineFile(url: dir.appendingPathComponent("m.json"))
        XCTAssertEqual(try file.load(), [])
        let m = try Machine.make(name: "", address: "the20th", fingerprint: "kesuyexlqnskvv6guhnqrahy", platform: .windows)
        XCTAssertEqual(m.name, "the20th")
        XCTAssertEqual(m.platform, .windows)
        try file.save([m])
        XCTAssertEqual(try file.load(), [m])
        try Data("junk".utf8).write(to: file.url)
        XCTAssertThrowsError(try file.load())
    }

    func testTyping() {
        XCTAssertEqual(KeyPlan.type("aЖ"), [.text("a"), .text("Ж")])
        XCTAssertEqual(KeyPlan.type("\r\n"), [.key(Keysym.enter, down: true), .key(Keysym.enter, down: false)])
        XCTAssertEqual(KeyPlan.type("\u{7}"), [])
        // Ctrl+C, then plain text again.
        XCTAssertEqual(
            KeyPlan.type("Cd", modifiers: [.control]),
            [.key(0xffe3, down: true), .key(0x63, down: true), .key(0x63, down: false), .key(0xffe3, down: false), .text("d")])
        XCTAssertEqual(Keysym.forScalar("é"), 0xe9)
        XCTAssertEqual(Keysym.forScalar("Ж"), 0x0100_0416)
    }

    func testFailureTexts() {
        let mismatch = "HOST KEY MISMATCH: expected A, host presented B. Refusing to connect."
        XCTAssertEqual(ConnectFailure(coreMessage: mismatch), .keyMismatch(mismatch))
        XCTAssertEqual(ConnectFailure(coreMessage: "host denied the session: no"), .other("Host denied the session: no"))
        XCTAssertEqual(ConnectFailure(coreMessage: "something new"), .other("something new"))
    }
}
