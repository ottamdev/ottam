import Foundation

/// The feed updates come from (`docs/operations/release.md`). A build follows
/// the feed it shipped with until the user picks a channel in Settings.
enum UpdateChannel: String, CaseIterable, Identifiable {
    case stable
    case edge

    static let defaultsKey = "dev.ottam.Ottam.updateChannel"

    var id: Self { self }

    var title: String {
        switch self {
        case .stable: "Stable"
        case .edge: "Edge"
        }
    }

    /// Also in `scripts/lib/release-feed.sh`, which the release scripts use.
    var feedURL: String {
        switch self {
        case .stable: "https://updates.ottam.dev/appcast.xml"
        case .edge: "https://updates.ottam.dev/edge/appcast.xml"
        }
    }

    init?(feedURL: String) {
        guard let channel = Self.allCases.first(where: { $0.feedURL == feedURL }) else { return nil }
        self = channel
    }

    /// Saves the channel a `SUFeedURL` default pointed at, unless the user has
    /// already picked one.
    static func adopt(feedOverride: URL?, defaults: UserDefaults = .standard) {
        guard defaults.string(forKey: defaultsKey) == nil,
              let channel = feedOverride.flatMap({ UpdateChannel(feedURL: $0.absoluteString) })
        else { return }
        defaults.set(channel.rawValue, forKey: defaultsKey)
    }

    /// The channel a build with this feed follows. Nil for a test-feed build,
    /// which never leaves its feed.
    static func current(bundleFeed: String, defaults: UserDefaults = .standard) -> UpdateChannel? {
        guard let shipped = UpdateChannel(feedURL: bundleFeed) else { return nil }
        return defaults.string(forKey: defaultsKey).flatMap(UpdateChannel.init(rawValue:)) ?? shipped
    }
}
