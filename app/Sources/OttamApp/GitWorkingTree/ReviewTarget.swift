import Foundation
import OttamBackendClient

/// What one conversation's Review compares. See `docs/architecture/app/macos-ui.md`.
struct ReviewTarget: Codable, Hashable {
    enum Shown: Codable, Hashable {
        /// The base to the working tree, commits included.
        case allChanges
        case uncommitted
        /// The subject names the commit before, or without, its place in the log.
        case commit(sha: String, subject: String)
    }

    var shown: Shown
    /// The ref *All changes* compares with; nil means the checkout's own base.
    /// Kept while a commit or the uncommitted changes show.
    var baseRef: String?

    static let uncommitted = ReviewTarget(shown: .uncommitted)

    /// A worktree's work is its branch; a primary checkout often sits on a
    /// long-lived one.
    static func initial(isWorktree: Bool) -> ReviewTarget {
        ReviewTarget(shown: isWorktree ? .allChanges : .uncommitted)
    }

    func showing(_ shown: Shown) -> ReviewTarget {
        ReviewTarget(shown: shown, baseRef: baseRef)
    }

    var diffTarget: GitDiffTarget {
        switch shown {
        case .allChanges: .base(ref: baseRef)
        case .uncommitted: .workingTree
        case .commit(let sha, _): .commit(sha: sha)
        }
    }

    func title(in branches: GitBranchesResult?) -> String {
        switch shown {
        case .allChanges: baseName(in: branches).map { "All changes vs \($0)" } ?? "All changes"
        case .uncommitted: "Uncommitted"
        case .commit(let sha, let subject): "\(sha.prefix(7)) \(subject)"
        }
    }

    /// The branch *All changes* compares with, or the commit a worktree was
    /// cut from when no branch is left to name.
    func baseName(in branches: GitBranchesResult?) -> String? {
        guard let ref = baseRef ?? branches?.baseRef else {
            return branches?.baseCommit.map { String($0.prefix(7)) }
        }
        let prefix = ["refs/heads/", "refs/remotes/"].first(where: ref.hasPrefix)
        return String(ref.dropFirst(prefix?.count ?? 0))
    }
}

/// Each conversation's chosen Review target, kept per workspace in
/// `UserDefaults` so it survives a relaunch. Like `ChatMessageQueue`, a value
/// that fails to decode is dropped.
struct ReviewTargetStorage {
    let workspaceID: WorkspaceID
    let defaults: UserDefaults

    init(workspaceID: WorkspaceID, defaults: UserDefaults = .standard) {
        self.workspaceID = workspaceID
        self.defaults = defaults
    }

    private var key: String { "review.targets.\(workspaceID.rawValue)" }

    func load() -> [ConversationID: ReviewTarget] {
        guard let data = defaults.data(forKey: key),
              let stored = try? JSONDecoder().decode([String: ReviewTarget].self, from: data)
        else { return [:] }
        return Dictionary(uniqueKeysWithValues: stored.map { (ConversationID($0.key), $0.value) })
    }

    func save(_ targets: [ConversationID: ReviewTarget]) {
        guard !targets.isEmpty else {
            defaults.removeObject(forKey: key)
            return
        }
        let stored = Dictionary(uniqueKeysWithValues: targets.map { ($0.key.rawValue, $0.value) })
        guard let data = try? JSONEncoder().encode(stored) else { return }
        defaults.set(data, forKey: key)
    }
}
