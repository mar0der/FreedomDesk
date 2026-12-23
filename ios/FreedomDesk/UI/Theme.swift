import SwiftUI
import UIKit

extension UIColor {
    convenience init(rgb: UInt32) {
        self.init(
            red: CGFloat(rgb >> 16 & 0xff) / 255, green: CGFloat(rgb >> 8 & 0xff) / 255,
            blue: CGFloat(rgb & 0xff) / 255, alpha: 1)
    }
}

/// FreedomDesk colors, the same values as theme.rs.
enum Theme {
    static func dynamic(light: UInt32, dark: UInt32) -> Color {
        Color(uiColor: UIColor { UIColor(rgb: $0.userInterfaceStyle == .dark ? dark : light) })
    }

    static let background = dynamic(light: 0xEFF4FC, dark: 0x10172A)
    static let card = dynamic(light: 0xFFFFFF, dark: 0x1B2540)
    static let border = dynamic(light: 0xCFDAEB, dark: 0x33415F)
    static let text = dynamic(light: 0x17213A, dark: 0xE9EEFA)
    static let weak = dynamic(light: 0x55617C, dark: 0xA5B2CE)
    static let accent = Color(uiColor: UIColor(rgb: 0x2563EB))
    static let good = dynamic(light: 0x107A46, dark: 0x4ADE93)
    static let warn = dynamic(light: 0x945300, dark: 0xFFC25C)
    static let bad = dynamic(light: 0xC01F3A, dark: 0xFF8095)

    static let brand = LinearGradient(
        colors: [0x0B8A84, 0x1769D2, 0x4A43DB].map { Color(uiColor: UIColor(rgb: $0)) },
        startPoint: .leading, endPoint: .trailing)
}

extension Platform {
    var color: Color { Theme.dynamic(light: lightRGB, dark: darkRGB) }
}

/// Small tinted pill.
struct Badge: View {
    let text: String
    var symbol: String?
    let color: Color

    var body: some View {
        HStack(spacing: 4) {
            if let symbol { Image(systemName: symbol) }
            Text(text)
        }
        .font(.caption2.weight(.semibold))
        .lineLimit(1)
        .foregroundStyle(color)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(color.opacity(0.13), in: Capsule())
        .overlay(Capsule().strokeBorder(color.opacity(0.45)))
    }
}

struct PlatformTile: View {
    let platform: Platform
    var size: CGFloat = 48

    var body: some View {
        Image(systemName: platform.symbol)
            .font(.system(size: size * 0.46))
            .foregroundStyle(platform.color)
            .frame(width: size, height: size)
            .background(platform.color.opacity(0.15), in: RoundedRectangle(cornerRadius: size * 0.24))
            .accessibilityHidden(true)
    }
}

/// Rounded card with a colored stripe down its left edge.
struct Card<Content: View>: View {
    var stripe: Color?
    @ViewBuilder var content: Content

    var body: some View {
        content
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.card)
            .overlay(alignment: .leading) {
                if let stripe { stripe.frame(width: 5) }
            }
            .clipShape(RoundedRectangle(cornerRadius: 14))
            .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Theme.border))
    }
}

/// The main action: filled with the accent color.
struct PrimaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(.semibold))
            .foregroundStyle(.white)
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(Theme.accent.opacity(configuration.isPressed ? 0.75 : 1), in: RoundedRectangle(cornerRadius: 10))
            .opacity(isEnabled ? 1 : 0.45)
    }
}

/// Copies text and says so for a moment.
struct CopyButton: View {
    let title: String
    let text: String
    @State private var copied = false

    var body: some View {
        Button {
            UIPasteboard.general.string = text
            copied = true
            Task {
                try? await Task.sleep(for: .seconds(1.5))
                copied = false
            }
        } label: {
            Label(copied ? "Copied" : title, systemImage: copied ? "checkmark" : "doc.on.doc")
        }
        .buttonStyle(.bordered)
    }
}
