import Foundation

/// A newer SameKit release than the one running.
struct AvailableUpdate: Equatable {
    let version: String
    let releaseURL: URL
}

/// Decides when to look for a new release and when to show or announce one.
struct UpdateSchedule {
    /// How old the last answer may be before the menu, or the background timer, asks again.
    static let menuMaxAge: TimeInterval = 60 * 60
    static let backgroundMaxAge: TimeInterval = 3 * 60 * 60
    /// The timer only asks GitHub when a check is due, so it can tick often. That also retries
    /// soon after a failed check.
    static let tick: TimeInterval = 15 * 60
    /// Wi-Fi is usually not back the moment the Mac wakes.
    static let wakeDelay: TimeInterval = 15
    private static let retryAfter: TimeInterval = 60
    private static let laterLasts: TimeInterval = 24 * 60 * 60

    private var lastAnswer: Date?
    private var lastAttempt: Date?
    private var later: (version: String, at: Date)?

    func isDue(maxAge: TimeInterval, now: Date = Date()) -> Bool {
        Self.passed(Self.retryAfter, since: lastAttempt, now: now)
            && Self.passed(maxAge, since: lastAnswer, now: now)
    }

    mutating func started(now: Date = Date()) { lastAttempt = now }
    mutating func answered(now: Date = Date()) { lastAnswer = now }

    /// "Later" on the update card hides that version for a day.
    mutating func postpone(_ version: String, now: Date = Date()) { later = (version, now) }

    func isPostponed(_ version: String, now: Date = Date()) -> Bool {
        guard let later, later.version == version else { return false }
        return !Self.passed(Self.laterLasts, since: later.at, now: now)
    }

    /// Dates, not timers, so time asleep counts. A clock moved back counts as passed.
    private static func passed(_ interval: TimeInterval, since date: Date?, now: Date) -> Bool {
        guard let date else { return true }
        let elapsed = now.timeIntervalSince(date)
        return elapsed < 0 || elapsed >= interval
    }
}

/// Checks GitHub for the latest SameKit release and knows how this copy was installed.
enum UpdateChecker {
    static let latestReleaseAPI = URL(string: "https://api.github.com/repos/nadrojlabs/samekit/releases/latest")!
    static let homebrewCask = "nadrojlabs/tap/samekit"

    /// Shell script the Update button runs: `brew upgrade`, then reopen SameKit if the upgrade
    /// quit it. Arguments: brew path, cask, app bundle path, log file. macOS can briefly report
    /// a just-replaced app as missing its executable, so the reopen re-registers it and retries.
    static let relaunchHelper = """
    #!/bin/sh
    brew="$1"; cask="$2"; app="$3"; log="$4"
    "$brew" upgrade --cask "$cask" >>"$log" 2>&1
    status=$?
    [ "$status" -eq 0 ] || exit "$status"
    sleep 1
    # Still running: nothing was upgraded, or Homebrew already reopened it.
    if /usr/bin/pgrep -x SameKit >/dev/null 2>&1; then exit 0; fi
    lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
    [ -x "$lsregister" ] && "$lsregister" -f "$app" >/dev/null 2>&1
    i=0
    while [ "$i" -lt 10 ]; do
      if /usr/bin/pgrep -x SameKit >/dev/null 2>&1; then exit 0; fi
      if /usr/bin/open "$app" >>"$log" 2>&1; then
        echo "SameKit update helper: reopened $app" >>"$log"
        exit 0
      fi
      i=$((i + 1))
      sleep 1
    done
    echo "SameKit update helper: couldn't reopen $app; open it from Applications." >>"$log"
    exit 0
    """

    static var currentVersion: String {
        Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.0.0"
    }

    /// True when `candidate` (such as "v0.2.1" or "0.2.1") is a later version than `current`.
    static func isNewer(_ candidate: String, than current: String) -> Bool {
        let a = numericParts(candidate)
        let b = numericParts(current)
        for i in 0..<max(a.count, b.count) {
            let x = i < a.count ? a[i] : 0
            let y = i < b.count ? b[i] : 0
            if x != y { return x > y }
        }
        return false
    }

    private static func numericParts(_ version: String) -> [Int] {
        let trimmed = version.hasPrefix("v") ? String(version.dropFirst()) : version
        // "0.3.0-beta.1" compares as 0.3.0; GitHub's latest-release endpoint skips prereleases anyway.
        let core = trimmed.split(separator: "-").first.map(String.init) ?? trimmed
        return core.split(separator: ".").map { Int($0) ?? 0 }
    }

    private struct Release: Decodable {
        let tagName: String
        let htmlUrl: URL
        enum CodingKeys: String, CodingKey {
            case tagName = "tag_name"
            case htmlUrl = "html_url"
        }
    }

    /// The latest release if it is newer than the running app, otherwise nil. Throws when GitHub
    /// gave no usable answer, so the check is tried again soon.
    static func fetchUpdate() async throws -> AvailableUpdate? {
        var request = URLRequest(url: latestReleaseAPI, timeoutInterval: 15)
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("SameKit/\(currentVersion)", forHTTPHeaderField: "User-Agent")
        let (data, response) = try await URLSession.shared.data(for: request)
        guard (response as? HTTPURLResponse)?.statusCode == 200 else {
            throw URLError(.badServerResponse)
        }
        let release = try JSONDecoder().decode(Release.self, from: data)
        guard isNewer(release.tagName, than: currentVersion) else { return nil }
        let version = release.tagName.hasPrefix("v") ? String(release.tagName.dropFirst()) : release.tagName
        return AvailableUpdate(version: version, releaseURL: release.htmlUrl)
    }

    /// The `brew` executable, when this copy of SameKit was installed with Homebrew.
    static var homebrewExecutable: String? {
        let prefixes = ["/opt/homebrew", "/usr/local"]
        let fm = FileManager.default
        for prefix in prefixes {
            let brew = "\(prefix)/bin/brew"
            if fm.isExecutableFile(atPath: brew) && fm.fileExists(atPath: "\(prefix)/Caskroom/samekit") {
                return brew
            }
        }
        return nil
    }
}
