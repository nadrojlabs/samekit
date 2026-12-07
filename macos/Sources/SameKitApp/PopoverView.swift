import SwiftUI

private enum PopoverTab: String, CaseIterable {
    case overview = "Overview"
    case library = "Library"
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
    @ObservedObject var appState: AppState
    @State private var selectedTab: PopoverTab = .overview
    @State private var libraryFilter: LibraryFilter = .all
    @State private var searchText = ""
    @State private var secretDrafts: [String: String] = [:]

    // Onboarding state when SameKit is not yet initialized on this Mac.
    @State private var initRemote = ""
    @State private var initPreset = "personal"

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

                if appState.attentionCount > 0 {
                    attentionSection(status: status)
                    Divider()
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

                switch selectedTab {
                case .overview:
                    overviewSection(status: status)
                case .library:
                    librarySection(status: status)
                }
            } else if let err = appState.errorMessage {
                errorBanner(err)
                Spacer(minLength: 40)
            } else {
                VStack(spacing: 8) {
                    ProgressView()
                    Text("Reading harnesses...")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, minHeight: 140)
            }

            Divider()
            footerBar
        }
        .frame(width: 390)
        .onAppear {
            Task { await appState.refreshStatus() }
        }
    }

    private var headerBar: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text("SameKit")
                        .font(.system(size: 14, weight: .semibold))
                    if let status = appState.status {
                        statusPill(status)
                    }
                }
                if let note = appState.lastActionNote {
                    Text(note)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                } else if let status = appState.status {
                    Text(headerSubtitle(status))
                        .font(.caption)
                        .foregroundStyle(.secondary)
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
                        .font(.system(size: 12, weight: .medium))
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
            }
            .buttonStyle(.borderedProminent)
            .tint(Color(red: 0.06, green: 0.46, blue: 0.43))
            .disabled(appState.isSyncing || !appState.isInitialized)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
    }

    @ViewBuilder
    private func statusPill(_ status: StatusReport) -> some View {
        let hasIssue = !status.conflicts.isEmpty || !status.missingSecrets.isEmpty
        let color: Color = hasIssue ? .orange : Color(red: 0.06, green: 0.46, blue: 0.43)
        Text(status.lastSyncStatus)
            .font(.system(size: 10, weight: .medium))
            .foregroundStyle(color)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(color.opacity(0.14), in: Capsule())
    }

    private func headerSubtitle(_ status: StatusReport) -> String {
        if let epoch = status.lastSyncEpoch {
            let date = Date(timeIntervalSince1970: TimeInterval(epoch))
            let rel = RelativeDateTimeFormatter()
            rel.unitsStyle = .abbreviated
            return "\(status.machineName) · \(rel.localizedString(for: date, relativeTo: Date()))"
        }
        return status.machineName
    }

    private func errorBanner(_ message: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "exclamationmark.circle.fill")
                .foregroundStyle(.red)
                .font(.caption)
                .padding(.top, 1)
            Text(message)
                .font(.caption)
                .foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer()
            Button {
                appState.errorMessage = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.caption2)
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
            Text("Choose which profile layer this Mac uses, and optionally connect your private Git sync repo.")
                .font(.caption)
                .foregroundStyle(.secondary)

            Picker("Machine role", selection: $initPreset) {
                Text("Personal Mac (shared + personal)").tag("personal")
                Text("Work Mac (shared + work, new items stay in work)").tag("work")
            }
            .pickerStyle(.radioGroup)
            .font(.callout)

            TextField("Private Git repo URL (optional)", text: $initRemote)
                .textFieldStyle(.roundedBorder)
                .font(.caption)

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
                Text("Initialize SameKit")
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .tint(Color(red: 0.06, green: 0.46, blue: 0.43))
            .disabled(appState.isSyncing)
        }
        .padding(16)
    }

    private func attentionSection(status: StatusReport) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Needs attention")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(.secondary)
                .textCase(.uppercase)

            ForEach(status.conflicts) { conflict in
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(.orange)
                            .font(.caption)
                        Text("Conflict: \(conflict.item)")
                            .font(.caption.weight(.semibold))
                    }
                    HStack(spacing: 6) {
                        Text("Keep:")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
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
                            .font(.caption)
                        Text("\(missing.secretName) (mcp:\(missing.server))")
                            .font(.caption.weight(.medium))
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
                        .font(.caption)

                        Button("Save") {
                            let val = secretDrafts[missing.secretName] ?? ""
                            secretDrafts[missing.secretName] = ""
                            Task { await appState.saveSecret(name: missing.secretName, value: val) }
                        }
                        .buttonStyle(.borderedProminent)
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
                        .font(.caption)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("\(oauth.server) in \(oauth.harnessDisplayName)")
                            .font(.caption.weight(.semibold))
                        Text(oauthActionHint(oauth))
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer()
                    Button(oauthButtonTitle(oauth)) {
                        appState.signInToOauth(oauth)
                    }
                    .buttonStyle(.borderedProminent)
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
            return "Open Settings > MCP in Cursor to connect"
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
                    .foregroundStyle(.secondary)
                    .textCase(.uppercase)

                VStack(spacing: 6) {
                    ForEach(status.profiles) { profile in
                        HStack(spacing: 8) {
                            Button {
                                Task { await appState.toggleProfile(profile.name) }
                            } label: {
                                HStack(spacing: 6) {
                                    Image(systemName: profile.active ? "checkmark.square.fill" : "square")
                                        .font(.system(size: 12))
                                        .foregroundStyle(
                                            profile.active
                                                ? Color(red: 0.06, green: 0.46, blue: 0.43)
                                                : Color.secondary.opacity(0.6)
                                        )
                                    Text(profile.name)
                                        .font(.system(size: 12, weight: .medium))
                                        .foregroundStyle(profile.active ? .primary : .secondary)
                                    Text("\(profile.totalCount)")
                                        .font(.system(size: 10, design: .monospaced))
                                        .foregroundStyle(.secondary)
                                }
                            }
                            .buttonStyle(.plain)

                            Spacer()

                            if profile.name == "shared" {
                                Label("Git", systemImage: "arrow.triangle.branch")
                                    .font(.system(size: 10, weight: .medium))
                                    .foregroundStyle(Color(red: 0.06, green: 0.46, blue: 0.43))
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 3)
                                    .background(
                                        Color(red: 0.06, green: 0.46, blue: 0.43).opacity(0.12),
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
                                    .font(.system(size: 10, weight: .medium))
                                    .foregroundStyle(
                                        profile.localOnly
                                            ? Color.secondary
                                            : Color(red: 0.06, green: 0.46, blue: 0.43)
                                    )
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 3)
                                    .background(
                                        profile.localOnly
                                            ? Color.primary.opacity(0.06)
                                            : Color(red: 0.06, green: 0.46, blue: 0.43).opacity(0.12),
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
                        .font(.caption)
                        .foregroundStyle(.secondary)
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
                    .foregroundStyle(.secondary)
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
                            .foregroundStyle(h.enabled ? .primary : .secondary)
                        Spacer()
                        if h.enabled {
                            Text("\(h.skillCount) skills · \(h.ruleCount) rules · \(h.mcpCount) MCPs")
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(.secondary)
                        } else if h.detected {
                            Text("Paused")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        } else {
                            Text("Not installed")
                                .font(.caption)
                                .foregroundStyle(.tertiary)
                        }
                    }
                    .padding(.vertical, 2)
                }
            }

            if let remote = status.gitRemote, !remote.isEmpty {
                Divider()
                HStack(spacing: 6) {
                    Image(systemName: "arrow.triangle.branch")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text(remote)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.bottom, 12)
    }

    private func librarySection(status: StatusReport) -> some View {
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
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                    Spacer()
                    Button("All to shared") {
                        Task { await appState.moveAll(kind: plural, to: "shared") }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)

                    Button("All to \(localProfile)") {
                        Task { await appState.moveAll(kind: plural, to: localProfile) }
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .background(Color.primary.opacity(0.035), in: RoundedRectangle(cornerRadius: 6))
            }

            TextField("Filter skills, rules, MCPs...", text: $searchText)
                .textFieldStyle(.roundedBorder)
                .font(.caption)

            if filtered.isEmpty {
                Text("No matching items in store.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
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
                                        .font(.caption2)
                                        .foregroundStyle(.secondary)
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
                                        .foregroundStyle(.secondary)
                                }
                                .buttonStyle(.plain)
                                .help("Ignore \(row.key) on this Mac")
                            }
                            .padding(.vertical, 2)
                        }
                    }
                    .padding(.trailing, 4)
                }
                .frame(height: 310)
            }

            if !status.ignoredItems.isEmpty {
                Divider()
                Text("Ignored on this Mac")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .textCase(.uppercase)

                ForEach(status.ignoredItems, id: \.self) { item in
                    HStack {
                        Text(item)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(.secondary)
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
    }

    private func profileTogglePill(
        title: String,
        selected: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 10, weight: selected ? .semibold : .regular))
                .foregroundStyle(selected ? .white : .secondary)
                .padding(.horizontal, 7)
                .padding(.vertical, 2)
                .background(
                    selected
                        ? Color(red: 0.06, green: 0.46, blue: 0.43)
                        : Color.clear,
                    in: Capsule()
                )
        }
        .buttonStyle(.plain)
    }

    private var footerBar: some View {
        HStack(spacing: 10) {
            Toggle("Auto-sync", isOn: $appState.autoSyncEnabled)
                .toggleStyle(.checkbox)
                .font(.caption)

            Toggle(
                "Login",
                isOn: Binding(
                    get: { appState.launchAtLogin },
                    set: { appState.toggleLaunchAtLogin($0) }
                )
            )
            .toggleStyle(.checkbox)
            .font(.caption)

            Spacer()

            Button("Store") {
                appState.openStoreInFinder()
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(.secondary)

            Button("Quit") {
                NSApplication.shared.terminate(nil)
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
    }
}
