import AppKit
import SwiftUI

extension Color {
    /// Main text: dark charcoal in light mode (not true black), near-white in dark mode.
    static let skText = Color(nsColor: NSColor(name: "skText") { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? NSColor(srgbRed: 0xE5 / 255.0, green: 0xE7 / 255.0, blue: 0xEB / 255.0, alpha: 1)
            : NSColor(srgbRed: 0x2B / 255.0, green: 0x2F / 255.0, blue: 0x36 / 255.0, alpha: 1)
    })

    /// Smaller notes: a darker gray than the system's secondary text, so it's easy to read.
    static let skMuted = Color(nsColor: NSColor(name: "skMuted") { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? NSColor(srgbRed: 0xB6 / 255.0, green: 0xBC / 255.0, blue: 0xC6 / 255.0, alpha: 1)
            : NSColor(srgbRed: 0x4B / 255.0, green: 0x55 / 255.0, blue: 0x63 / 255.0, alpha: 1)
    })

    /// Track behind the Usage bars.
    static let skTrack = adaptive(light: 0xEEF0F3, dark: 0xFFFFFF, darkAlpha: 0.08)
    /// Bars for tool and model rows: one neutral color, so they don't compete with task colors.
    static let skSlate = adaptive(light: 0x64748B, dark: 0x94A3B8)

    /// One color per task type, matching the demo. Unknown types are gray.
    static func taskColor(_ label: String) -> Color {
        switch label {
        case "Search and read": return adaptive(light: 0x0EA5E9, dark: 0x38BDF8)
        case "Standard build": return adaptive(light: 0x10B981, dark: 0x34D399)
        case "Debug": return adaptive(light: 0xF59E0B, dark: 0xFBBF24)
        case "Plan or decide": return adaptive(light: 0x8B5CF6, dark: 0xA78BFA)
        case "Small edit": return adaptive(light: 0x0D9488, dark: 0x2DD4BF)
        case "Writing for people": return adaptive(light: 0xEC4899, dark: 0xF472B6)
        default: return skSlate
        }
    }

    private static func adaptive(light: UInt32, dark: UInt32, darkAlpha: CGFloat = 1) -> Color {
        func ns(_ hex: UInt32, _ alpha: CGFloat) -> NSColor {
            NSColor(
                srgbRed: CGFloat((hex >> 16) & 0xFF) / 255.0,
                green: CGFloat((hex >> 8) & 0xFF) / 255.0,
                blue: CGFloat(hex & 0xFF) / 255.0,
                alpha: alpha
            )
        }
        return Color(nsColor: NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? ns(dark, darkAlpha) : ns(light, 1)
        })
    }
}
