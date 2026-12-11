import Foundation

struct ConflictSide: Codable, Identifiable, Hashable {
    var id: String { "\(source)-\(hash)" }
    let source: String
    let hash: String
}

struct ConflictRecord: Codable, Identifiable, Hashable {
    var id: String { item }
    let item: String
    let profile: String
    let sides: [ConflictSide]
    let detectedAt: UInt64

    enum CodingKeys: String, CodingKey {
        case item, profile, sides
        case detectedAt = "detected_at"
    }
}

struct OauthReminder: Codable, Identifiable, Hashable {
    var id: String { "\(harness):\(server)" }
    let harness: String
    let server: String
    let url: String

    var harnessDisplayName: String {
        switch harness {
        case "antigravity": return "Antigravity"
        case "claude": return "Claude Code"
        case "cursor": return "Grok Build"
        case "codex": return "Codex CLI"
        case "gemini": return "Gemini CLI"
        default: return harness.capitalized
        }
    }
}

struct MissingSecret: Codable, Identifiable, Hashable {
    var id: String { "\(server):\(secretName)" }
    let server: String
    let secretName: String

    enum CodingKeys: String, CodingKey {
        case server
        case secretName = "secret_name"
    }
}

struct SyncAction: Codable, Identifiable, Hashable {
    var id: String { "\(action):\(item):\(detail)" }
    let item: String
    let profile: String
    let action: String
    let detail: String
}

struct SyncReport: Codable {
    let dryRun: Bool
    let gitPulled: Bool
    let gitPushed: Bool
    let actions: [SyncAction]
    let conflicts: [ConflictRecord]
    let oauthReminders: [OauthReminder]
    let missingSecrets: [MissingSecret]
    let warnings: [String]

    enum CodingKeys: String, CodingKey {
        case actions, conflicts, warnings
        case dryRun = "dry_run"
        case gitPulled = "git_pulled"
        case gitPushed = "git_pushed"
        case oauthReminders = "oauth_reminders"
        case missingSecrets = "missing_secrets"
    }
}

struct HarnessStatus: Codable, Identifiable, Hashable {
    var id: String { harness }
    let harness: String
    let displayName: String
    let detected: Bool
    let enabled: Bool
    let skillCount: Int
    let ruleCount: Int
    let mcpCount: Int

    enum CodingKeys: String, CodingKey {
        case harness, detected, enabled
        case displayName = "display_name"
        case skillCount = "skill_count"
        case ruleCount = "rule_count"
        case mcpCount = "mcp_count"
    }
}

struct ProfileSummary: Codable, Identifiable, Hashable {
    var id: String { name }
    let name: String
    let active: Bool
    let isDefault: Bool
    let localOnly: Bool
    let skills: [String]
    let rules: [String]
    let mcps: [String]

    enum CodingKeys: String, CodingKey {
        case name, active, skills, rules, mcps
        case isDefault = "is_default"
        case localOnly = "local_only"
    }

    var totalCount: Int {
        skills.count + rules.count + mcps.count
    }
}

struct StatusReport: Codable {
    let machineName: String
    let activeProfiles: [String]
    let defaultProfile: String
    let gitRemote: String?
    let lastSyncEpoch: UInt64?
    let lastSyncStatus: String
    let harnesses: [HarnessStatus]
    let profiles: [ProfileSummary]
    let conflicts: [ConflictRecord]
    let oauthReminders: [OauthReminder]
    let missingSecrets: [MissingSecret]
    let ignoredItems: [String]

    enum CodingKeys: String, CodingKey {
        case harnesses, profiles, conflicts
        case machineName = "machine_name"
        case activeProfiles = "active_profiles"
        case defaultProfile = "default_profile"
        case gitRemote = "git_remote"
        case lastSyncEpoch = "last_sync_epoch"
        case lastSyncStatus = "last_sync_status"
        case oauthReminders = "oauth_reminders"
        case missingSecrets = "missing_secrets"
        case ignoredItems = "ignored_items"
    }
}

struct LibraryItemRow: Identifiable, Hashable {
    var id: String { "\(profile):\(key)" }
    let kind: String
    let name: String
    let profile: String

    var key: String { "\(kind):\(name)" }

    var symbolName: String {
        switch kind {
        case "skill": return "sparkles"
        case "rule": return "doc.text"
        case "mcp": return "powerplug.fill"
        default: return "square"
        }
    }
}

struct GhAuthInfo: Codable {
    let ghInstalled: Bool
    let authenticated: Bool
    let username: String?
    let globalGithubUsername: String?

    enum CodingKeys: String, CodingKey {
        case username
        case ghInstalled = "gh_installed"
        case authenticated
        case globalGithubUsername = "global_github_username"
    }
}

struct ConnectReport: Codable {
    let remoteUrl: String
    let createdRepo: Bool
    let pulled: Bool
    let pushed: Bool
    let autoEnabledGitProfiles: [String]

    enum CodingKeys: String, CodingKey {
        case pulled, pushed
        case remoteUrl = "remote_url"
        case createdRepo = "created_repo"
        case autoEnabledGitProfiles = "auto_enabled_git_profiles"
    }
}
