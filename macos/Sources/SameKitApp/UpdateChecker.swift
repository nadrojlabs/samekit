import Foundation

/// A newer SameKit release than the one running.
struct AvailableUpdate: Equatable {
    let version: String
    let releaseURL: URL
}

/// Checks GitHub for the latest SameKit release and knows how this copy was installed.
enum UpdateChecker {
    static let latestReleaseAPI = URL(string: "https://api.github.com/repos/nadrojlabs/samekit/releases/latest")!
    static let homebrewCask = "nadrojlabs/tap/samekit"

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

    /// The latest release if it is newer than the running app, otherwise nil.
    static func fetchUpdate() async throws -> AvailableUpdate? {
        var request = URLRequest(url: latestReleaseAPI, timeoutInterval: 15)
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("SameKit/\(currentVersion)", forHTTPHeaderField: "User-Agent")
        let (data, response) = try await URLSession.shared.data(for: request)
        guard (response as? HTTPURLResponse)?.statusCode == 200 else { return nil }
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
