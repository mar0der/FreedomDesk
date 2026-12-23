import SwiftUI

/// Home screen: saved machines, quick connect, and this phone's own fingerprint.
struct LauncherView: View {
    /// What the editor sheet shows. A new machine may be prefilled.
    private struct Editing: Identifiable {
        let id = UUID()
        var machine: Machine
        var isNew: Bool
    }

    @EnvironmentObject private var model: AppModel
    @State private var editing: Editing?
    @State private var removing: Machine?
    @State private var quickAddress = ""

    /// Offered while the list is empty, like the desktop launcher does.
    private let suggestions = [("Mac mini", ""), ("the20th", "the20th"), ("the21th", "the21th")]

    var body: some View {
        VStack(spacing: 0) {
            header
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if let error = model.error { errorBanner(error) }
                    machineList
                    quickConnect
                    thisPhone
                }
                .padding(16)
                .frame(maxWidth: 640)
                .frame(maxWidth: .infinity)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .background(Theme.background.ignoresSafeArea())
        .foregroundStyle(Theme.text)
        .sheet(item: $editing) { e in
            MachineEditor(machine: e.machine, isNew: e.isNew) { model.save($0) }
        }
        .fullScreenCover(item: $model.connection) { connection in
            SessionView(connection: connection) { model.closeConnection() }
        }
        .confirmationDialog(
            "Remove “\(removing?.name ?? "")”?",
            isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
            titleVisibility: .visible, presenting: removing
        ) { machine in
            Button("Remove", role: .destructive) { model.remove(machine) }
        } message: { _ in
            Text("Its pinned key is forgotten too.")
        }
    }

    private var header: some View {
        HStack(spacing: 12) {
            Image("Logo")
                .resizable()
                .frame(width: 52, height: 52)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text("FreedomDesk").font(.title2.bold())
                Text("Your computers, anywhere").font(.footnote).opacity(0.9)
            }
            Spacer()
            Button {
                add()
            } label: {
                Label("Add machine", systemImage: "plus")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(Color(uiColor: UIColor(rgb: 0x1D4FD0)))
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .background(.white, in: Capsule())
            }
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(Theme.brand.ignoresSafeArea(edges: [.top, .horizontal]))
    }

    private func errorBanner(_ text: String) -> some View {
        HStack(alignment: .top) {
            Text(text).font(.subheadline)
            Spacer()
            Button {
                model.error = nil
            } label: {
                Image(systemName: "xmark")
            }
            .accessibilityLabel("Dismiss")
        }
        .foregroundStyle(Theme.bad)
        .padding(12)
        .background(Theme.bad.opacity(0.12), in: RoundedRectangle(cornerRadius: 10))
    }

    @ViewBuilder private var machineList: some View {
        if model.machines.isEmpty {
            Card {
                VStack(alignment: .leading, spacing: 10) {
                    Text("No machines yet").font(.headline)
                    Text("Add a computer that runs FreedomDesk, by its Tailscale name or IP address.")
                        .font(.subheadline)
                        .foregroundStyle(Theme.weak)
                    HStack {
                        ForEach(suggestions, id: \.0) { name, address in
                            Button(name) { add(name: name, address: address) }.buttonStyle(.bordered)
                        }
                    }
                }
            }
        }
        ForEach(model.machines) { machine in
            MachineCard(
                machine: machine,
                connect: { model.connect(to: machine) },
                edit: { editing = Editing(machine: machine, isNew: false) },
                remove: { removing = machine })
        }
    }

    private var quickConnect: some View {
        Card {
            VStack(alignment: .leading, spacing: 10) {
                Text("Quick Connect").font(.headline)
                HStack {
                    TextField("100.x.y.z or name[:port]", text: $quickAddress)
                        .textFieldStyle(.roundedBorder)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .submitLabel(.go)
                        .onSubmit(quick)
                    Button("Connect", action: quick)
                        .buttonStyle(PrimaryButtonStyle())
                        .disabled(quickAddress.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
    }

    private var thisPhone: some View {
        Card(stripe: Theme.accent) {
            VStack(alignment: .leading, spacing: 10) {
                Label("This device’s fingerprint", systemImage: "iphone").font(.headline)
                if let fingerprint = model.myFingerprint {
                    Text(fingerprint)
                        .font(.system(.subheadline, design: .monospaced).weight(.semibold))
                        .lineLimit(1)
                        .minimumScaleFactor(0.6)
                        .textSelection(.enabled)
                    Text("To connect without someone clicking Allow, run this on the computer:\nfreedomdesk authorize <fingerprint>")
                        .font(.footnote)
                        .foregroundStyle(Theme.weak)
                    HStack {
                        CopyButton(title: "Copy", text: fingerprint)
                        CopyButton(title: "Copy command", text: "freedomdesk authorize \(fingerprint) --label iphone")
                    }
                    .font(.subheadline)
                } else {
                    Text("Not available yet").foregroundStyle(Theme.weak)
                }
            }
        }
    }

    private func add(name: String = "", address: String = "") {
        editing = Editing(machine: Machine(name: name, address: address), isNew: true)
    }

    private func quick() { model.quickConnect(quickAddress) }
}

/// One saved machine. Tapping anywhere on it connects.
struct MachineCard: View {
    let machine: Machine
    let connect: () -> Void
    let edit: () -> Void
    let remove: () -> Void

    var body: some View {
        Card(stripe: machine.platform.color) {
            HStack(spacing: 12) {
                Button(action: connect) {
                    HStack(spacing: 12) {
                        PlatformTile(platform: machine.platform)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(machine.name).font(.headline).lineLimit(1)
                            Text(machine.address)
                                .font(.footnote)
                                .foregroundStyle(Theme.weak)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            HStack(spacing: 6) {
                                Badge(text: machine.platform.label, color: machine.platform.color)
                                if let fingerprint = machine.fingerprint {
                                    Badge(text: Fingerprint.short(fingerprint), symbol: "lock.fill", color: Theme.good)
                                } else {
                                    Badge(text: "Not verified", symbol: "lock.open", color: Theme.warn)
                                }
                            }
                        }
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint("Connects")
                Menu {
                    Button("Edit", systemImage: "pencil", action: edit)
                    Button("Remove", systemImage: "trash", role: .destructive, action: remove)
                } label: {
                    Image(systemName: "ellipsis.circle").font(.title3).frame(width: 44, height: 44)
                }
                .accessibilityLabel("More for \(machine.name)")
            }
        }
    }
}
