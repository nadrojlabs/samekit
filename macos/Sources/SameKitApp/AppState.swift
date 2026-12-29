import AppKit
import Foundation
import ServiceManagement
import UserNotifications

@MainActor
final class AppState: ObservableObject {
    @Published var status: StatusReport?
    @Published var ghAuth: GhAuthInfo?
    @Published var isSyncing = false
    @Published var isConnectingGit = false
    @Published var promptConnectGit = false
    @Published var isInitialized = true
    @Published var errorMessage: String?
    @Published var lastActionNote: String?
    @Published var autoSyncEnabled: Bool {
        didSet {
            UserDefaults.standard.set(autoSyncEnabled, forKey: "samekit.autoSync")
            if autoSyncEnabled {
                startBackgroundWatcher()
            } else {
                bridge.stopWatcher()
            }
        }
    }
    @Published var launchAtLogin = false
    @Published var handoffWarnings: [HandoffWarning] = []
    @Published var handoffSessions: [HandoffSession] = []
    /// Harnesses handoffs read from (`samekit harness handoff`). Empty means all of them.
    @Published var handoffHarnesses: [String] = []
    @Published var isLoadingHandoffs = false
    /// The session a handoff is being written for, while it runs.
    @Published var handoffInProgress: String?
    /// The last handoff copied, for the confirmation banner.
    @Published var lastHandoff: HandoffConfirmation?
    /// The session whose button shows "Copied ✓" for a few seconds.
    @Published var recentlyCopied: String?
    /// A newer release than this app, from the regular update checks.
    @Published var availableUpdate: AvailableUpdate?
    @Published var isUpdating = false
    /// Live suggestions from `samekit optimize --live`, dismissed ones included.
    @Published var optimizeSuggestions: [OptimizeSuggestion] = []
    /// Projects with Autopilot on.
    @Published var autopilotProjects: [AutopilotProject] = []
    /// Shown in the Usage tab before Autopilot is turned on for a project.
    @Published var autopilotPreview: AutopilotPreview?
    @Published var isLoadingAutopilot = false
    /// A short note on a row just turned off, shown for a few seconds.
    @Published var autopilotNotice: (project: String, text: String)?
    @Published var dismissedSuggestions: Set<String> =
        Set(UserDefaults.standard.stringArray(forKey: "samekit.optimizeDismissed") ?? [])
    /// When each live suggestion first appeared, in Unix seconds, by dismiss key.
    @Published var suggestionFirstSeen: [String: Double] =
        UserDefaults.standard.dictionary(forKey: "samekit.optimizeFirstSeen") as? [String: Double] ?? [:]
    @Published var usageReport: UsageReport?
    @Published var usageDays = 30
    @Published var isLoadingUsage = false
    @Published var optimizeNotify: Bool {
        didSet { UserDefaults.standard.set(optimizeNotify, forKey: "samekit.optimizeNotify") }
    }

    /// Harnesses with a session reader, in menu order.
    static let handoffHarnessOptions: [(id: String, name: String)] = [
        ("claude", "Claude Code"),
        ("antigravity", "Antigravity"),
        ("codex", "Codex CLI"),
        ("cursor", "Grok Build")
    ]

    private let bridge = EngineBridge()
    private var warningTimer: Timer?
    private var updateTimer: Timer?
    private var updateSchedule = UpdateSchedule()
    private var isCheckingForUpdate = false

    init() {
        let saved = UserDefaults.standard.object(forKey: "samekit.autoSync") as? Bool
        self.autoSyncEnabled = saved ?? true
        self.optimizeNotify = UserDefaults.standard.object(forKey: "samekit.optimizeNotify") as? Bool ?? true
        if Bundle.main.bundleIdentifier != nil {
            OptimizeNotifications.shared.register()
        }
        refreshLaunchAtLoginState()
        Task {
            await refreshStatus()
            if self.autoSyncEnabled && self.isInitialized {
                self.startBackgroundWatcher()
            }
            await self.refreshHandoffWarnings()
            await self.refreshSuggestions()
            await self.checkForUpdate()
        }
        updateTimer = Timer.scheduledTimer(withTimeInterval: UpdateSchedule.tick, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                await self?.checkForUpdate()
            }
        }
        updateTimer?.tolerance = 60
        NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                try? await Task.sleep(for: .seconds(UpdateSchedule.wakeDelay))
                await self?.checkForUpdate()
            }
        }
        // Stop the background watch when the app quits, so it doesn't outlive the app.
        // (`samekit watch` also exits by itself once the app is gone, for force quits.)
        NotificationCenter.default.addObserver(
            forName: NSApplication.willTerminateNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.bridge.stopWatcher()
            }
        }
        // Harness logs change without a sync event, so warnings are checked on their own timer.
        warningTimer = Timer.scheduledTimer(withTimeInterval: 120, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                await self?.refreshHandoffWarnings()
                await self?.refreshSuggestions()
            }
        }
    }

    deinit {
        bridge.stopWatcher()
    }

    var attentionCount: Int {
        let sync = status.map {
            $0.conflicts.count + $0.missingSecrets.count + $0.oauthReminders.count
        } ?? 0
        return sync + handoffWarnings.count
    }

    /// Suggestions not dismissed for the work they were made for, newest first.
    var visibleSuggestions: [OptimizeSuggestion] {
        optimizeSuggestions
            .filter { !dismissedSuggestions.contains($0.dismissKey) }
            .sorted { a, b in
                (suggestionFirstSeen[a.dismissKey] ?? 0, a.modified, a.id)
                    > (suggestionFirstSeen[b.dismissKey] ?? 0, b.modified, b.id)
            }
    }

    var menuBarSymbol: String {
        if isSyncing {
            return "arrow.triangle.2.circlepath.circle.fill"
        }
        if let status, !status.conflicts.isEmpty || !status.missingSecrets.isEmpty {
            return "exclamationmark.triangle.fill"
        }
        if let status, !status.oauthReminders.isEmpty {
            return "person.badge.key.fill"
        }
        return "square.stack.3d.up.fill"
    }

    var primaryLocalProfile: String {
        guard let status else { return "personal" }
        if let activeNonShared = status.activeProfiles.first(where: { $0 != "shared" }) {
            return activeNonShared
        }
        if status.defaultProfile != "shared" {
            return status.defaultProfile
        }
        return "personal"
    }

    var libraryRows: [LibraryItemRow] {
        guard let status else { return [] }
        var rows: [LibraryItemRow] = []
        for profile in status.profiles {
            for s in profile.skills {
                rows.append(LibraryItemRow(kind: "skill", name: s, profile: profile.name))
            }
            for r in profile.rules {
                rows.append(LibraryItemRow(kind: "rule", name: r, profile: profile.name))
            }
            for m in profile.mcps {
                rows.append(LibraryItemRow(kind: "mcp", name: m, profile: profile.name))
            }
        }
        return rows.sorted { lhs, rhs in
            if lhs.profile != rhs.profile {
                return lhs.profile < rhs.profile
            }
            if lhs.kind != rhs.kind {
                return lhs.kind < rhs.kind
            }
            return lhs.name < rhs.name
        }
    }

    func refreshStatus() async {
        do {
            let report: StatusReport = try await bridge.runJSON(["status"])
            self.status = report
            self.isInitialized = true
            self.errorMessage = nil
            if report.gitRemote == nil || report.gitRemote?.isEmpty == true {
                await refreshGhAuth()
            } else {
                self.promptConnectGit = false
            }
        } catch {
            let msg = error.localizedDescription
            if msg.contains("not initialized") {
                self.isInitialized = false
                self.status = nil
                self.errorMessage = nil
            } else {
                self.errorMessage = msg
            }
        }
    }

    func refreshGhAuth() async {
        do {
            let auth: GhAuthInfo = try await bridge.runJSON(["connect", "--check"])
            self.ghAuth = auth
        } catch {
            self.ghAuth = nil
        }
    }

    func connectWithGitHub() async {
        guard !isConnectingGit else { return }
        isConnectingGit = true
        defer { isConnectingGit = false }
        do {
            let report: ConnectReport = try await bridge.runJSON(["connect"])
            self.errorMessage = nil
            self.promptConnectGit = false
            if !report.autoEnabledGitProfiles.isEmpty {
                let extra = report.autoEnabledGitProfiles.joined(separator: ", ")
                self.lastActionNote = "Connected! Synced shared + \(extra) via Git"
            } else if report.createdRepo {
                self.lastActionNote = "Created private repo and synced shared"
            } else {
                self.lastActionNote = "Connected to existing private repo"
            }
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func connectWithCustomURL(_ remoteURL: String) async {
        let trimmed = remoteURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !isConnectingGit else { return }
        isConnectingGit = true
        defer { isConnectingGit = false }
        do {
            let report: ConnectReport = try await bridge.runJSON(["connect", "--remote", trimmed])
            self.errorMessage = nil
            self.promptConnectGit = false
            if !report.autoEnabledGitProfiles.isEmpty {
                let extra = report.autoEnabledGitProfiles.joined(separator: ", ")
                self.lastActionNote = "Connected! Auto-enabled Git for \(extra)"
            } else {
                self.lastActionNote = "Connected to private Git repo"
            }
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func openGitHubLoginInTerminal() {
        NSApp.keyWindow?.orderOut(nil)
        openTerminalCommand("mkdir -p \"$HOME/.samekit/gh-auth\" && chmod 700 \"$HOME/.samekit/gh-auth\" && GH_CONFIG_DIR=\"$HOME/.samekit/gh-auth\" gh auth login --hostname github.com --git-protocol https --web")
        self.lastActionNote = "Opened isolated GitHub.com login (won't touch work gh)"
    }

    func disconnectGit(logout: Bool) async {
        do {
            var args = ["disconnect"]
            if logout {
                args.append("--logout")
            }
            _ = try await bridge.runRaw(args)
            self.promptConnectGit = true
            self.errorMessage = nil
            self.lastActionNote = logout
                ? "Disconnected Git and cleared SameKit GitHub login"
                : "Disconnected Git remote"
            await refreshStatus()
            await refreshGhAuth()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func initializeDefaultSetup(remote: String, profiles: String, defaultProfile: String) async {
        isSyncing = true
        defer { isSyncing = false }
        var args = [
            "init",
            "--profiles", profiles,
            "--default-profile", defaultProfile
        ]
        let trimmedRemote = remote.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedRemote.isEmpty {
            args.append(contentsOf: ["--remote", trimmedRemote])
        }
        do {
            _ = try await bridge.runRaw(args)
            self.isInitialized = true
            self.errorMessage = nil
            if trimmedRemote.isEmpty {
                self.promptConnectGit = true
                self.lastActionNote = "Initialized! Connect Git below to sync across Macs."
            } else {
                self.lastActionNote = "Initialized SameKit"
            }
            await refreshStatus()
            if trimmedRemote.isEmpty {
                await refreshGhAuth()
            }
            if autoSyncEnabled {
                startBackgroundWatcher()
            }
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func syncNow() async {
        guard !isSyncing else { return }
        isSyncing = true
        defer { isSyncing = false }
        do {
            let report: SyncReport = try await bridge.runJSON(["sync"])
            self.errorMessage = nil
            if !report.conflicts.isEmpty {
                self.lastActionNote = "\(report.conflicts.count) conflict(s) need review"
            } else if report.actions.isEmpty {
                self.lastActionNote = "Everything is up to date"
            } else {
                self.lastActionNote = "Synced \(report.actions.count) change(s)"
            }
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func toggleProfile(_ profileName: String) async {
        guard let status else { return }
        var next = status.activeProfiles
        if let idx = next.firstIndex(of: profileName) {
            if next.count == 1 {
                self.errorMessage = "At least one profile must stay active."
                return
            }
            next.remove(at: idx)
        } else {
            next.append(profileName)
        }
        do {
            _ = try await bridge.runRaw(["profile", "set"] + next)
            await syncNow()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func setDefaultProfile(_ profileName: String) async {
        do {
            _ = try await bridge.runRaw(["profile", "default", profileName])
            self.lastActionNote = "New items default to '\(profileName)'"
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func setProfileMode(_ profileName: String, localOnly: Bool) async {
        let mode = localOnly ? "local" : "git"
        do {
            _ = try await bridge.runRaw(["profile", "mode", profileName, mode])
            self.lastActionNote = localOnly
                ? "'\(profileName)' is now local to this Mac only"
                : "'\(profileName)' now syncs via Git across Macs"
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func toggleHarness(_ harnessId: String) async {
        guard let status else { return }
        var next = status.harnesses.filter { $0.enabled }.map { $0.harness }
        if let idx = next.firstIndex(of: harnessId) {
            if next.count == 1 {
                self.errorMessage = "At least one harness must stay enabled."
                return
            }
            next.remove(at: idx)
        } else {
            next.append(harnessId)
        }
        do {
            _ = try await bridge.runRaw(["harness", "set"] + next)
            self.lastActionNote = "Updated enabled harnesses"
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func moveItem(_ itemKey: String, to targetProfile: String) async {
        do {
            _ = try await bridge.runRaw(["move", itemKey, targetProfile])
            let hasRemote = !(status?.gitRemote ?? "").isEmpty
            if targetProfile == "shared" && !hasRemote {
                self.promptConnectGit = true
                self.lastActionNote = "Moved to shared. Connect Git below to sync across Macs."
            } else {
                self.lastActionNote = "Moved \(itemKey) to \(targetProfile) (click Sync to push)"
            }
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func moveAll(kind: String, to targetProfile: String) async {
        do {
            _ = try await bridge.runRaw(["move-all", kind, targetProfile])
            let hasRemote = !(status?.gitRemote ?? "").isEmpty
            if targetProfile == "shared" && !hasRemote {
                self.promptConnectGit = true
                self.lastActionNote = "Moved all \(kind) to shared. Connect Git below to sync."
            } else {
                self.lastActionNote = "Moved all \(kind) to \(targetProfile) (click Sync to push)"
            }
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func ignoreItem(_ itemKey: String) async {
        do {
            _ = try await bridge.runRaw(["ignore", "add", itemKey])
            self.lastActionNote = "Ignored \(itemKey) on this Mac"
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func restoreIgnoredItem(_ itemKey: String) async {
        do {
            _ = try await bridge.runRaw(["ignore", "remove", itemKey])
            self.lastActionNote = "Restored \(itemKey)"
            await syncNow()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func resolveConflict(_ itemKey: String, winner: String) async {
        do {
            _ = try await bridge.runRaw(["resolve", itemKey, "--pick", winner])
            self.lastActionNote = "Resolved \(itemKey) with \(winner)"
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func saveSecret(name: String, value: String) async {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        do {
            _ = try await bridge.runRaw(["secret", "set", name], stdin: "\(trimmed)\n")
            self.lastActionNote = "Saved \(name) to Keychain"
            await syncNow()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func ackOauth(harness: String, server: String) async {
        do {
            _ = try await bridge.runRaw(["ack-oauth", harness, server])
            self.lastActionNote = "Dismissed \(server) reminder"
            await refreshStatus()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func signInToOauth(_ oauth: OauthReminder) {
        let safeServer = oauth.server.filter { $0.isLetter || $0.isNumber || $0 == "-" || $0 == "_" || $0 == "." }
        // Close the menu bar popover so the user visibly sees Terminal or the target harness app come forward.
        NSApp.keyWindow?.orderOut(nil)
        switch oauth.harness {
        case "codex":
            openTerminalCommand("codex mcp login \(safeServer)")
            self.lastActionNote = "Opened Terminal for `codex mcp login \(safeServer)`"
        case "claude":
            copyToClipboard("/mcp")
            openTerminalCommand("echo 'Run /mcp in Claude Code to sign in to \(safeServer) (copied /mcp to clipboard)' && claude")
            self.lastActionNote = "Opened Claude Code (/mcp copied to clipboard)"
        case "gemini":
            let cmd = "/mcp auth \(safeServer)"
            copyToClipboard(cmd)
            openTerminalCommand("echo 'Run \(cmd) in Gemini CLI to sign in (copied to clipboard)' && gemini")
            self.lastActionNote = "Opened Gemini CLI (\(cmd) copied)"
        case "cursor":
            // Grok Build (formerly Cursor) still registers the cursor:// URL scheme.
            if let deepLink = URL(string: "cursor://settings/mcp"), NSWorkspace.shared.open(deepLink) {
                self.lastActionNote = "Opened Grok Build MCP settings"
            } else if openInstalledApp(names: ["Grok Build", "Cursor"]) {
                self.lastActionNote = "Opened Grok Build. Open Settings > MCP to sign in."
            } else {
                self.errorMessage = "Could not find Grok Build.app (formerly Cursor) in /Applications."
            }
        case "antigravity":
            if openInstalledApp(names: ["Antigravity", "Antigravity IDE", "Google Antigravity"]) {
                self.lastActionNote = "Opened Antigravity. Open MCP Servers to sign in on \(oauth.server)."
            } else {
                self.errorMessage = "Could not find Antigravity.app in /Applications."
            }
        default:
            if let url = URL(string: oauth.url) {
                NSWorkspace.shared.open(url)
            }
        }
    }

    private func openTerminalCommand(_ command: String) {
        let escaped = command
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
        let script = """
        tell application "Terminal"
            activate
            do script "\(escaped)"
        end tell
        """
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
        proc.arguments = ["-e", script]
        try? proc.run()
    }

    @discardableResult
    private func openInstalledApp(names: [String]) -> Bool {
        for name in names {
            let candidates = [
                "/Applications/\(name).app",
                "\(NSHomeDirectory())/Applications/\(name).app"
            ]
            for path in candidates where FileManager.default.fileExists(atPath: path) {
                let url = URL(fileURLWithPath: path)
                let config = NSWorkspace.OpenConfiguration()
                config.activates = true
                NSWorkspace.shared.openApplication(at: url, configuration: config)
                return true
            }
        }
        return false
    }

    private func copyToClipboard(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    // MARK: - Handoff

    func isHandoffHarnessOn(_ harnessId: String) -> Bool {
        handoffHarnesses.isEmpty || handoffHarnesses.contains(harnessId)
    }

    /// Sessions close to their context window or rate limit. Quiet on failure, so an older
    /// `samekit` binary without `--warnings` shows nothing instead of an error.
    func refreshHandoffWarnings() async {
        guard let warnings: [HandoffWarning] = try? await bridge.runJSON(["handoff", "--warnings"]) else {
            return
        }
        self.handoffWarnings = warnings
        notifyNewWarnings(warnings)
    }

    /// Recent sessions and the harness setting, for the Hand off tab.
    func refreshHandoffs() async {
        guard !isLoadingHandoffs else { return }
        isLoadingHandoffs = true
        defer { isLoadingHandoffs = false }
        do {
            let sessions: [HandoffSession] = try await bridge.runJSON(["handoff", "--list", "--limit", "20"])
            let setting: HandoffHarnessSetting = try await bridge.runJSON(["harness", "handoff"])
            self.handoffSessions = sessions
            self.handoffHarnesses = setting.handoffHarnesses
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func toggleHandoffHarness(_ harnessId: String) async {
        let all = Self.handoffHarnessOptions.map { $0.id }
        var next = all.filter { isHandoffHarnessOn($0) }
        if let idx = next.firstIndex(of: harnessId) {
            if next.count == 1 {
                self.errorMessage = "At least one harness must stay on for handoffs."
                return
            }
            next.remove(at: idx)
        } else {
            next.append(harnessId)
        }
        let args = next.count == all.count ? ["harness", "handoff", "--all"] : ["harness", "handoff"] + next
        do {
            let setting: HandoffHarnessSetting = try await bridge.runJSON(args)
            self.handoffHarnesses = setting.handoffHarnesses
            self.errorMessage = nil
            self.lastActionNote = "Updated which harnesses hand off"
            await refreshHandoffs()
            await refreshHandoffWarnings()
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    /// Writes the handoff for one session and copies its resume prompt. `project` is the
    /// session's folder when known; otherwise `samekit` finds it from the session.
    func handOff(sessionId: String, project: String?) async {
        guard handoffInProgress == nil else { return }
        handoffInProgress = sessionId
        defer { handoffInProgress = nil }
        do {
            let result: HandoffResult = try await bridge.runJSON(
                ["handoff", "--session", sessionId, "--no-clipboard"],
                cwd: project ?? NSHomeDirectory()
            )
            copyToClipboard(result.resumePrompt)
            let name = URL(fileURLWithPath: result.project).lastPathComponent
            self.errorMessage = nil
            // The green banner confirms it; a header note would repeat it.
            self.lastActionNote = nil
            self.lastHandoff = HandoffConfirmation(
                sessionId: sessionId,
                projectName: name,
                handoffPath: result.handoffPath
            )
            self.recentlyCopied = sessionId
            Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: 3_000_000_000)
                if self?.recentlyCopied == sessionId {
                    self?.recentlyCopied = nil
                }
            }
            postNotification(
                id: "handoff-\(sessionId)",
                title: "Copied the \(name) handoff",
                body: "Open another AI tool in \(name) and paste (⌘V) as your first message."
            )
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    /// Notifies once per session and warning kind. Needs the bundled app: notifications
    /// require a bundle identifier.
    private func notifyNewWarnings(_ warnings: [HandoffWarning]) {
        guard Bundle.main.bundleIdentifier != nil else { return }
        let key = "samekit.handoffNotified"
        var seen = UserDefaults.standard.stringArray(forKey: key) ?? []
        let fresh = warnings.filter { !seen.contains($0.id) }
        guard !fresh.isEmpty else { return }
        seen.append(contentsOf: fresh.map { $0.id })
        UserDefaults.standard.set(Array(seen.suffix(200)), forKey: key)
        for warning in fresh {
            postNotification(id: warning.id, title: "SameKit", body: warning.message)
        }
    }

    /// Posts a macOS notification. Needs the bundled app: notifications require a bundle
    /// identifier. macOS asks for permission the first time.
    private func postNotification(id: String, title: String, body: String) {
        guard Bundle.main.bundleIdentifier != nil else { return }
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { granted, _ in
            guard granted else { return }
            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            UNUserNotificationCenter.current()
                .add(UNNotificationRequest(identifier: id, content: content, trigger: nil))
        }
    }

    // MARK: - Optimize

    /// Suggestions for sessions active in the last 2 hours. Quiet on failure, so an older
    /// `samekit` binary without `optimize --live` shows nothing instead of an error.
    func refreshSuggestions() async {
        guard let live: [OptimizeSuggestion] = try? await bridge.runJSON(
            ["optimize", "--live", "--no-clipboard"]
        ) else {
            return
        }
        recordFirstSeen(live)
        self.optimizeSuggestions = live
        notifyNewSuggestions(live)
        // `--live` also runs Autopilot's background re-tune, so read its status after.
        if let projects: [AutopilotProject] = try? await bridge.runJSON(
            ["optimize", "autopilot", "status"]
        ) {
            self.autopilotProjects = projects
        }
    }

    /// Keeps the time each suggestion first appeared, and forgets ones that are gone.
    /// The dismiss key changes with the work, so new advice for the same chat gets a new time.
    private func recordFirstSeen(_ live: [OptimizeSuggestion]) {
        let now = Date().timeIntervalSince1970
        var seen: [String: Double] = [:]
        for s in live {
            seen[s.dismissKey] = suggestionFirstSeen[s.dismissKey] ?? now
        }
        guard seen != suggestionFirstSeen else { return }
        suggestionFirstSeen = seen
        UserDefaults.standard.set(seen, forKey: "samekit.optimizeFirstSeen")
    }

    /// Turns Autopilot off for a project; samekit undoes every change it made there.
    func turnOffAutopilot(_ project: AutopilotProject) async {
        await turnOffAutopilot(path: project.project)
    }

    func turnOffAutopilot(path: String) async {
        isLoadingAutopilot = true
        defer { isLoadingAutopilot = false }
        _ = try? await bridge.runRaw(["optimize", "autopilot", "off", "--project", path])
        autopilotProjects.removeAll { $0.project == path }
        autopilotNotice = (path, "Turned off · its settings were removed")
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(5))
            if self?.autopilotNotice?.project == path { self?.autopilotNotice = nil }
        }
    }

    /// Projects for the Autopilot tab: ones it's on for, then recent sessions' projects.
    /// Temporary folders (worktrees, generated names, /tmp) are left out and counted.
    var autopilotCandidates: (rows: [AutopilotCandidate], hiddenTemporary: Int) {
        var out = autopilotProjects.map { p -> AutopilotCandidate in
            let name = p.name ?? URL(fileURLWithPath: p.project).lastPathComponent
            if !p.summary.isEmpty {
                let text = p.summary.joined(separator: " · ")
                return AutopilotCandidate(
                    project: p.project, name: name, state: .active,
                    status: text.prefix(1).uppercased() + text.dropFirst(),
                    detail: ([p.project] + p.waiting).joined(separator: "\n")
                )
            }
            let short = p.brief?.first ?? "needs more history"
            return AutopilotCandidate(
                project: p.project, name: name, state: .waiting,
                status: "Waiting · \(short)",
                detail: ([p.project] + p.waiting).joined(separator: "\n")
            )
        }
        var seen = Set(out.map(\.project))
        var hidden = 0
        for s in handoffSessions.sorted(by: { $0.modified > $1.modified }) {
            guard let p = s.project, !seen.contains(p) else { continue }
            seen.insert(p)
            if s.scratch || !s.projectExists || Self.isTemporaryFolder(p) {
                hidden += 1
                continue
            }
            out.append(AutopilotCandidate(
                project: p, name: s.projectName, state: .off, status: "Off", detail: p
            ))
        }
        return (out, hidden)
    }

    /// Worktrees, generated names like "xenodochial-sinoussi-672382", and temp folders.
    static func isTemporaryFolder(_ path: String) -> Bool {
        let temp = ["/tmp/", "/private/tmp/", "/private/var/folders/", "/var/folders/", "/.claude/worktrees/", "/worktrees/"]
        if temp.contains(where: { path.contains($0) }) { return true }
        let name = URL(fileURLWithPath: path).lastPathComponent
        return name.range(of: #"^[a-z]+-[a-z]+-\d{4,}$"#, options: .regularExpression) != nil
    }

    /// Asks samekit what Autopilot would change in a project, without changing anything.
    func previewAutopilot(_ c: AutopilotCandidate) async {
        isLoadingAutopilot = true
        defer { isLoadingAutopilot = false }
        do {
            let plan: AutopilotPlan = try await bridge.runJSON(
                ["optimize", "autopilot", "on", "--dry-run", "--project", c.project]
            )
            autopilotPreview = AutopilotPreview(project: c.project, name: c.name, plan: plan)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Turns Autopilot on for the previewed project, then reads its status back.
    func turnOnAutopilot(_ preview: AutopilotPreview) async {
        isLoadingAutopilot = true
        defer { isLoadingAutopilot = false }
        do {
            _ = try await bridge.runRaw(["optimize", "autopilot", "on", "--project", preview.project])
            autopilotPreview = nil
            if let projects: [AutopilotProject] = try? await bridge.runJSON(
                ["optimize", "autopilot", "status"]
            ) {
                autopilotProjects = projects
            }
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// Hides a card until the session's work changes (a new task, lever or pick).
    func dismissSuggestion(_ suggestion: OptimizeSuggestion) {
        dismissedSuggestions.insert(suggestion.dismissKey)
        let live = Set(optimizeSuggestions.map(\.dismissKey))
        // Keep keys for live cards plus the most recent others, so the list stays small.
        let kept = dismissedSuggestions.filter { live.contains($0) } .union(Array(dismissedSuggestions).suffix(100))
        UserDefaults.standard.set(Array(kept), forKey: "samekit.optimizeDismissed")
    }

    func copySuggestion(_ suggestion: OptimizeSuggestion) {
        guard let text = suggestion.copy else { return }
        copyToClipboard(text)
        let key = "optimize-\(suggestion.sessionId)"
        recentlyCopied = key
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
            if self?.recentlyCopied == key { self?.recentlyCopied = nil }
        }
    }

    /// Notifies when a heavy model has spent a long run on light work: at most once per
    /// session per hour, never for a dismissed card, and only with notifications on.
    private func notifyNewSuggestions(_ live: [OptimizeSuggestion]) {
        guard optimizeNotify, Bundle.main.bundleIdentifier != nil else { return }
        let key = "samekit.optimizeNotified"
        var last = UserDefaults.standard.dictionary(forKey: key) as? [String: Double] ?? [:]
        let now = Date().timeIntervalSince1970
        for s in live where s.notify && !dismissedSuggestions.contains(s.dismissKey) {
            if let at = last[s.sessionId], now - at < 3600 { continue }
            last[s.sessionId] = now
            let place = [s.project, s.harnessName].compactMap { $0 }.joined(separator: " · ")
            OptimizeNotifications.shared.post(
                id: "optimize-\(s.sessionId)",
                title: "\(s.taskLabel) on \(s.current?.name ?? "a heavy model") · \(place)",
                body: s.headline,
                copy: s.copy
            )
        }
        // Forget sessions not seen for a day.
        UserDefaults.standard.set(last.filter { now - $0.value < 86_400 }, forKey: key)
    }

    func refreshUsage() async {
        guard !isLoadingUsage else { return }
        isLoadingUsage = true
        defer { isLoadingUsage = false }
        do {
            self.usageReport = try await bridge.runJSON(["usage", "--days", "\(usageDays)"])
        } catch {
            self.errorMessage = error.localizedDescription
        }
    }

    func revealHandoffFile() {
        guard let path = lastHandoff?.handoffPath else { return }
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
    }

    // MARK: - Updates

    var updateInstallsWithHomebrew: Bool {
        UpdateChecker.homebrewExecutable != nil
    }

    /// Asks GitHub for a newer release if the last answer is old enough. With the menu open the
    /// card is enough; otherwise a new version is also announced with a notification.
    func checkForUpdate(menuOpen: Bool = false) async {
        let maxAge = menuOpen ? UpdateSchedule.menuMaxAge : UpdateSchedule.backgroundMaxAge
        guard !isCheckingForUpdate, !isUpdating, updateSchedule.isDue(maxAge: maxAge) else { return }
        isCheckingForUpdate = true
        defer { isCheckingForUpdate = false }
        updateSchedule.started()
        do {
            let update = try await UpdateChecker.fetchUpdate()
            updateSchedule.answered()
            // An update started meanwhile: leave its card alone.
            guard !isUpdating else { return }
            guard let update, !updateSchedule.isPostponed(update.version) else {
                availableUpdate = nil
                return
            }
            availableUpdate = update
            announceOnce(update, notify: !menuOpen)
        } catch {
            // No network or a GitHub hiccup: keep any card and try again at the next tick.
        }
    }

    func postponeUpdate() {
        guard let update = availableUpdate else { return }
        updateSchedule.postpone(update.version)
        availableUpdate = nil
    }

    /// One notification per version, and none for a version first seen in the open menu.
    private func announceOnce(_ update: AvailableUpdate, notify: Bool) {
        let key = "samekit.updateAnnounced"
        guard UserDefaults.standard.string(forKey: key) != update.version else { return }
        UserDefaults.standard.set(update.version, forKey: key)
        guard notify, Bundle.main.bundleIdentifier != nil else { return }
        OptimizeNotifications.shared.post(
            id: "update-\(update.version)",
            title: "SameKit \(update.version) is available",
            body: "You have \(UpdateChecker.currentVersion). Click the SameKit icon in the menu bar to update.",
            copy: nil
        )
    }

    /// Homebrew installs upgrade in place: Homebrew quits this app, replaces it and opens the new
    /// one. Other installs open the release page to download it.
    func installUpdate() {
        guard let update = availableUpdate else { return }
        guard let brew = UpdateChecker.homebrewExecutable else {
            NSWorkspace.shared.open(update.releaseURL)
            return
        }
        let samekitDir = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".samekit")
        let logURL = samekitDir.appendingPathComponent("update.log")
        let helperURL = samekitDir.appendingPathComponent("update-helper.sh")
        do {
            try FileManager.default.createDirectory(at: samekitDir, withIntermediateDirectories: true)
            try UpdateChecker.relaunchHelper.write(to: helperURL, atomically: true, encoding: .utf8)
        } catch {
            errorMessage = "Couldn't prepare the update: \(error.localizedDescription)"
            return
        }
        FileManager.default.createFile(atPath: logURL.path, contents: nil)

        // The helper runs the upgrade and then reopens SameKit. Homebrew quits this app partway
        // through, so the app can't relaunch itself; the helper outlives it.
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = [
            helperURL.path, brew, UpdateChecker.homebrewCask, Bundle.main.bundlePath, logURL.path,
        ]
        var env = ProcessInfo.processInfo.environment
        let brewBin = (brew as NSString).deletingLastPathComponent
        env["PATH"] = "\(brewBin):/usr/bin:/bin:/usr/sbin:/sbin"
        env["HOMEBREW_NO_ENV_HINTS"] = "1"
        process.environment = env
        // Output goes to a file, not a pipe: a pipe with no reader would kill the helper once
        // this app has quit.
        if let log = try? FileHandle(forWritingTo: logURL) {
            process.standardOutput = log
            process.standardError = log
        }
        process.terminationHandler = { [weak self] proc in
            let status = proc.terminationStatus
            Task { @MainActor [weak self] in
                guard let self else { return }
                self.isUpdating = false
                if status != 0 {
                    self.errorMessage = "The update didn't finish. Run `brew upgrade --cask samekit` in Terminal, or see ~/.samekit/update.log."
                } else {
                    // A real upgrade quits this app before the helper exits, so still being here
                    // means Homebrew had nothing newer yet (the tap can lag the GitHub release).
                    self.lastActionNote = "Homebrew doesn't have SameKit \(update.version) yet. Try again later."
                }
            }
        }
        do {
            try process.run()
            isUpdating = true
            errorMessage = nil
        } catch {
            errorMessage = "Couldn't start Homebrew: \(error.localizedDescription)"
        }
    }

    func openStoreInFinder() {
        let storeURL = URL(fileURLWithPath: "\(NSHomeDirectory())/.samekit/store")
        NSWorkspace.shared.open(storeURL)
    }

    func toggleLaunchAtLogin(_ enabled: Bool) {
        if #available(macOS 13.0, *) {
            do {
                if enabled {
                    try SMAppService.mainApp.register()
                } else {
                    try SMAppService.mainApp.unregister()
                }
                refreshLaunchAtLoginState()
            } catch {
                self.errorMessage = "Launch at Login requires running from the bundled SameKit.app."
                refreshLaunchAtLoginState()
            }
        }
    }

    private func refreshLaunchAtLoginState() {
        if #available(macOS 13.0, *) {
            launchAtLogin = SMAppService.mainApp.status == .enabled
        }
    }

    private func startBackgroundWatcher() {
        bridge.startWatcher(intervalSecs: 60) { [weak self] in
            Task { @MainActor [weak self] in
                await self?.refreshStatus()
            }
        }
    }
}


/// SameKit's notifications. Suggestions get a Copy button. The delegate copies the command when the
/// button is clicked, and lets banners show while the app is in front.
final class OptimizeNotifications: NSObject, UNUserNotificationCenterDelegate, @unchecked Sendable {
    static let shared = OptimizeNotifications()
    private static let category = "samekit.optimize"
    private static let copyAction = "samekit.optimize.copy"

    func register() {
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        let copy = UNNotificationAction(identifier: Self.copyAction, title: "Copy", options: [])
        center.setNotificationCategories([
            UNNotificationCategory(identifier: Self.category, actions: [copy], intentIdentifiers: [], options: [])
        ])
    }

    func post(id: String, title: String, body: String, copy: String?) {
        let center = UNUserNotificationCenter.current()
        center.requestAuthorization(options: [.alert, .sound]) { granted, _ in
            guard granted else { return }
            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            if let copy {
                content.categoryIdentifier = Self.category
                content.userInfo = ["copy": copy]
            }
            center.add(UNNotificationRequest(identifier: id, content: content, trigger: nil))
        }
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        if response.actionIdentifier == Self.copyAction,
           let text = response.notification.request.content.userInfo["copy"] as? String {
            DispatchQueue.main.async {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(text, forType: .string)
            }
        }
        completionHandler()
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner])
    }
}
