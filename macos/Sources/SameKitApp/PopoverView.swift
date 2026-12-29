import SwiftUI

private enum PopoverTab: String, CaseIterable {
    case overview = "Overview"
    case library = "Library"
    case handoff = "Hand off"
    case usage = "Usage"
    case autopilot = "Autopilot"
}

private enum LibraryFilter: String, CaseIterable {
    case all = "All"
    case skills = "Skills"
    case rules = "Rules"
    case mcps = "MCPs"

    var kindKey: String? {
        switch self {
        case .all: return nil
        case .skills: return "skill"
        case .rules: return "rule"
        case .mcps: return "mcp"
        }
    }

    var cliPlural: String? {
        switch self {
        case .all: return nil
        case .skills: return "skills"
        case .rules: return "rules"
        case .mcps: return "mcps"
        }
    }
}

struct PopoverView: View {
    @Environment(\.colorScheme) private var colorScheme
    @ObservedObject var appState: AppState
    @State private var selectedTab: PopoverTab = .overview
    @State private var libraryFilter: LibraryFilter = .all
    @State private var searchText = ""
    @State private var secretDrafts: [String: String] = [:]
    @State private var expandedWhy: Set<String> = []
    @State private var autopilotShowAll = false

    // Onboarding & Git connect state
    @State private var initRemote = ""
    @State private var initPreset = "personal"
    @State private var customRemoteURL = ""
    @State private var showCustomURLInput = false

    private var popoverBackground: Color {
        colorScheme == .dark
            ? Color(red: 13.0 / 255.0, green: 17.0 / 255.0, blue: 26.0 / 255.0)
            : Color.white
    }

    private var footerBackground: Color {
        colorScheme == .dark
            ? Color(red: 9.0 / 255.0, green: 13.0 / 255.0, blue: 22.0 / 255.0)
            : Color(red: 248.0 / 255.0, green: 250.0 / 255.0, blue: 252.0 / 255.0)
    }

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            Divider()

            if !appState.isInitialized {
                onboardingView
            } else if let status = appState.status {
                if let err = appState.errorMessage {
                    errorBanner(err)
                }

                if let update = appState.availableUpdate {
                    updateCard(update)
                }

                if appState.attentionCount > 0 {
                    attentionSection(status: status)
                    Divider()
                }

                if !appState.visibleSuggestions.isEmpty {
                    suggestionsSection
                    Divider()
                }

                if appState.promptConnectGit && (status.gitRemote == nil || status.gitRemote?.isEmpty == true) {
                    connectGitCard(compactBanner: true)
                    Divider()
                }

                if let handoff = appState.lastHandoff {
                    handoffBanner(handoff)
                }

                Picker("", selection: $selectedTab) {
                    ForEach(PopoverTab.allCases, id: \.self) { tab in
                        Text(tab.rawValue).tag(tab)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .padding(.horizontal, 14)
                .padding(.vertical, 10)

                // Every tab gets the same height, so switching tabs never resizes the menu.
                Group {
                    switch selectedTab {
                    case .overview:
                        ScrollView { overviewSection(status: status) }
                    case .library:
                        librarySection(status: status, fill: true)
                    case .handoff:
                        handoffSection
                    case .usage:
                        usageSection
                    case .autopilot:
                        autopilotTab
                    }
                }
                .frame(height: Self.tabHeight, alignment: .top)
            } else if let err = appState.errorMessage {
                errorBanner(err)
                Spacer(minLength: 40)
            } else {
                VStack(spacing: 8) {
                    ProgressView()
                    Text("Reading harnesses...")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                }
                .frame(maxWidth: .infinity, minHeight: 140)
            }

            Divider()
            footerBar
                .background(footerBackground)
        }
        .frame(width: 390)
        .foregroundStyle(Color.skText)
        .background(popoverBackground.ignoresSafeArea())
        .onAppear {
            Task { await appState.checkForUpdate(menuOpen: true) }
            Task {
                await appState.refreshStatus()
                await appState.refreshHandoffWarnings()
                await appState.refreshSuggestions()
                if selectedTab == .handoff {
                    await appState.refreshHandoffs()
                }
            }
        }
        .onChange(of: selectedTab) { _, tab in
            if tab == .handoff || tab == .autopilot {
                Task { await appState.refreshHandoffs() }
            }
        }
    }

    private var appVersionLabel: String {
        let ver = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.3.3"
        return "v\(ver)"
    }

    private var headerBar: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text("SameKit")
                        .font(.system(size: 14, weight: .semibold))
                    Text(appVersionLabel)
                        .font(.system(size: 10, weight: .medium, design: .monospaced))
                        .foregroundStyle(Color.skMuted)
                    if let status = appState.status {
                        statusPill(status)
                    }
                }
                if let note = appState.lastActionNote {
                    Text(note)
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                } else if let status = appState.status {
                    Text(headerSubtitle(status))
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                        .lineLimit(1)
                }
            }

            Spacer()

            Button {
                Task { await appState.syncNow() }
            } label: {
                HStack(spacing: 5) {
                    if appState.isSyncing {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Image(systemName: "arrow.triangle.2.circlepath")
                            .font(.system(size: 11, weight: .semibold))
                    }
                    Text(appState.isSyncing ? "Syncing" : "Sync")
                        .font(.system(size: 12, weight: .semibold))
                }
                .foregroundStyle(syncButtonForeground)
                .padding(.horizontal, 11)
                .padding(.vertical, 5)
                .background(syncButtonBackground, in: RoundedRectangle(cornerRadius: 7))
            }
            .buttonStyle(.plain)
            .opacity(appState.isSyncing || !appState.isInitialized ? 0.55 : 1.0)
            .disabled(appState.isSyncing || !appState.isInitialized)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
    }

    private var syncButtonBackground: Color {
        colorScheme == .dark
            ? Color(red: 52.0 / 255.0, green: 211.0 / 255.0, blue: 153.0 / 255.0)
            : Color(red: 5.0 / 255.0, green: 150.0 / 255.0, blue: 105.0 / 255.0)
    }

    private var syncButtonForeground: Color {
        colorScheme == .dark
            ? Color(red: 2.0 / 255.0, green: 6.0 / 255.0, blue: 23.0 / 255.0)
            : Color.white
    }

    @ViewBuilder
    private func statusPill(_ status: StatusReport) -> some View {
        let hasIssue = !status.conflicts.isEmpty || !status.missingSecrets.isEmpty
        let color: Color = hasIssue ? .orange : syncButtonBackground
        Text(status.lastSyncStatus)
            .font(.system(size: 10, weight: .semibold))
            .foregroundStyle(color)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(color.opacity(0.15), in: Capsule())
    }

    private func headerSubtitle(_ status: StatusReport) -> String {
        // A waiting suggestion is the most useful thing to say here, as in the demo.
        if let s = appState.visibleSuggestions.first {
            let model = s.current?.name ?? "A heavy model"
            return "\(model) is doing \(s.taskLabel.lowercased()) · lighter fit found"
        }
        if let epoch = status.lastSyncEpoch {
            let date = Date(timeIntervalSince1970: TimeInterval(epoch))
            if Date().timeIntervalSince(date) < 5 {
                return "\(status.machineName) · just now"
            }
            let rel = RelativeDateTimeFormatter()
            rel.unitsStyle = .abbreviated
            return "\(status.machineName) · \(rel.localizedString(for: min(date, Date()), relativeTo: Date()))"
        }
        return status.machineName
    }

    private func errorBanner(_ message: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "exclamationmark.circle.fill")
                .foregroundStyle(.red)
                .font(.system(size: 11))
                .padding(.top, 1)
            Text(message)
                .font(.system(size: 11))
                .foregroundStyle(Color.skText)
                .fixedSize(horizontal: false, vertical: true)
            Spacer()
            Button {
                appState.errorMessage = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 11))
            }
            .buttonStyle(.plain)
        }
        .padding(10)
        .background(Color.red.opacity(0.10))
    }

    private var onboardingView: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Set up this Mac")
                .font(.headline)
            Text("Pick whether this is a Personal or Work Mac. You can connect your private GitHub repo in one click on the next screen.")
                .font(.system(size: 11))
                .foregroundStyle(Color.skMuted)

            Picker("Machine role", selection: $initPreset) {
                Text("Personal Mac (shared + personal)").tag("personal")
                Text("Work Mac (shared + work, new items stay local in work)").tag("work")
            }
            .pickerStyle(.radioGroup)
            .font(.callout)

            TextField("Private Git repo URL (optional, or connect GitHub next)", text: $initRemote)
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 11))

            Button {
                let profiles = initPreset == "work" ? "shared,work" : "shared,personal"
                let defaultProfile = initPreset == "work" ? "work" : "shared"
                Task {
                    await appState.initializeDefaultSetup(
                        remote: initRemote,
                        profiles: profiles,
                        defaultProfile: defaultProfile
                    )
                }
            } label: {
                Text("Continue")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(syncButtonForeground)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 7)
                    .background(syncButtonBackground, in: RoundedRectangle(cornerRadius: 7))
            }
            .buttonStyle(.plain)
            .disabled(appState.isSyncing)
        }
        .padding(16)
    }

    // MARK: - Optimize suggestions

    private var suggestionsSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Suggestions")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(Color.skMuted)
                .textCase(.uppercase)
            ForEach(appState.visibleSuggestions) { suggestion in
                suggestionCard(suggestion)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func suggestionCard(_ s: OptimizeSuggestion) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "wand.and.stars")
                    .foregroundStyle(.blue)
                    .font(.system(size: 11))
                Text(suggestionTitle(s))
                    .font(.system(size: 11, weight: .semibold))
                    .lineLimit(1)
            }
            Text(suggestionTimes(s))
                .font(.system(size: 11))
                .foregroundStyle(Color.skMuted)
                .fixedSize(horizontal: false, vertical: true)
            Text(s.headline)
                .font(.system(size: 11))
                .fixedSize(horizontal: false, vertical: true)
            if expandedWhy.contains(s.id) {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(s.steps, id: \.self) { step in
                        Text("• \(step)").font(.system(size: 11))
                    }
                    if let thread = s.t3Thread {
                        Text("T3 thread: \(thread)").font(.system(size: 11)).foregroundStyle(Color.skMuted)
                    }
                    ForEach(s.tips, id: \.self) { tip in
                        Text("Tip: \(tip)").font(.system(size: 11)).foregroundStyle(Color.skMuted)
                    }
                    ForEach(s.learned ?? [], id: \.self) { line in
                        Text("Learned: \(line)").font(.system(size: 11)).foregroundStyle(Color.skMuted)
                    }
                    ForEach(s.why, id: \.self) { why in
                        Text("· \(why)").font(.system(size: 11)).foregroundStyle(Color.skMuted)
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: 6) {
                if let title = s.copyTitle {
                    Button(appState.recentlyCopied == "optimize-\(s.sessionId)" ? "Copied ✓" : title) {
                        appState.copySuggestion(s)
                    }
                    .buttonStyle(.borderedProminent)
                    .foregroundStyle(.white)
                    .controlSize(.small)
                    .help(s.copy ?? "")
                }
                Button(expandedWhy.contains(s.id) ? "Less" : "Why?") {
                    if expandedWhy.contains(s.id) {
                        expandedWhy.remove(s.id)
                    } else {
                        expandedWhy.insert(s.id)
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                Spacer()
                Button("Dismiss") { appState.dismissSuggestion(s) }
                    .buttonStyle(.borderless)
                    .controlSize(.small)
                    .foregroundStyle(Color.skMuted)
                    .help("Hide until the work in this chat changes")
            }
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.blue.opacity(0.07), in: RoundedRectangle(cornerRadius: 6))
    }

    private func suggestionTitle(_ s: OptimizeSuggestion) -> String {
        let tool = s.t3Thread == nil ? s.harnessName : "\(s.harnessName) in T3 Code"
        var parts = [s.project ?? "Unknown project", tool]
        if let current = s.current { parts.append(current.label) }
        return parts.joined(separator: " · ")
    }

    /// "Suggested today at 2:14 PM · chat active 5 min ago"
    private func suggestionTimes(_ s: OptimizeSuggestion) -> String {
        let now = Date()
        let modified = Date(timeIntervalSince1970: TimeInterval(s.modified))
        var active = "chat active just now"
        if now.timeIntervalSince(modified) >= 60 {
            let rel = RelativeDateTimeFormatter()
            rel.unitsStyle = .short
            active = "chat active \(rel.localizedString(for: modified, relativeTo: now))"
        }
        guard let seen = appState.suggestionFirstSeen[s.dismissKey] else { return active }
        let date = Date(timeIntervalSince1970: seen)
        let day: String
        if Calendar.current.isDateInToday(date) {
            day = "today"
        } else if Calendar.current.isDateInYesterday(date) {
            day = "yesterday"
        } else {
            day = date.formatted(.dateTime.month(.abbreviated).day())
        }
        return "Suggested \(day) at \(date.formatted(date: .omitted, time: .shortened)) · \(active)"
    }

    /// Height of the area under the tab bar, the same for every tab.
    private static let tabHeight: CGFloat = 470

    // MARK: - Autopilot tab

    private var autopilotTab: some View {
        let all = appState.autopilotCandidates
        let on = all.rows.filter(\.isOn).sorted { a, b in
            (a.state == .active ? 0 : 1, a.name) < (b.state == .active ? 0 : 1, b.name)
        }
        let off = all.rows.filter { !$0.isOn }
        let room = max(0, 8 - on.count)
        let shownOff = autopilotShowAll ? off : Array(off.prefix(room))
        return ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                Text("Autopilot sends simple work, like file searches, to a cheaper model. It stays off until you turn it on for a project.")
                    .font(.system(size: 12))
                    .fixedSize(horizontal: false, vertical: true)

                if all.rows.isEmpty {
                    Text("No projects yet. Projects show up here after you use Claude Code in them.")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                } else if on.isEmpty {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Not on for any project yet")
                            .font(.system(size: 12, weight: .semibold))
                        Text("Click Turn on… next to a project to see what would change. Nothing changes until you confirm.")
                            .font(.system(size: 11))
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.indigo.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
                }

                if !on.isEmpty {
                    autopilotGroupHeader("On (\(on.count))")
                    ForEach(on) { autopilotRow($0) }
                }
                if !off.isEmpty {
                    autopilotGroupHeader(on.isEmpty ? "Recent projects" : "Off (\(off.count))")
                    ForEach(shownOff) { autopilotRow($0) }
                }
                HStack(spacing: 10) {
                    if off.count > shownOff.count {
                        Button("\(off.count - shownOff.count) more projects · Show") { autopilotShowAll = true }
                            .buttonStyle(.plain)
                            .foregroundStyle(Color.accentColor)
                    }
                    if all.hiddenTemporary > 0 {
                        Text("\(all.hiddenTemporary) temporary folder\(all.hiddenTemporary == 1 ? "" : "s") hidden")
                            .foregroundStyle(Color.skMuted)
                    }
                }
                .font(.system(size: 11))
            }
            .padding(.horizontal, 14)
            .padding(.bottom, 10)
        }
    }

    private func autopilotGroupHeader(_ title: String) -> some View {
        Text(title)
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(Color.skMuted)
            .textCase(.uppercase)
            .padding(.top, 2)
    }

    private func autopilotRow(_ c: AutopilotCandidate) -> some View {
        let previewing = appState.autopilotPreview?.project == c.project
        let notice = appState.autopilotNotice?.project == c.project ? appState.autopilotNotice?.text : nil
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(c.name)
                        .font(.system(size: 12, weight: .medium))
                        .lineLimit(1)
                    HStack(spacing: 6) {
                        autopilotDot(c.state)
                        Text(notice ?? c.status)
                            .font(.system(size: 11))
                            .foregroundStyle(Color.skMuted)
                            .lineLimit(1)
                    }
                }
                .help(c.detail)
                Spacer(minLength: 8)
                if c.isOn {
                    Button("Turn off") { Task { await appState.turnOffAutopilot(path: c.project) } }
                        .controlSize(.small)
                        .disabled(appState.isLoadingAutopilot)
                        .help("Removes only the settings Autopilot added in \(c.name)")
                } else if previewing {
                    Button("Cancel") { appState.autopilotPreview = nil }
                        .controlSize(.small)
                } else {
                    Button("Turn on…") { Task { await appState.previewAutopilot(c) } }
                        .controlSize(.small)
                        .disabled(appState.isLoadingAutopilot)
                        .help("Shows what would change first")
                }
            }
            if previewing, let p = appState.autopilotPreview {
                autopilotPreviewCard(p)
            }
        }
        .padding(10)
        .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 8))
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(previewing ? Color.accentColor.opacity(0.6) : Color.clear, lineWidth: 1)
        )
    }

    @ViewBuilder
    private func autopilotDot(_ state: AutopilotCandidate.State) -> some View {
        switch state {
        case .active:
            Circle().fill(Color.green).frame(width: 8, height: 8)
        case .waiting:
            Circle().fill(Color.orange).frame(width: 8, height: 8)
        case .off:
            Circle().stroke(Color.skMuted, lineWidth: 1.2).frame(width: 8, height: 8)
        }
    }

    private func autopilotPreviewCard(_ p: AutopilotPreview) -> some View {
        let changes = p.plan.changes
        return VStack(alignment: .leading, spacing: 6) {
            if changes.isEmpty {
                (Text("Right now: ").bold() + Text("nothing changes. ")
                    + Text(p.plan.brief?.first.map { "\($0) first." } ?? "Autopilot waits for more history."))
                    .font(.system(size: 11))
                    .fixedSize(horizontal: false, vertical: true)
                Text("After that it may add:")
                    .font(.system(size: 11, weight: .semibold))
                ForEach([
                    "A search helper on a cheaper model (.claude/agents/samekit-searcher.md)",
                    "One marked line in CLAUDE.md",
                    "A default model, only if it fits (.claude/settings.local.json)",
                ], id: \.self) { line in
                    Text("• \(line)")
                        .font(.system(size: 11))
                        .fixedSize(horizontal: false, vertical: true)
                }
            } else {
                Text("This adds now:")
                    .font(.system(size: 11, weight: .semibold))
                ForEach(changes, id: \.self) { line in
                    Text("• \(line)")
                        .font(.system(size: 11))
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Text("Turn off anytime. Autopilot removes only the settings it added; your code and notes stay as they are.")
                .font(.system(size: 11))
                .foregroundStyle(Color.skMuted)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("Cancel") { appState.autopilotPreview = nil }
                    .controlSize(.small)
                Button("Turn on") { Task { await appState.turnOnAutopilot(p) } }
                    .controlSize(.small)
                    .buttonStyle(.borderedProminent)
                    .foregroundStyle(.white)
                    .disabled(appState.isLoadingAutopilot)
            }
        }
    }

    // MARK: - Usage tab

    private var usageSection: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Picker("", selection: $appState.usageDays) {
                        Text("7 days").tag(7)
                        Text("30 days").tag(30)
                        Text("90 days").tag(90)
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(width: 200)
                    .onChange(of: appState.usageDays) { _, _ in
                        Task { await appState.refreshUsage() }
                    }
                    Spacer()
                    if appState.isLoadingUsage {
                        ProgressView().controlSize(.small)
                    }
                }
                if let r = appState.usageReport {
                    Text("\(r.sessions) sessions · \(r.responses.formatted()) responses · \(compactTokens(r.tokens.total)) tokens")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                    if r.tokens.total > 0 {
                        Text("Cache reads \(percent(r.tokens.cacheRead, of: r.tokens.total)): mostly re-reading long chats.")
                            .font(.system(size: 11))
                            .foregroundStyle(Color.skMuted)
                    }
                    if let t3 = r.t3 {
                        Text("Through T3 Code: \(compactTokens(t3.tokens.total)) tokens in \(t3.threads) thread\(t3.threads == 1 ? "" : "s"), counted under each tool below.")
                            .font(.system(size: 11))
                            .foregroundStyle(Color.skMuted)
                    }
                    usageHeader("By task type")
                    let taskMax = r.byTask.map(\.tokens.total).max() ?? 0
                    ForEach(r.byTask) { row in
                        taskBarRow(
                            title: row.label,
                            hover: "\(compactTokens(row.tokens.total)) tokens" + (row.topModel.map { " · mostly \($0) (\(row.topModelPercent)%)" } ?? ""),
                            tokens: row.tokens.total,
                            total: r.tokens.total,
                            longest: taskMax
                        )
                    }
                    usageHeader("By tool and model")
                    ForEach(r.byModel) { row in
                        usageRow(
                            title: "\(row.harnessName) · \(row.model)\(row.effort.map { " (\($0))" } ?? "")",
                            color: Color.skSlate,
                            detail: row.subagent ? "subagents" : nil,
                            tokens: row.tokens.total,
                            total: r.tokens.total
                        )
                    }
                    ForEach(r.noTokens) { row in
                        Text("\(row.harnessName): \(row.responses) responses, no token counts recorded")
                            .font(.system(size: 11))
                            .foregroundStyle(Color.skMuted)
                    }
                    if !r.notRead.isEmpty {
                        Text("Not read (off in Hand off settings): \(r.notRead.joined(separator: ", "))")
                            .font(.system(size: 11))
                            .foregroundStyle(Color.skMuted)
                    }
                } else if !appState.isLoadingUsage {
                    Text("No usage yet.")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                }
            }
            .padding(.horizontal, 14)
            .padding(.bottom, 10)
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .task {
            if appState.usageReport == nil { await appState.refreshUsage() }
        }
    }

    private func usageHeader(_ title: String) -> some View {
        Text(title)
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(Color.skMuted)
            .textCase(.uppercase)
            .padding(.top, 4)
    }

    /// One line, as in the demo: label, a colored bar on a track, and the percent.
    private func taskBarRow(title: String, hover: String, tokens: UInt64, total: UInt64, longest: UInt64) -> some View {
        HStack(spacing: 8) {
            Text(title)
                .font(.system(size: 11))
                .lineLimit(1)
                .frame(width: 118, alignment: .leading)
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Capsule().fill(Color.skTrack)
                    Capsule()
                        .fill(Color.taskColor(title))
                        .frame(width: longest > 0 ? max(4, geo.size.width * CGFloat(Double(tokens) / Double(longest))) : 0)
                }
            }
            .frame(height: 7)
            Text(percent(tokens, of: total))
                .font(.system(size: 11).monospacedDigit())
                .foregroundStyle(Color.skMuted)
                .frame(width: 34, alignment: .trailing)
        }
        .frame(height: 18)
        .help(hover)
    }

    private func usageRow(title: String, color: Color, detail: String?, tokens: UInt64, total: UInt64) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack {
                Text(title).font(.system(size: 11)).lineLimit(1)
                Spacer()
                Text("\(compactTokens(tokens)) · \(percent(tokens, of: total))")
                    .font(.system(size: 11).monospacedDigit())
                    .foregroundStyle(Color.skMuted)
            }
            GeometryReader { geo in
                RoundedRectangle(cornerRadius: 2)
                    .fill(color)
                    .frame(width: total > 0 ? geo.size.width * CGFloat(Double(tokens) / Double(total)) : 0)
            }
            .frame(height: 4)
            if let detail {
                Text(detail).font(.system(size: 11)).foregroundStyle(Color.skMuted)
            }
        }
    }

    private func compactTokens(_ n: UInt64) -> String {
        let d = Double(n)
        if d >= 1e9 { return String(format: "%.1fB", d / 1e9) }
        if d >= 1e6 { return String(format: "%.1fM", d / 1e6) }
        if d >= 1e3 { return String(format: "%.0fK", d / 1e3) }
        return "\(n)"
    }

    private func percent(_ part: UInt64, of total: UInt64) -> String {
        guard total > 0 else { return "0%" }
        return "\(Int((Double(part) / Double(total) * 100).rounded()))%"
    }

    private func attentionSection(status: StatusReport) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Needs attention")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(Color.skMuted)
                .textCase(.uppercase)

            ForEach(appState.handoffWarnings) { warning in
                HStack(spacing: 8) {
                    Image(systemName: "hourglass")
                        .foregroundStyle(.orange)
                        .font(.system(size: 11))
                    VStack(alignment: .leading, spacing: 2) {
                        Text(warning.message)
                            .font(.system(size: 11, weight: .semibold))
                            .fixedSize(horizontal: false, vertical: true)
                        if let title = warning.title, !title.isEmpty {
                            Text(title)
                                .font(.system(size: 11))
                                .foregroundStyle(Color.skMuted)
                                .lineLimit(1)
                        }
                    }
                    Spacer()
                    Button(handoffButtonTitle(warning.sessionId)) {
                        Task { await appState.handOff(sessionId: warning.sessionId, project: nil) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                    .disabled(appState.handoffInProgress != nil)
                    .help(handoffTooltip)
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.orange.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
            }

            ForEach(status.conflicts) { conflict in
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(.orange)
                            .font(.system(size: 11))
                        Text("Conflict: \(conflict.item)")
                            .font(.system(size: 11, weight: .semibold))
                    }
                    HStack(spacing: 6) {
                        Text("Keep:")
                            .font(.system(size: 11))
                            .foregroundStyle(Color.skMuted)
                        ForEach(conflict.sides) { side in
                            Button(side.source) {
                                Task {
                                    await appState.resolveConflict(conflict.item, winner: side.source)
                                }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.mini)
                        }
                    }
                }
                .padding(8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.orange.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
            }

            ForEach(status.missingSecrets) { missing in
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Image(systemName: "key.fill")
                            .foregroundStyle(.yellow)
                            .font(.system(size: 11))
                        Text("\(missing.secretName) (mcp:\(missing.server))")
                            .font(.system(size: 11, weight: .medium))
                            .lineLimit(1)
                    }
                    HStack(spacing: 6) {
                        SecureField(
                            "Paste value for Keychain",
                            text: Binding(
                                get: { secretDrafts[missing.secretName] ?? "" },
                                set: { secretDrafts[missing.secretName] = $0 }
                            )
                        )
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 11))

                        Button("Save") {
                            let val = secretDrafts[missing.secretName] ?? ""
                            secretDrafts[missing.secretName] = ""
                            Task { await appState.saveSecret(name: missing.secretName, value: val) }
                        }
                        .buttonStyle(.borderedProminent)
                    .foregroundStyle(.white)
                        .controlSize(.small)
                        .disabled((secretDrafts[missing.secretName] ?? "").isEmpty)
                    }
                }
                .padding(8)
                .background(Color.yellow.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
            }

            ForEach(status.oauthReminders) { oauth in
                HStack(spacing: 8) {
                    Image(systemName: "person.badge.key.fill")
                        .foregroundStyle(Color(red: 0.06, green: 0.46, blue: 0.43))
                        .font(.system(size: 11))
                    VStack(alignment: .leading, spacing: 2) {
                        Text("\(oauth.server) in \(oauth.harnessDisplayName)")
                            .font(.system(size: 11, weight: .semibold))
                        Text(oauthActionHint(oauth))
                            .font(.system(size: 11))
                            .foregroundStyle(Color.skMuted)
                            .lineLimit(1)
                    }
                    Spacer()
                    Button(oauthButtonTitle(oauth)) {
                        appState.signInToOauth(oauth)
                    }
                    .buttonStyle(.borderedProminent)
                    .foregroundStyle(.white)
                    .tint(Color(red: 0.06, green: 0.46, blue: 0.43))
                    .controlSize(.mini)

                    Button {
                        Task { await appState.ackOauth(harness: oauth.harness, server: oauth.server) }
                    } label: {
                        Image(systemName: "checkmark")
                            .font(.system(size: 10, weight: .semibold))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                    .help("Mark as signed in / dismiss")
                }
                .padding(8)
                .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 6))
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func oauthButtonTitle(_ oauth: OauthReminder) -> String {
        switch oauth.harness {
        case "codex", "claude", "gemini":
            return "Sign In"
        case "cursor":
            return "Open MCP"
        case "antigravity":
            return "Open App"
        default:
            return "Open"
        }
    }

    private func oauthActionHint(_ oauth: OauthReminder) -> String {
        switch oauth.harness {
        case "codex":
            return "Runs `codex mcp login \(oauth.server)`"
        case "claude":
            return "Opens Claude Code and copies `/mcp`"
        case "gemini":
            return "Opens Gemini CLI and copies `/mcp auth`"
        case "cursor":
            return "Open Settings > MCP in Grok Build to connect"
        case "antigravity":
            return "Open MCP Servers in Antigravity to sign in"
        default:
            return oauth.url
        }
    }

    private func overviewSection(status: StatusReport) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            // Active Profiles
            VStack(alignment: .leading, spacing: 8) {
                Text("Profiles on this Mac")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.skMuted)
                    .textCase(.uppercase)

                VStack(spacing: 6) {
                    ForEach(status.profiles) { profile in
                        let accent = profileColor(profile.name)
                        HStack(spacing: 8) {
                            Button {
                                Task { await appState.toggleProfile(profile.name) }
                            } label: {
                                HStack(spacing: 6) {
                                    Image(systemName: profile.active ? "checkmark.square.fill" : "square")
                                        .font(.system(size: 12))
                                        .foregroundStyle(
                                            profile.active
                                                ? accent
                                                : Color.secondary.opacity(0.6)
                                        )
                                    Text(profile.name)
                                        .font(.system(size: 12, weight: .medium))
                                        .foregroundStyle(profile.active ? Color.skText : Color.skMuted)
                                    Text("\(profile.totalCount)")
                                        .font(.system(size: 10, design: .monospaced))
                                        .foregroundStyle(Color.skMuted)
                                }
                            }
                            .buttonStyle(.plain)

                            Spacer()

                            if profile.name == "shared" {
                                Label("Git", systemImage: "arrow.triangle.branch")
                                    .font(.system(size: 10, weight: .semibold))
                                    .foregroundStyle(accent)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 3)
                                    .background(
                                        accent.opacity(0.15),
                                        in: Capsule()
                                    )
                                    .help("Shared profile always syncs to Git across your Macs")
                            } else {
                                Menu {
                                    Button {
                                        Task { await appState.setProfileMode(profile.name, localOnly: true) }
                                    } label: {
                                        if profile.localOnly {
                                            Label("Local to this Mac only", systemImage: "checkmark")
                                        } else {
                                            Text("Local to this Mac only")
                                        }
                                    }
                                    Button {
                                        Task { await appState.setProfileMode(profile.name, localOnly: false) }
                                    } label: {
                                        if !profile.localOnly {
                                            Label("Sync via Git (across Macs)", systemImage: "checkmark")
                                        } else {
                                            Text("Sync via Git (across Macs)")
                                        }
                                    }
                                } label: {
                                    Label(
                                        profile.localOnly ? "Local" : "Git",
                                        systemImage: profile.localOnly ? "laptopcomputer" : "arrow.triangle.branch"
                                    )
                                    .font(.system(size: 10, weight: .semibold))
                                    .foregroundStyle(accent)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 3)
                                    .background(
                                        accent.opacity(0.15),
                                        in: Capsule()
                                    )
                                }
                                .menuStyle(.borderlessButton)
                                .fixedSize()
                                .help("Choose whether '\(profile.name)' stays local to this Mac or syncs via Git")
                            }
                        }
                        .padding(.vertical, 1)
                    }
                }

                HStack {
                    Text("New items default to")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                    Spacer()
                    Menu(status.defaultProfile) {
                        ForEach(status.profiles) { profile in
                            Button(profile.name) {
                                Task { await appState.setDefaultProfile(profile.name) }
                            }
                        }
                    }
                    .controlSize(.small)
                }
            }

            Divider()

            // Connected Harnesses
            VStack(alignment: .leading, spacing: 8) {
                Text("Harnesses")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.skMuted)
                    .textCase(.uppercase)

                ForEach(status.harnesses) { h in
                    HStack(spacing: 8) {
                        Button {
                            Task { await appState.toggleHarness(h.harness) }
                        } label: {
                            Image(systemName: h.enabled ? "checkmark.square.fill" : "square")
                                .font(.system(size: 12))
                                .foregroundStyle(
                                    h.enabled
                                        ? Color(red: 0.06, green: 0.46, blue: 0.43)
                                        : Color.secondary.opacity(0.6)
                                )
                        }
                        .buttonStyle(.plain)
                        .help(h.enabled ? "Disable \(h.displayName) on this Mac" : "Enable \(h.displayName) on this Mac")

                        Text(h.displayName)
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(h.enabled ? Color.skText : Color.skMuted)
                        Spacer()
                        if h.enabled {
                            Text("\(h.skillCount) skills · \(h.ruleCount) rules · \(h.mcpCount) MCPs")
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(Color.skMuted)
                        } else if h.detected {
                            Text("Paused")
                                .font(.system(size: 11))
                                .foregroundStyle(Color.skMuted)
                        } else {
                            Text("Not installed")
                                .font(.system(size: 11))
                                .foregroundStyle(Color.skMuted)
                        }
                    }
                    .padding(.vertical, 2)
                }
            }

            if let remote = status.gitRemote, !remote.isEmpty {
                Divider()
                HStack(spacing: 6) {
                    Image(systemName: "arrow.triangle.branch")
                        .font(.system(size: 11))
                        .foregroundStyle(profileColor("shared"))
                    Text(remote)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(Color.skMuted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer()
                    Button("Switch") {
                        Task { await appState.disconnectGit(logout: true) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                    .help("Disconnect this repo and switch to a different GitHub account or URL")
                }
            } else if !appState.promptConnectGit {
                Divider()
                connectGitCard(compactBanner: false)
            }
        }
        .padding(.horizontal, 14)
        .padding(.bottom, 12)
    }

    // MARK: - Hand off tab

    private var handoffSection: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Switch AI tools mid-task: pick a session, click Hand off, then paste into the other tool as your first message.")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(Color.skText)
                .fixedSize(horizontal: false, vertical: true)

            ForEach(appState.handoffWarnings.prefix(2)) { warning in
                HStack(alignment: .top, spacing: 7) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.system(size: 11))
                    Text("\(warning.message) Hand it off?")
                        .font(.system(size: 11, weight: .semibold))
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
                .foregroundStyle(Self.warningText)
                .padding(.horizontal, 9)
                .padding(.vertical, 7)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.orange.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.orange.opacity(0.35)))
            }

            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text("Recent sessions")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(Color.skMuted)
                        .textCase(.uppercase)
                    Spacer()
                    if appState.isLoadingHandoffs {
                        ProgressView()
                            .controlSize(.mini)
                    } else {
                        Button {
                            Task { await appState.refreshHandoffs() }
                        } label: {
                            Image(systemName: "arrow.clockwise")
                                .font(.system(size: 11))
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(Color.skMuted)
                        .help("Reload sessions")
                    }
                }

                if appState.handoffSessions.isEmpty && !appState.isLoadingHandoffs {
                    Text("No sessions in the last 7 days.")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                }

                ScrollView {
                    VStack(alignment: .leading, spacing: 5) {
                        let featured = featuredHandoffId
                        ForEach(appState.handoffSessions) { session in
                            handoffRow(session, featured: session.id == featured)
                        }
                    }
                }
                .frame(minHeight: 120, maxHeight: .infinity)
            }

            Divider()

            VStack(alignment: .leading, spacing: 6) {
                Text("Hand off from")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.skMuted)
                    .textCase(.uppercase)
                ForEach(AppState.handoffHarnessOptions, id: \.id) { option in
                    let on = appState.isHandoffHarnessOn(option.id)
                    HStack(spacing: 8) {
                        Button {
                            Task { await appState.toggleHandoffHarness(option.id) }
                        } label: {
                            Image(systemName: on ? "checkmark.square.fill" : "square")
                                .font(.system(size: 12))
                                .foregroundStyle(
                                    on ? Color(red: 0.06, green: 0.46, blue: 0.43) : Color.secondary.opacity(0.6)
                                )
                        }
                        .buttonStyle(.plain)
                        .help(on ? "Stop handing off from \(option.name)" : "Hand off from \(option.name)")
                        Text(option.name)
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(on ? Color.skText : Color.skMuted)
                    }
                }
                Text("Separate from sync. A handoff saves .samekit/handoff.md in the project and copies a resume prompt to paste into the next harness.")
                    .font(.system(size: 11))
                    .foregroundStyle(Color.skMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(.horizontal, 14)
        .padding(.bottom, 12)
    }

    /// The session whose Hand off button stands out: the first one with a context or rate-limit
    /// warning, otherwise the most recent session that can be handed off.
    private var featuredHandoffId: String? {
        let usable = appState.handoffSessions.filter(canHandOff)
        for warning in appState.handoffWarnings {
            if let s = usable.first(where: { $0.harness == warning.harness && $0.sessionId == warning.sessionId }) {
                return s.id
            }
        }
        return usable.first?.id
    }

    private func canHandOff(_ session: HandoffSession) -> Bool {
        !session.current && session.projectExists && session.error == nil
    }

    private static let handoffGreen = Color(red: 0.12, green: 0.72, blue: 0.48)
    private static let warningText = Color(red: 0.80, green: 0.52, blue: 0.02)

    private func handoffRow(_ session: HandoffSession, featured: Bool) -> some View {
        let warned = appState.handoffWarnings.contains {
            $0.harness == session.harness && $0.sessionId == session.sessionId
        }
        return HStack(alignment: .center, spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(session.projectName)
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(session.projectExists ? Color.skText : Color.skMuted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Text(session.harnessName)
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                        .lineLimit(1)
                }
                Text(handoffDetail(session))
                    .font(.system(size: 11))
                    .foregroundStyle(warned ? Self.warningText : Color.skMuted)
                    .lineLimit(1)
            }
            Spacer(minLength: 6)
            handoffButton(session, featured: featured)
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 6)
        .background(
            featured ? Self.handoffGreen.opacity(0.08) : Color.primary.opacity(0.035),
            in: RoundedRectangle(cornerRadius: 8)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(featured ? Self.handoffGreen.opacity(0.55) : Color.primary.opacity(0.10))
        )
    }

    @ViewBuilder
    private func handoffButton(_ session: HandoffSession, featured: Bool) -> some View {
        let button = Button(handoffButtonTitle(session.sessionId)) {
            Task { await appState.handOff(sessionId: session.sessionId, project: session.project) }
        }
        .controlSize(.small)
        .disabled(appState.handoffInProgress != nil || !session.projectExists || session.error != nil)
        .help(handoffHelp(session))
        if featured {
            button.buttonStyle(.borderedProminent)
                    .foregroundStyle(.white).tint(Self.handoffGreen)
        } else {
            button.buttonStyle(.bordered)
        }
    }

    private func handoffButtonTitle(_ sessionId: String) -> String {
        if appState.handoffInProgress == sessionId { return "Writing…" }
        if appState.recentlyCopied == sessionId { return "Copied ✓" }
        return "Hand off"
    }

    private func updateCard(_ update: AvailableUpdate) -> some View {
        let blue = Color.accentColor
        return HStack(alignment: .top, spacing: 8) {
            Image(systemName: "arrow.down.circle.fill")
                .foregroundStyle(blue)
                .font(.system(size: 14))
            VStack(alignment: .leading, spacing: 4) {
                Text("SameKit \(update.version) is available")
                    .font(.system(size: 12, weight: .semibold))
                if appState.isUpdating {
                    HStack(spacing: 6) {
                        ProgressView().controlSize(.mini)
                        Text("Updating… SameKit will close and reopen.")
                            .font(.system(size: 11))
                    }
                } else {
                    Text("You have \(UpdateChecker.currentVersion).")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                    HStack(spacing: 6) {
                        Button(appState.updateInstallsWithHomebrew ? "Update" : "Download") {
                            appState.installUpdate()
                        }
                        .buttonStyle(.borderedProminent)
                    .foregroundStyle(.white)
                        .controlSize(.small)
                        .help(appState.updateInstallsWithHomebrew
                              ? "Update with Homebrew, then reopen SameKit"
                              : "Open the release page to download it")
                        Button("What's new") {
                            NSWorkspace.shared.open(update.releaseURL)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }
            }
            Spacer()
            if !appState.isUpdating {
                Button {
                    appState.postponeUpdate()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .semibold))
                }
                .buttonStyle(.plain)
                .foregroundStyle(Color.skMuted)
                .help("Later")
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(blue.opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(blue.opacity(0.35), lineWidth: 1))
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func handoffBanner(_ handoff: HandoffConfirmation) -> some View {
        let green = Color(red: 0.06, green: 0.55, blue: 0.35)
        return HStack(alignment: .top, spacing: 8) {
            Image(systemName: "checkmark.circle.fill")
                .foregroundStyle(green)
                .font(.system(size: 14))
            VStack(alignment: .leading, spacing: 4) {
                Text("Copied the \(handoff.projectName) handoff")
                    .font(.system(size: 12, weight: .semibold))
                Text("Open another AI tool in \(handoff.projectName) and paste (⌘V) as your first message.")
                    .font(.system(size: 11))
                    .foregroundStyle(Color.skText)
                    .fixedSize(horizontal: false, vertical: true)
                if handoff.handoffPath != nil {
                    Button("Show file") {
                        appState.revealHandoffFile()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                    .help("Show .samekit/handoff.md in Finder")
                }
            }
            Spacer()
            Button {
                appState.lastHandoff = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
            }
            .buttonStyle(.plain)
            .foregroundStyle(Color.skMuted)
            .help("Dismiss")
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(green.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(green.opacity(0.35), lineWidth: 1))
        .padding(.horizontal, 14)
        .padding(.top, 10)
    }

    private func handoffDetail(_ session: HandoffSession) -> String {
        let rel = RelativeDateTimeFormatter()
        rel.unitsStyle = .abbreviated
        var parts = [rel.localizedString(for: Date(timeIntervalSince1970: TimeInterval(session.modified)), relativeTo: Date())]
        if let pct = session.contextPercent {
            parts.append("\(pct)% context")
        }
        if let rate = session.rateLimitPercent {
            parts.append("\(Int(rate.rounded()))% rate limit")
        }
        if session.current {
            parts.append("this session")
        }
        if session.error != nil {
            parts.append("unreadable")
        } else if !session.projectExists {
            parts.append("folder not found")
        }
        if let title = session.title, !title.isEmpty {
            parts.append(title)
        }
        return parts.joined(separator: " · ")
    }

    private func handoffHelp(_ session: HandoffSession) -> String {
        if let error = session.error {
            return "Couldn't read this session: \(error)"
        }
        if !session.projectExists {
            return "The project folder isn't there anymore. If it moved, run `samekit handoff --session \(session.sessionId.prefix(8))` in its new folder."
        }
        return handoffTooltip
    }

    /// Kept short: popover tooltips show unreliably, so the tab's intro line explains the steps.
    private let handoffTooltip = "Copy a resume prompt for another AI tool"

    private func connectGitCard(compactBanner: Bool) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "arrow.triangle.branch")
                    .font(.system(size: 11))
                    .foregroundStyle(profileColor("shared"))
                Text("Connect Private Git Sync")
                    .font(.system(size: 11, weight: .semibold))
                Spacer()
                if compactBanner {
                    Button {
                        appState.promptConnectGit = false
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 11))
                            .foregroundStyle(Color.skMuted)
                    }
                    .buttonStyle(.plain)
                }
            }

            Text("Sign in to your personal GitHub.com account (stored isolated in ~/.samekit/gh-auth so your work git and gh stay untouched), or paste any private Git URL.")
                .font(.system(size: 11))
                .foregroundStyle(Color.skMuted)
                .fixedSize(horizontal: false, vertical: true)

            if let gh = appState.ghAuth, gh.authenticated, let user = gh.username {
                HStack(spacing: 6) {
                    Button {
                        Task { await appState.connectWithGitHub() }
                    } label: {
                        HStack(spacing: 5) {
                            if appState.isConnectingGit {
                                ProgressView().controlSize(.mini)
                            }
                            Text(appState.isConnectingGit ? "Connecting..." : "Connect @\(user)/samekit-store")
                                .font(.system(size: 11, weight: .semibold))
                        }
                        .foregroundStyle(syncButtonForeground)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 4)
                        .background(syncButtonBackground, in: RoundedRectangle(cornerRadius: 6))
                    }
                    .buttonStyle(.plain)
                    .disabled(appState.isConnectingGit)

                    Button("Switch") {
                        Task {
                            await appState.disconnectGit(logout: true)
                            appState.openGitHubLoginInTerminal()
                        }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button(showCustomURLInput ? "Hide URL" : "Use URL") {
                        showCustomURLInput.toggle()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            } else if let gh = appState.ghAuth, gh.ghInstalled {
                HStack(spacing: 6) {
                    Button {
                        appState.openGitHubLoginInTerminal()
                    } label: {
                        Text("Sign in to Personal GitHub")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(syncButtonForeground)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 4)
                            .background(syncButtonBackground, in: RoundedRectangle(cornerRadius: 6))
                    }
                    .buttonStyle(.plain)

                    Button("Recheck") {
                        Task { await appState.refreshGhAuth() }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button("Use URL") {
                        showCustomURLInput.toggle()
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: 11))
                    .foregroundStyle(Color.skMuted)
                }
            }

            if showCustomURLInput || appState.ghAuth?.ghInstalled != true {
                HStack(spacing: 6) {
                    TextField("https://github.com/you/samekit-store.git", text: $customRemoteURL)
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 11))

                    Button("Connect") {
                        let url = customRemoteURL
                        Task { await appState.connectWithCustomURL(url) }
                    }
                    .buttonStyle(.borderedProminent)
                    .foregroundStyle(.white)
                    .tint(profileColor("shared"))
                    .controlSize(.small)
                    .disabled(customRemoteURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || appState.isConnectingGit)
                }
            }
        }
        .padding(compactBanner ? 12 : 10)
        .background(
            profileColor("shared").opacity(0.09),
            in: RoundedRectangle(cornerRadius: compactBanner ? 0 : 8)
        )
    }

    /// `fill` stretches the list to the bottom of the tab; the invisible sizing copy keeps
    /// its fixed height, so it doesn't grow the popover.
    private func librarySection(status: StatusReport, fill: Bool = false) -> some View {
        let localProfile = appState.primaryLocalProfile
        let filtered = appState.libraryRows.filter { row in
            let matchesKind = libraryFilter.kindKey == nil || row.kind == libraryFilter.kindKey
            let matchesSearch = searchText.isEmpty
                || row.name.localizedCaseInsensitiveContains(searchText)
                || row.kind.localizedCaseInsensitiveContains(searchText)
                || row.profile.localizedCaseInsensitiveContains(searchText)
            return matchesKind && matchesSearch
        }

        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 6) {
                ForEach(LibraryFilter.allCases, id: \.self) { filter in
                    Button {
                        libraryFilter = filter
                    } label: {
                        Text(filter.rawValue)
                            .font(.system(size: 11, weight: .medium))
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(
                                libraryFilter == filter
                                    ? Color(red: 0.06, green: 0.46, blue: 0.43).opacity(0.18)
                                    : Color.primary.opacity(0.05),
                                in: Capsule()
                            )
                    }
                    .buttonStyle(.plain)
                }
                Spacer()
            }

            if let plural = libraryFilter.cliPlural, !filtered.isEmpty {
                HStack(spacing: 6) {
                    Text("Move all \(plural):")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.skMuted)
                    Spacer()
                    Button("All to shared") {
                        Task { await appState.moveAll(kind: plural, to: "shared") }
                    }
                    .buttonStyle(.bordered)
                    .tint(profileColor("shared"))
                    .controlSize(.mini)

                    Button("All to \(localProfile)") {
                        Task { await appState.moveAll(kind: plural, to: localProfile) }
                    }
                    .buttonStyle(.bordered)
                    .tint(profileColor(localProfile))
                    .controlSize(.mini)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(Color.primary.opacity(0.035), in: RoundedRectangle(cornerRadius: 6))
            }

            TextField("Filter skills, rules, MCPs...", text: $searchText)
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 11))

            if filtered.isEmpty {
                Text("No matching items in store.")
                    .font(.system(size: 11))
                    .foregroundStyle(Color.skMuted)
                    .frame(maxWidth: .infinity, minHeight: 160, alignment: .center)
            } else {
                ScrollView(.vertical) {
                    LazyVStack(alignment: .leading, spacing: 6) {
                        ForEach(filtered) { row in
                            HStack(spacing: 8) {
                                Image(systemName: row.symbolName)
                                    .font(.system(size: 11))
                                    .foregroundStyle(Color(red: 0.06, green: 0.46, blue: 0.43))
                                    .frame(width: 15)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(row.name)
                                        .font(.system(size: 12, weight: .medium))
                                        .lineLimit(1)
                                    Text(row.kind)
                                        .font(.system(size: 11))
                                        .foregroundStyle(Color.skMuted)
                                }
                                Spacer()

                                // One-click inline switch between `shared` (Git) and this Mac's local profile (`work`/`personal`).
                                HStack(spacing: 2) {
                                    profileTogglePill(
                                        title: "shared",
                                        selected: row.profile == "shared"
                                    ) {
                                        Task { await appState.moveItem(row.key, to: "shared") }
                                    }
                                    profileTogglePill(
                                        title: localProfile,
                                        selected: row.profile == localProfile
                                    ) {
                                        Task { await appState.moveItem(row.key, to: localProfile) }
                                    }
                                }
                                .padding(2)
                                .background(Color.primary.opacity(0.05), in: Capsule())

                                Button {
                                    Task { await appState.ignoreItem(row.key) }
                                } label: {
                                    Image(systemName: "eye.slash")
                                        .font(.system(size: 10))
                                        .foregroundStyle(Color.skMuted)
                                }
                                .buttonStyle(.plain)
                                .help("Ignore \(row.key) on this Mac")
                            }
                            .padding(.vertical, 2)
                        }
                    }
                    .padding(.trailing, 4)
                }
                .frame(minHeight: 120, maxHeight: fill ? .infinity : 310)
            }

            if !status.ignoredItems.isEmpty {
                Divider()
                Text("Ignored on this Mac")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.skMuted)
                    .textCase(.uppercase)

                ForEach(status.ignoredItems, id: \.self) { item in
                    HStack {
                        Text(item)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(Color.skMuted)
                        Spacer()
                        Button("Restore") {
                            Task { await appState.restoreIgnoredItem(item) }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.mini)
                    }
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.bottom, 12)
        .frame(maxHeight: fill ? .infinity : nil, alignment: .top)
    }

    private func profileColor(_ profile: String) -> Color {
        switch profile.lowercased() {
        case "shared":
            // Brand green (emerald)
            return Color(red: 0.12, green: 0.72, blue: 0.48)
        case "work":
            // Brand yellow (amber)
            return Color(red: 0.92, green: 0.68, blue: 0.08)
        case "personal":
            // Brand purple (violet)
            return Color(red: 0.58, green: 0.38, blue: 0.96)
        default:
            // Secondary / custom profile (e.g. personal-2): brand teal
            return Color(red: 0.08, green: 0.72, blue: 0.66)
        }
    }

    private func profilePillForeground(_ profile: String) -> Color {
        profile.lowercased() == "work"
            ? Color(red: 0.10, green: 0.08, blue: 0.02)
            : .white
    }

    private func profileTogglePill(
        title: String,
        selected: Bool,
        action: @escaping () -> Void
    ) -> some View {
        let fill = profileColor(title)
        return Button(action: action) {
            Text(title)
                .font(.system(size: 10, weight: selected ? .semibold : .regular))
                .foregroundStyle(selected ? profilePillForeground(title) : Color.skMuted)
                .padding(.horizontal, 7)
                .padding(.vertical, 2)
                .background(
                    selected ? fill : Color.clear,
                    in: Capsule()
                )
        }
        .buttonStyle(.plain)
    }

    private var footerBar: some View {
        HStack(spacing: 10) {
            Toggle("Auto-sync", isOn: $appState.autoSyncEnabled)
                .toggleStyle(.checkbox)
                .font(.system(size: 11))

            Toggle(
                "Open at login",
                isOn: Binding(
                    get: { appState.launchAtLogin },
                    set: { appState.toggleLaunchAtLogin($0) }
                )
            )
            .toggleStyle(.checkbox)
            .font(.system(size: 11))

            Spacer()

            Button("Open store") {
                appState.openStoreInFinder()
            }
            .buttonStyle(.plain)
            .font(.system(size: 11))
            .foregroundStyle(Color.skMuted)

            Button("Quit") {
                NSApplication.shared.terminate(nil)
            }
            .buttonStyle(.plain)
            .font(.system(size: 11))
            .foregroundStyle(Color.skMuted)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
    }
}
