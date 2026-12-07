import SwiftUI

@main
struct SameKitMenuBarApp: App {
    @StateObject private var appState = AppState()

    var body: some Scene {
        MenuBarExtra {
            PopoverView(appState: appState)
        } label: {
            Label("SameKit", systemImage: appState.menuBarSymbol)
        }
        .menuBarExtraStyle(.window)
    }
}
