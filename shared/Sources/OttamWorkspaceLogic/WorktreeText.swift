import Foundation
import OttamBackendClient

/// The worktree a confirmation is about. Core removes the worktree whether or
/// not its status call answered, so a failed call still yields one, from the
/// conversation list, with what removal discards left uncounted.
public struct WorktreeConfirmation: Equatable, Sendable {
    public let projectSourceID: ProjectSourceID
    public let branch: String
    public let conversationCount: Int
    /// Core's count of what removal discards; nil when Core could not say.
    public let status: WorktreeStatusResult?

    public init(_ status: WorktreeStatusResult) {
        projectSourceID = status.projectSourceID
        branch = status.branch
        conversationCount = status.conversationCount
        self.status = status
    }

    /// Nil for a root with no worktree to remove.
    public init?(uncounted root: WorkingRootSummary, conversations: [ConversationSummary]) {
        guard let sourceID = root.sourceID, let worktree = root.worktree else { return nil }
        projectSourceID = sourceID
        branch = worktree.branch
        conversationCount = max(1, conversations.filter { $0.workingRoot.sourceID == sourceID }.count)
        status = nil
    }
}

/// What the sidebar's alerts and notices say about a conversation's worktree.
/// Core removes a worktree with the last conversation working in it, and
/// keeps its branch only when the branch has moved off the commit it started
/// from.
public enum WorktreeText {
    /// The Delete Worktree… alert's title.
    public static func removalTitle(_ worktree: WorktreeConfirmation) -> String {
        "Delete Worktree “\(worktree.branch)”?"
    }

    /// The Delete Worktree… alert's message: what goes with the folder, and
    /// what becomes of the conversations working in it.
    public static func removalMessage(_ worktree: WorktreeConfirmation) -> String {
        let conversations = worktree.conversationCount == 1
            ? "The conversation working in it stays readable but can no longer continue."
            : "The \(worktree.conversationCount) conversations working in it stay readable but can no longer continue."
        return removal(worktree) + " " + conversations
    }

    /// The paragraph Delete Conversation… adds for a conversation in a
    /// worktree.
    ///
    /// - Parameter deletedChildren: the delegated children working in the same
    ///   worktree, which Delete All removes along with the conversation.
    public static func conversationDeletion(
        _ worktree: WorktreeConfirmation,
        deletedChildren: Int
    ) -> String {
        let others = worktree.conversationCount - 1 - deletedChildren
        if others > 0 {
            return others == 1
                ? "Its worktree, \(worktree.branch), stays: another conversation works in it."
                : "Its worktree, \(worktree.branch), stays: \(others) other conversations work in it."
        }
        let removal = removal(worktree)
        guard deletedChildren > 0 else {
            return "It works in the worktree \(worktree.branch). " + removal
        }
        let one = deletedChildren == 1
        return "It works in the worktree \(worktree.branch), and so "
            + (one ? "does 1 delegated conversation" : "do \(deletedChildren) delegated conversations")
            + ". Delete All removes the worktree too: " + lowercasedFirst(removal)
            + (one ? " Keeping that conversation keeps the worktree." : " Keeping them keeps the worktree.")
    }

    /// The paragraph Delete Conversation… adds for a parent: what Delete All
    /// removes with its delegated children, and what keeping them does.
    ///
    /// - Parameter worktrees: those the children work in and the parent does
    ///   not. One that a conversation outside `children` also works in stays,
    ///   so it goes unmentioned.
    public static func delegatedDeletion(
        _ children: [ConversationSummary],
        worktrees: [WorktreeConfirmation]
    ) -> String {
        let going = worktrees.filter { worktree in
            children.filter { $0.workingRoot.sourceID == worktree.projectSourceID }.count >= worktree.conversationCount
        }
        let one = children.count == 1
        return (one ? "It has 1 delegated conversation. Delete All removes it too"
                : "It has \(children.count) delegated conversations. Delete All removes them too")
            + worktreesGoing(going)
            + (one ? " If you keep it, any running work stops and it moves to the top level of the sidebar."
                : " If you keep them, any running work stops and they move to the top level of the sidebar.")
    }

    /// Ends the "Delete All removes them too" sentence with the worktrees
    /// that go, then says what is kept of them. A deleted branch goes unsaid:
    /// it never had commits of its own.
    private static func worktreesGoing(_ worktrees: [WorktreeConfirmation]) -> String {
        guard let first = worktrees.first else { return "." }
        let one = worktrees.count == 1
        let opening = one ? ", with the worktree \(first.branch)" : ", with \(worktrees.count) worktrees"
        let keptUnder = one ? recoveryRef(first.branch) : "refs/ottam/removed"
        let statuses = worktrees.compactMap(\.status)
        guard statuses.count == worktrees.count else {
            return opening + " and any uncommitted changes; Ottam could not count them\(one ? "" : " all"). "
                + "A branch is deleted too unless it has new commits, and commits no branch holds are kept "
                + "under \(keptUnder)."
        }
        let changes = switch statuses.map(\.uncommittedChanges).reduce(0, +) {
        case 0: one ? ", which has no uncommitted changes." : ", which have no uncommitted changes."
        case 1: " and 1 uncommitted change."
        case let count: " and \(count) uncommitted changes."
        }
        let branches = switch statuses.filter(\.branchKept).count {
        case 0: ""
        // Kept means moved off its start, which may be back, with no commits.
        case 1: one ? " " + branchFate(statuses[0]) : " 1 branch is kept."
        case let count: " \(count) branches are kept."
        }
        let unbranched = switch statuses.map(\.unbranchedCommits).reduce(0, +) {
        case 0: ""
        case 1: " 1 commit that no branch holds is kept under \(keptUnder)."
        case let count: " \(count) commits that no branch holds are kept under \(keptUnder)."
        }
        return opening + changes + branches + unbranched
    }

    /// What the removals of one deletion are worth telling together.
    public static func removalNotice(_ removals: [WorktreeRemoval]) -> String? {
        let removed = removals.filter(\.removed).count
        let keptBranches = removals.filter { $0.removed && $0.branchKept && $0.message == nil }
        guard removed > 1, let first = keptBranches.first else {
            let notices = removals.compactMap { removalNotice($0) }
            return notices.isEmpty ? nil : notices.joined(separator: " ")
        }
        let together = "Removed \(removed) worktrees. " + (keptBranches.count == 1
            ? "The branch \(first.branch) is kept."
            : "The branches \(keptBranches.map(\.branch).joined(separator: ", ")) are kept.")
        let others = removals.filter { !keptBranches.contains($0) }.compactMap { removalNotice($0) }
        return ([together] + others).joined(separator: " ")
    }

    /// Whether deleting the last conversation on `root` removes a worktree the
    /// alert must name: an available one, or one detached only because its
    /// project left the workspace, which still goes with its last
    /// conversation. One Core reported gone (detached while its project is a
    /// member) has nothing left to say.
    public static func deletionRemovesWorktree(_ root: WorkingRootSummary, projectIsMember: Bool) -> Bool {
        root.worktree != nil && (root.availability == .available || !projectIsMember)
    }

    /// What a removal Core reported is worth telling: a folder left behind, a
    /// kept branch, or Core's word on either. Nil when it went as the alert
    /// said. Core's message says whether it tries again.
    public static func removalNotice(_ removal: WorktreeRemoval) -> String? {
        if !removal.removed {
            let reason = removal.message.map { ": \($0)" } ?? "."
            return "Could not remove the worktree at \(removal.path)\(reason)"
        }
        if let message = removal.message {
            return "Removed the worktree. \(message)"
        }
        guard removal.branchKept else { return nil }
        return "Removed the worktree. Its branch \(removal.branch) is kept."
    }

    /// The notice when a worktree was gone before its alert could open.
    public static func alreadyRemoved(_ root: WorkingRootSummary) -> String {
        "The worktree \(root.worktree?.branch ?? root.displayName) was already removed."
    }

    private static func removal(_ worktree: WorktreeConfirmation) -> String {
        let kept = recoveryRef(worktree.branch)
        guard let status = worktree.status else {
            return "This removes its folder and any uncommitted changes in it; Ottam could not count them. "
                + "The branch is deleted too unless it has new commits, and commits no branch holds are kept under \(kept)."
        }
        let unbranched = switch status.unbranchedCommits {
        case 0: ""
        case 1: " 1 commit that no branch holds is kept under \(kept)."
        default: " \(status.unbranchedCommits) commits that no branch holds are kept under \(kept)."
        }
        return removesFolder(status) + " " + branchFate(status) + unbranched
    }

    /// Where Core keeps a removed worktree's commits that no branch holds;
    /// mirrors `git::recovery_ref` in ottam-core.
    private static func recoveryRef(_ branch: String) -> String {
        let name = branch.hasPrefix("ottam/") ? String(branch.dropFirst("ottam/".count)) : branch
        return "refs/ottam/removed/\(name)"
    }

    private static func removesFolder(_ status: WorktreeStatusResult) -> String {
        switch status.uncommittedChanges {
        case 0: "This removes its folder, which has no uncommitted changes."
        case 1: "This removes its folder and 1 uncommitted change."
        default: "This removes its folder and \(status.uncommittedChanges) uncommitted changes."
        }
    }

    /// Keyed on Core's `branchKept`, the rule removal applies; the count is
    /// the branch's own.
    private static func branchFate(_ status: WorktreeStatusResult) -> String {
        guard status.branchKept else { return "The branch has no commits of its own and is deleted too." }
        switch status.commits {
        case 0: return "The branch is kept."
        case 1: return "The branch is kept with its 1 commit."
        default: return "The branch is kept with its \(status.commits) commits."
        }
    }

    private static func lowercasedFirst(_ text: String) -> String {
        text.prefix(1).lowercased() + text.dropFirst()
    }
}
