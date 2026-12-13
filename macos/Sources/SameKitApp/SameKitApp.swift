import AppKit
import SwiftUI

@main
struct SameKitMenuBarApp: App {
    @StateObject private var appState = AppState()

    var body: some Scene {
        MenuBarExtra {
            PopoverView(appState: appState)
        } label: {
            Image(nsImage: SameKitMenuIcon.image(
                hasAttention: appState.attentionCount > 0,
                hasSuggestion: !appState.visibleSuggestions.isEmpty
            ))
                .accessibilityLabel("SameKit")
        }
        .menuBarExtraStyle(.window)
    }
}

private enum SameKitMenuIcon {
    private static let normalIcon: NSImage = renderIcon(badge: nil)
    // Orange: something needs attention. Red: a suggestion to save on your AI plan.
    private static let attentionIcon: NSImage = renderIcon(
        badge: NSColor(srgbRed: 249.0 / 255.0, green: 115.0 / 255.0, blue: 22.0 / 255.0, alpha: 1.0)
    )
    private static let suggestionIcon: NSImage = renderIcon(
        badge: NSColor(srgbRed: 239.0 / 255.0, green: 68.0 / 255.0, blue: 68.0 / 255.0, alpha: 1.0)
    )

    static func image(hasAttention: Bool, hasSuggestion: Bool) -> NSImage {
        if hasAttention { return attentionIcon }
        return hasSuggestion ? suggestionIcon : normalIcon
    }

    private static func renderIcon(badge: NSColor?) -> NSImage {
        let size = NSSize(width: 18, height: 18)
        let img = NSImage(size: size, flipped: true) { rect in
            let s = rect.width / 32.0

            // Dark rounded tile matching favicon.svg (#0D111A)
            let tileRect = NSRect(x: 0, y: 0, width: 32 * s, height: 32 * s)
            let tilePath = NSBezierPath(roundedRect: tileRect, xRadius: 8 * s, yRadius: 8 * s)
            NSColor(srgbRed: 13.0 / 255.0, green: 17.0 / 255.0, blue: 26.0 / 255.0, alpha: 1.0).setFill()
            tilePath.fill()

            // Subtle slate border matching favicon.svg
            let borderRect = NSRect(x: 0.75 * s, y: 0.75 * s, width: 30.5 * s, height: 30.5 * s)
            let borderPath = NSBezierPath(roundedRect: borderRect, xRadius: 7.25 * s, yRadius: 7.25 * s)
            borderPath.lineWidth = 1.5 * s
            NSColor(srgbRed: 148.0 / 255.0, green: 163.0 / 255.0, blue: 184.0 / 255.0, alpha: 0.35).setStroke()
            borderPath.stroke()

            // Bar 1: Work (Yellow #FBBF24)
            let bar1 = NSBezierPath(
                roundedRect: NSRect(x: 6 * s, y: 7 * s, width: 14 * s, height: 5 * s),
                xRadius: 1.5 * s,
                yRadius: 1.5 * s
            )
            NSColor(srgbRed: 251.0 / 255.0, green: 191.0 / 255.0, blue: 36.0 / 255.0, alpha: 1.0).setFill()
            bar1.fill()

            // Bar 2: Shared (Green #34D399)
            let bar2 = NSBezierPath(
                roundedRect: NSRect(x: 12 * s, y: 13.5 * s, width: 14 * s, height: 5 * s),
                xRadius: 1.5 * s,
                yRadius: 1.5 * s
            )
            NSColor(srgbRed: 52.0 / 255.0, green: 211.0 / 255.0, blue: 153.0 / 255.0, alpha: 1.0).setFill()
            bar2.fill()

            // Bar 3: Personal (Purple #A78BFA)
            let bar3 = NSBezierPath(
                roundedRect: NSRect(x: 6 * s, y: 20 * s, width: 14 * s, height: 5 * s),
                xRadius: 1.5 * s,
                yRadius: 1.5 * s
            )
            NSColor(srgbRed: 167.0 / 255.0, green: 139.0 / 255.0, blue: 250.0 / 255.0, alpha: 1.0).setFill()
            bar3.fill()

            if let badge {
                // Big enough to notice at menu bar size (about 7 points across).
                let badgeSize = 13.0 * s
                let badgeRect = NSRect(x: 19.0 * s, y: 0.0, width: badgeSize, height: badgeSize)
                let ringRect = badgeRect.insetBy(dx: -1.5 * s, dy: -1.5 * s)
                NSColor(srgbRed: 13.0 / 255.0, green: 17.0 / 255.0, blue: 26.0 / 255.0, alpha: 1.0).setFill()
                NSBezierPath(ovalIn: ringRect).fill()
                badge.setFill()
                NSBezierPath(ovalIn: badgeRect).fill()
            }

            return true
        }
        img.isTemplate = false
        return img
    }
}
