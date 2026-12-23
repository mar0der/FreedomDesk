import SwiftUI

/// Full-screen session: the remote screen, a small toolbar, and whatever needs asking or telling.
struct SessionView: View {
    @ObservedObject var connection: RemoteConnection
    let close: () -> Void

    @AppStorage("toolbarAtTop") private var toolbarAtTop = false
    @State private var expanded = true

    private var live: Bool { connection.phase == .live }

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            RemoteScreen(view: connection.screen)
                .ignoresSafeArea()
                .opacity(live ? 1 : 0.35)
                .allowsHitTesting(live)
                .accessibilityLabel("Remote screen")
            if live {
                controls
            } else {
                panel
                    .padding(24)
                    .frame(maxWidth: 460)
            }
        }
        .statusBarHidden()
        .persistentSystemOverlays(.hidden)
        // A drag that starts at the edge belongs to the remote screen first.
        .defersSystemGestures(on: .all)
        .tint(Theme.accent)
    }

    // MARK: live

    private var controls: some View {
        VStack(spacing: 0) {
            // The key bar needs the bottom edge while the keyboard is up.
            if toolbarAtTop || connection.keyboardShown {
                toolBar.padding(.top, 4)
                Spacer(minLength: 0)
            } else {
                if expanded { status.padding(.top, 4) }
                Spacer(minLength: 0)
                toolBar.padding(.bottom, 4)
            }
            if connection.keyboardShown { keyBar }
        }
    }

    private var status: some View {
        TimelineView(.periodic(from: .now, by: 1)) { _ in
            HStack(spacing: 6) {
                Circle().fill(.green).frame(width: 7, height: 7)
                Text(connection.machine.name).lineLimit(1)
                if let rtt = connection.rttText { Text(rtt).monospacedDigit().opacity(0.7) }
                if connection.viewOnly { Text("View only").bold().foregroundStyle(.yellow) }
            }
            .font(.caption)
            .foregroundStyle(.white)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
            .background(.black.opacity(0.55), in: Capsule())
        }
        .allowsHitTesting(false)
    }

    private var toolBar: some View {
        HStack(spacing: 0) {
            ToolButton(
                symbol: expanded ? "chevron.right.2" : "slider.horizontal.3",
                label: expanded ? "Hide toolbar" : "Show toolbar"
            ) {
                withAnimation(.snappy) { expanded.toggle() }
            }
            if expanded {
                ToolButton(symbol: "cursorarrow.click.2", label: "Next tap is a right click", on: connection.rightOnce) {
                    connection.toggleRightOnce()
                }
                ToolButton(symbol: "hand.draw", label: "Drag moves the view", on: connection.panMode) {
                    connection.panMode.toggle()
                }
                ToolButton(symbol: "keyboard", label: "Keyboard", on: connection.keyboardShown) {
                    connection.toggleKeyboard()
                }
                ToolButton(symbol: "escape", label: "Escape") { connection.tapKey(Keysym.escape) }
                ToolButton(symbol: "return", label: "Enter") { connection.tapKey(Keysym.enter) }
                ToolButton(
                    symbol: connection.zoomed ? "arrow.down.right.and.arrow.up.left" : "plus.magnifyingglass",
                    label: connection.zoomed ? "Show whole screen" : "Zoom in"
                ) {
                    connection.screen.toggleZoom()
                }
                ToolButton(symbol: "xmark", label: "Disconnect", color: .red, action: close)
            }
        }
        .padding(.horizontal, 4)
        .background(.black.opacity(0.7), in: Capsule())
        .overlay(Capsule().strokeBorder(.white.opacity(0.25)))
        // Drag the bar to the other edge when it covers something.
        .simultaneousGesture(
            DragGesture(minimumDistance: 20).onEnded { g in
                guard abs(g.translation.height) > 40 else { return }
                withAnimation(.snappy) { toolbarAtTop = g.translation.height < 0 }
            }
        )
    }

    private var keyBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(Modifier.allCases) { m in
                    KeyCap(label: m.label, on: connection.modifiers.contains(m)) { connection.toggle(m) }
                }
                KeyCap(label: "Tab") { connection.tapKey(Keysym.tab) }
                KeyCap(label: "Esc") { connection.tapKey(Keysym.escape) }
                KeyCap(label: "←") { connection.tapKey(Keysym.left) }
                KeyCap(label: "↑") { connection.tapKey(Keysym.up) }
                KeyCap(label: "↓") { connection.tapKey(Keysym.down) }
                KeyCap(label: "→") { connection.tapKey(Keysym.right) }
            }
            .padding(.horizontal, 8)
        }
        .frame(height: RemoteScreenView.keyBarHeight)
        .background(.black.opacity(0.85))
    }

    // MARK: not live

    @ViewBuilder private var panel: some View {
        switch connection.phase {
        case .live: EmptyView()
        case .connecting:
            Card(stripe: connection.machine.platform.color) {
                VStack(spacing: 14) {
                    heading
                    ProgressView()
                    Text("Connecting… If the computer asks for permission, allow it there.")
                        .font(.subheadline)
                        .foregroundStyle(Theme.weak)
                        .multilineTextAlignment(.center)
                    Button("Cancel", action: close).buttonStyle(.bordered)
                }
                .frame(maxWidth: .infinity)
            }
        case .confirmTrust(let fingerprint):
            Card(stripe: Theme.warn) {
                VStack(alignment: .leading, spacing: 12) {
                    Text("New machine: check its fingerprint").font(.headline)
                    Text("First connection to \(connection.machine.address). It identifies itself as:").font(.subheadline)
                    fingerprintText(fingerprint)
                    Text("Compare it with “freedomdesk id” on that computer. Only continue if they are identical.")
                        .font(.subheadline)
                        .foregroundStyle(Theme.warn)
                    HStack {
                        Button("They match, trust") { connection.answerTrust(true) }.buttonStyle(PrimaryButtonStyle())
                        Spacer()
                        Button("Cancel") {
                            connection.answerTrust(false)
                            close()
                        }
                        .buttonStyle(.bordered)
                    }
                }
            }
        case .keyMismatch(let detail):
            Card(stripe: Theme.bad) {
                VStack(alignment: .leading, spacing: 12) {
                    Label("The host key does not match", systemImage: "exclamationmark.shield.fill")
                        .font(.headline)
                        .foregroundStyle(Theme.bad)
                    Text("This is not the computer you trusted before, or FreedomDesk was reinstalled on it. It could be an attack. Nothing was sent to it.")
                        .font(.subheadline)
                    Text(detail).font(.system(.caption, design: .monospaced)).foregroundStyle(Theme.weak)
                    Text("If you are sure it was reinstalled, edit the machine and forget its pinned key.")
                        .font(.footnote)
                        .foregroundStyle(Theme.weak)
                    Button("Close", action: close).buttonStyle(PrimaryButtonStyle())
                }
            }
        case .ended(let reason):
            Card(stripe: connection.machine.platform.color) {
                VStack(spacing: 14) {
                    heading
                    Text(reason).font(.subheadline).multilineTextAlignment(.center)
                    HStack(spacing: 12) {
                        Button("Close", action: close).buttonStyle(.bordered)
                        Button("Reconnect") { connection.connect() }.buttonStyle(PrimaryButtonStyle())
                    }
                }
                .frame(maxWidth: .infinity)
            }
        }
    }

    private var heading: some View {
        HStack(spacing: 12) {
            PlatformTile(platform: connection.machine.platform, size: 40)
            VStack(alignment: .leading) {
                Text(connection.machine.name).font(.headline).lineLimit(1)
                Text(connection.machine.address).font(.footnote).foregroundStyle(Theme.weak).lineLimit(1)
            }
        }
    }

    /// Two short rows are easier to compare than one long one.
    private func fingerprintText(_ fingerprint: String) -> some View {
        let groups = fingerprint.split(separator: "-").map(String.init)
        let rows = [groups.prefix(3), groups.dropFirst(3)].map { $0.joined(separator: "-") }
        return Text(rows.joined(separator: "\n"))
            .font(.system(.title3, design: .monospaced).bold())
            .frame(maxWidth: .infinity)
            .padding(10)
            .background(Theme.background, in: RoundedRectangle(cornerRadius: 8))
    }
}

private struct ToolButton: View {
    let symbol: String
    let label: String
    var on = false
    var color = Color.white
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 17, weight: .medium))
                .foregroundStyle(color)
                .frame(width: 42, height: 42)
                .background(on ? Theme.accent : Color.clear, in: Circle())
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

private struct KeyCap: View {
    let label: String
    var on = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(label)
                .font(.subheadline.weight(.medium))
                .foregroundStyle(.white)
                .padding(.horizontal, 10)
                .frame(minWidth: 40, minHeight: 38)
                .background(on ? Theme.accent : Color.white.opacity(0.18), in: RoundedRectangle(cornerRadius: 8))
        }
        .buttonStyle(.plain)
    }
}
