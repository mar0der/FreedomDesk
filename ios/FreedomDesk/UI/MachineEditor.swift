import SwiftUI

/// Add or edit a machine. Nothing changes until Save.
struct MachineEditor: View {
    private let id: UUID
    private let isNew: Bool
    private let save: (Machine) -> Void
    private let hadKey: Bool

    @Environment(\.dismiss) private var dismiss
    @State private var name: String
    @State private var address: String
    @State private var fingerprint: String
    @State private var platform: Platform?
    @State private var error: String?

    init(machine: Machine, isNew: Bool, save: @escaping (Machine) -> Void) {
        id = machine.id
        self.isNew = isNew
        self.save = save
        hadKey = machine.fingerprint != nil
        _name = State(initialValue: machine.name)
        _address = State(initialValue: machine.address)
        _fingerprint = State(initialValue: machine.fingerprint ?? "")
        _platform = State(initialValue: machine.platformOverride)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $name)
                    TextField("Address: 100.x.y.z or name[:port]", text: $address)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    Picker("Computer", selection: $platform) {
                        Text("Auto (\(Platform.detect(name: name, address: address).label))").tag(Platform?.none)
                        ForEach(Platform.allCases) { p in
                            Text(p.label).tag(Platform?.some(p))
                        }
                    }
                }
                Section {
                    TextField("XXXX-XXXX-XXXX-XXXX-XXXX-XXXX", text: $fingerprint)
                        .font(.system(.footnote, design: .monospaced))
                        .textInputAutocapitalization(.characters)
                        .autocorrectionDisabled()
                    if hadKey, !fingerprint.isEmpty {
                        Button("Forget the pinned key", role: .destructive) { fingerprint = "" }
                    }
                } header: {
                    Text("Host fingerprint")
                } footer: {
                    Text(
                        hadKey
                            ? "Forget it only if FreedomDesk was really reinstalled on that computer. You will be asked to compare the new fingerprint."
                            : "Optional. Run “freedomdesk id” on the computer to see it. If you leave it empty, you compare it on the first connection.")
                }
                if let error {
                    Section { Text(error).foregroundStyle(Theme.bad) }
                }
            }
            .navigationTitle(isNew ? "Add machine" : "Edit machine")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save", action: commit)
                }
            }
        }
    }

    private func commit() {
        do {
            var machine = try Machine.make(name: name, address: address, fingerprint: fingerprint, platform: platform)
            machine.id = id
            save(machine)
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }
}
