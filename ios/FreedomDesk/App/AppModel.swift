import SwiftUI

/// Saved machines, this device's identity, and the one open connection.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var machines: [Machine] = []
    @Published private(set) var myFingerprint: String?
    @Published var error: String?
    @Published var connection: RemoteConnection?

    private var file: MachineFile?

    init() {
        do {
            let f = try MachineFile.standard()
            machines = try f.load()
            file = f
        } catch {
            // `file` stays nil: never overwrite a list that could not be read.
            self.error = "Saved machines could not be read and will not be changed: \(error.localizedDescription)"
        }
    }

    func becameActive() {
        // Not in init: iOS may start the app early, while the Keychain is still locked.
        guard myFingerprint == nil else { return }
        do {
            myFingerprint = try CoreIdentity.fingerprint(of: IdentityStore.loadOrCreate())
        } catch {
            self.error = error.localizedDescription
        }
    }

    func enteredBackground() { connection?.enteredBackground() }

    // MARK: machines

    /// Adds the machine, or replaces the one with the same id.
    func save(_ machine: Machine) {
        if let i = machines.firstIndex(where: { $0.id == machine.id }) {
            machines[i] = machine
        } else {
            machines.append(machine)
        }
        persist()
    }

    func remove(_ machine: Machine) {
        machines.removeAll { $0.id == machine.id }
        persist()
    }

    private func persist() {
        guard let file else { return }
        do {
            try file.save(machines)
        } catch {
            self.error = "Could not save the machines: \(error.localizedDescription)"
        }
    }

    // MARK: connecting

    func connect(to machine: Machine) {
        error = nil
        // Trusting a key pins it on the saved machine; a quick connect becomes a saved machine.
        connection = RemoteConnection(machine: machine) { [weak self] pinned in self?.save(pinned) }
    }

    func quickConnect(_ address: String) {
        do {
            let new = try Machine.make(name: "", address: address, fingerprint: "", platform: nil)
            let target = try HostAddress(new.address)
            let known = machines.first { saved in
                guard let a = try? HostAddress(saved.address) else { return false }
                return a.host.lowercased() == target.host.lowercased() && a.port == target.port
            }
            connect(to: known ?? new)
        } catch {
            self.error = error.localizedDescription
        }
    }

    func closeConnection() {
        connection?.disconnect()
        connection = nil
    }
}
