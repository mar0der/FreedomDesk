import Foundation
import Security

/// This device's private key, in the Keychain only: readable while unlocked, never synced or
/// restored to another device.
enum IdentityStore {
    private static let base: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: "com.petarpetkov.freedomdesk.viewer",
        kSecAttrAccount as String: "device-identity",
    ]

    struct KeychainError: LocalizedError {
        var status: OSStatus
        var errorDescription: String? {
            let text = SecCopyErrorMessageString(status, nil) as String? ?? "unknown error"
            return "Keychain: \(text) (\(status))"
        }
    }

    /// A new key is made only if the Keychain says there is none. Any other error is reported:
    /// replacing the key would lock this phone out of every host that authorised it.
    static func loadOrCreate() throws -> String {
        if let existing = try load() { return existing }
        let fresh = try CoreIdentity.generate()
        var item = base
        item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        item[kSecValueData as String] = Data(fresh.utf8)
        let status = SecItemAdd(item as CFDictionary, nil)
        if status == errSecDuplicateItem, let existing = try load() { return existing }
        guard status == errSecSuccess else { throw KeychainError(status: status) }
        return fresh
    }

    private static func load() throws -> String? {
        var query = base
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &out)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw KeychainError(status: status) }
        guard let data = out as? Data, let text = String(data: data, encoding: .utf8) else {
            throw KeychainError(status: errSecDecode)
        }
        return text
    }
}
