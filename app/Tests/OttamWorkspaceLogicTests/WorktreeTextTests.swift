import OttamBackendClient
import Testing

@testable import OttamWorkspaceLogic

@Suite("WorktreeText")
struct WorktreeTextTests {
    private func worktree(
        changes: Int = 0,
        commits: Int = 0,
        branchKept: Bool? = nil,
        unbranched: Int = 0,
        conversations: Int = 1
    ) -> WorktreeConfirmation {
        WorktreeConfirmation(WorktreeStatusResult(
            projectSourceID: ProjectSourceID("source-worktree"),
            branch: "ottam/fix-login-3f2a",
            path: "/tmp/worktrees/alpha/fix-login-3f2a",
            uncommittedChanges: changes,
            commits: commits,
            branchKept: branchKept ?? (commits > 0),
            unbranchedCommits: unbranched,
            conversationCount: conversations
        ))
    }

    /// What the alerts know when `worktree.status` fails: the list's
    /// conversations on that worktree, and no counts.
    private func uncounted(conversations: Int) -> WorktreeConfirmation {
        let alpha = Fixture.project("alpha")
        let first = Fixture.worktreeConversation("fix", in: alpha)
        var listed = [first, Fixture.conversation("elsewhere", in: alpha)]
        for index in 1..<conversations {
            var sharing = Fixture.worktreeConversation("fix-\(index)", in: alpha)
            sharing.workingRoot = first.workingRoot
            listed.append(sharing)
        }
        return WorktreeConfirmation(uncounted: first.workingRoot, conversations: listed)!
    }

    @Test("Delete Worktree counts uncommitted changes and says what becomes of the branch")
    func removal() {
        #expect(WorktreeText.removalTitle(worktree()) == "Delete Worktree “ottam/fix-login-3f2a”?")
        #expect(
            WorktreeText.removalMessage(worktree(changes: 3)) == "This removes its folder and 3 uncommitted changes. "
                + "The branch has no commits of its own and is deleted too. "
                + "The conversation working in it stays readable but can no longer continue."
        )
        #expect(
            WorktreeText.removalMessage(worktree(changes: 1, commits: 2, conversations: 2))
                == "This removes its folder and 1 uncommitted change. The branch is kept with its 2 commits. "
                + "The 2 conversations working in it stay readable but can no longer continue."
        )
        #expect(WorktreeText.removalMessage(worktree()).hasPrefix("This removes its folder, which has no uncommitted changes."))
    }

    @Test("the branch's fate follows Core's branchKept, and commits on no branch are kept under a recovery ref")
    func branchFate() {
        // Moved off its base without commits of its own, as after a reset.
        #expect(WorktreeText.removalMessage(worktree(branchKept: true)).contains(" The branch is kept. "))
        // A detached HEAD's commits: the branch goes, and Core keeps them.
        #expect(
            WorktreeText.removalMessage(worktree(unbranched: 2)).hasPrefix(
                "This removes its folder, which has no uncommitted changes. "
                    + "The branch has no commits of its own and is deleted too. "
                    + "2 commits that no branch holds are kept under refs/ottam/removed/fix-login-3f2a."
            )
        )
        #expect(
            WorktreeText.removalMessage(worktree(unbranched: 1))
                .contains(" 1 commit that no branch holds is kept under refs/ottam/removed/fix-login-3f2a.")
        )
    }

    @Test("deleting the last conversation in a worktree names the worktree and what goes")
    func lastConversation() {
        #expect(
            WorktreeText.conversationDeletion(worktree(changes: 2, commits: 1), deletedChildren: 0)
                == "It works in the worktree ottam/fix-login-3f2a. This removes its folder and 2 uncommitted changes. "
                + "The branch is kept with its 1 commit."
        )
    }

    @Test("a worktree other conversations still work in stays")
    func sharedWorktree() {
        #expect(
            WorktreeText.conversationDeletion(worktree(conversations: 2), deletedChildren: 0)
                == "Its worktree, ottam/fix-login-3f2a, stays: another conversation works in it."
        )
        #expect(
            WorktreeText.conversationDeletion(worktree(conversations: 4), deletedChildren: 1)
                == "Its worktree, ottam/fix-login-3f2a, stays: 2 other conversations work in it."
        )
    }

    @Test("a parent whose children share its worktree: Delete All removes it, keeping them keeps it")
    func parentWithChildren() {
        let text = WorktreeText.conversationDeletion(worktree(conversations: 2), deletedChildren: 1)
        #expect(text.hasPrefix("It works in the worktree ottam/fix-login-3f2a, and so does 1 delegated conversation. "))
        #expect(text.contains("Delete All removes the worktree too: this removes its folder"))
        #expect(text.hasSuffix("Keeping that conversation keeps the worktree."))

        let several = WorktreeText.conversationDeletion(worktree(conversations: 3), deletedChildren: 2)
        #expect(several.contains(", and so do 2 delegated conversations. Delete All removes the worktree too: "))
        #expect(several.hasSuffix("Keeping them keeps the worktree."))
    }

    /// Children of one parent, each in a worktree of its own, and what Core
    /// says of those worktrees.
    private func ownWorktrees(
        _ statuses: (changes: Int, commits: Int, unbranched: Int)...
    ) -> (worktrees: [WorktreeConfirmation], children: [ConversationSummary]) {
        let alpha = Fixture.project("alpha")
        let children = statuses.indices.map { Fixture.worktreeConversation("task-\($0)", in: alpha) }
        let worktrees = zip(statuses, children).enumerated().map { index, pair in
            WorktreeConfirmation(WorktreeStatusResult(
                projectSourceID: pair.1.workingRoot.sourceID!,
                branch: "ottam/task-\(index)",
                path: pair.1.workingRoot.canonicalPath,
                uncommittedChanges: pair.0.changes,
                commits: pair.0.commits,
                branchKept: pair.0.commits > 0,
                unbranchedCommits: pair.0.unbranched,
                conversationCount: 1
            ))
        }
        return (worktrees, children)
    }

    @Test("Delete All says what goes with a delegated child's own worktree")
    func childWithItsOwnWorktree() {
        let (worktrees, children) = ownWorktrees((changes: 2, commits: 1, unbranched: 0))
        #expect(
            WorktreeText.delegatedDeletion(children, worktrees: worktrees)
                == "It has 1 delegated conversation. Delete All removes it too, with the worktree ottam/task-0 and "
                + "2 uncommitted changes. The branch is kept with its 1 commit. "
                + "If you keep it, any running work stops and it moves to the top level of the sidebar."
        )
        let plain = "It has 1 delegated conversation. Delete All removes it too. "
            + "If you keep it, any running work stops and it moves to the top level of the sidebar."
        #expect(WorktreeText.delegatedDeletion(children, worktrees: []) == plain)
        // Another conversation works in it too, so it stays.
        let shared = uncounted(conversations: 2)
        let child = Fixture.worktreeConversation("fix", in: Fixture.project("alpha"))
        #expect(WorktreeText.delegatedDeletion([child], worktrees: [shared]) == plain)

        let detached = ownWorktrees((changes: 0, commits: 0, unbranched: 1))
        #expect(
            WorktreeText.delegatedDeletion(detached.children, worktrees: detached.worktrees).contains(
                ", with the worktree ottam/task-0, which has no uncommitted changes. "
                    + "1 commit that no branch holds is kept under refs/ottam/removed/task-0. If you keep it, "
            )
        )
        #expect(
            WorktreeText.delegatedDeletion([child], worktrees: [uncounted(conversations: 1)]).contains(
                ", with the worktree ottam/fix-login-3f2a and any uncommitted changes; Ottam could not count them. "
                    + "A branch is deleted too unless it has new commits, and commits no branch holds are kept "
                    + "under refs/ottam/removed/fix-login-3f2a. "
            )
        )
    }

    @Test("Delete All adds up several delegated children's worktrees")
    func childrenWithTheirOwnWorktrees() {
        let (worktrees, children) = ownWorktrees(
            (changes: 2, commits: 1, unbranched: 0),
            (changes: 3, commits: 0, unbranched: 1),
            (changes: 0, commits: 4, unbranched: 0)
        )
        #expect(
            WorktreeText.delegatedDeletion(children, worktrees: worktrees)
                == "It has 3 delegated conversations. Delete All removes them too, with 3 worktrees and "
                + "5 uncommitted changes. 2 branches with commits are kept. "
                + "1 commit that no branch holds is kept under refs/ottam/removed. "
                + "If you keep them, any running work stops and they move to the top level of the sidebar."
        )
        let clean = ownWorktrees((changes: 0, commits: 0, unbranched: 0), (changes: 0, commits: 0, unbranched: 0))
        #expect(
            WorktreeText.delegatedDeletion(clean.children, worktrees: clean.worktrees)
                == "It has 2 delegated conversations. Delete All removes them too, with 2 worktrees, which have no "
                + "uncommitted changes. "
                + "If you keep them, any running work stops and they move to the top level of the sidebar."
        )

        // One uncounted worktree leaves no honest total.
        let unknown = WorktreeConfirmation(uncounted: children[1].workingRoot, conversations: children)!
        #expect(
            WorktreeText.delegatedDeletion(children, worktrees: [worktrees[0], unknown])
                == "It has 3 delegated conversations. Delete All removes them too, with 2 worktrees and any "
                + "uncommitted changes; Ottam could not count them all. A branch is deleted too unless it has new "
                + "commits, and commits no branch holds are kept under refs/ottam/removed. "
                + "If you keep them, any running work stops and they move to the top level of the sidebar."
        )
    }

    @Test("several removals make one notice, and a failed one is still told")
    func removalNotices() {
        func removal(_ name: String, removed: Bool = true, branchKept: Bool, message: String? = nil) -> WorktreeRemoval {
            WorktreeRemoval(
                projectSourceID: ProjectSourceID("source-\(name)"),
                branch: "ottam/\(name)",
                path: "/tmp/worktrees/alpha/\(name)",
                removed: removed,
                branchKept: branchKept,
                message: message
            )
        }
        #expect(WorktreeText.removalNotice([]) == nil)
        #expect(WorktreeText.removalNotice([removal("a", branchKept: false), removal("b", branchKept: false)]) == nil)
        #expect(
            WorktreeText.removalNotice([removal("a", branchKept: false), removal("b", branchKept: true)])
                == "Removed 2 worktrees. The branch ottam/b is kept."
        )
        #expect(
            WorktreeText.removalNotice([removal("a", branchKept: true)])
                == "Removed the worktree. Its branch ottam/a is kept."
        )
        #expect(
            WorktreeText.removalNotice([
                removal("a", branchKept: true),
                removal("b", branchKept: true),
                removal("c", removed: false, branchKept: true, message: "Permission denied."),
            ]) == "Removed 2 worktrees. The branches ottam/a, ottam/b are kept. "
                + "Could not remove the worktree at /tmp/worktrees/alpha/c: Permission denied."
        )
    }

    @Test("deleting asks about a worktree that goes: available, or detached only because its project left")
    func deletionRemovesWorktree() {
        let alpha = Fixture.project("alpha")
        var root = Fixture.worktreeConversation("fix", in: alpha).workingRoot
        #expect(WorktreeText.deletionRemovesWorktree(root, projectIsMember: true))
        root.availability = .detached
        #expect(WorktreeText.deletionRemovesWorktree(root, projectIsMember: false))
        #expect(!WorktreeText.deletionRemovesWorktree(root, projectIsMember: true))
        let plain = Fixture.conversation("plain", in: alpha).workingRoot
        #expect(!WorktreeText.deletionRemovesWorktree(plain, projectIsMember: true))
    }

    @Test("when Core cannot count, both alerts still say the folder and its changes go")
    func uncountedFallback() {
        let unknown = "This removes its folder and any uncommitted changes in it; Ottam could not count them. "
            + "The branch is deleted too unless it has new commits, and commits no branch holds are kept "
            + "under refs/ottam/removed/fix-login-3f2a."
        let alone = uncounted(conversations: 1)
        #expect(alone.projectSourceID == ProjectSourceID("source-worktree-fix"))
        #expect(WorktreeText.removalTitle(alone) == "Delete Worktree “ottam/fix-login-3f2a”?")
        #expect(
            WorktreeText.removalMessage(alone)
                == unknown + " The conversation working in it stays readable but can no longer continue."
        )
        #expect(
            WorktreeText.conversationDeletion(alone, deletedChildren: 0)
                == "It works in the worktree ottam/fix-login-3f2a. " + unknown
        )

        // The list's count decides whether it stays, as Core's would.
        let shared = uncounted(conversations: 2)
        #expect(
            WorktreeText.conversationDeletion(shared, deletedChildren: 0)
                == "Its worktree, ottam/fix-login-3f2a, stays: another conversation works in it."
        )
        #expect(
            WorktreeText.conversationDeletion(shared, deletedChildren: 1)
                == "It works in the worktree ottam/fix-login-3f2a, and so does 1 delegated conversation. "
                + "Delete All removes the worktree too: this removes its folder and any uncommitted "
                + "changes in it; Ottam could not count them. The branch is deleted too unless it has new commits, "
                + "and commits no branch holds are kept under refs/ottam/removed/fix-login-3f2a. "
                + "Keeping that conversation keeps the worktree."
        )

        // A root with no worktree has nothing to confirm.
        let plain = Fixture.conversation("plain", in: Fixture.project("alpha"))
        #expect(WorktreeConfirmation(uncounted: plain.workingRoot, conversations: [plain]) == nil)
    }

    @Test("a removal notice quotes Core, which alone says whether it tries again")
    func removalNotice() {
        func removal(removed: Bool, branchKept: Bool, message: String? = nil) -> WorktreeRemoval {
            WorktreeRemoval(
                projectSourceID: ProjectSourceID("source-worktree"),
                branch: "ottam/fix-login-3f2a",
                path: "/tmp/worktrees/alpha/fix-login-3f2a",
                removed: removed,
                branchKept: branchKept,
                message: message
            )
        }
        #expect(WorktreeText.removalNotice(removal(removed: true, branchKept: false)) == nil)
        #expect(
            WorktreeText.removalNotice(removal(removed: true, branchKept: true))
                == "Removed the worktree. Its branch ottam/fix-login-3f2a is kept."
        )
        let retried = "Permission denied (os error 13). Ottam tries again on its next launch."
        #expect(
            WorktreeText.removalNotice(removal(removed: false, branchKept: true, message: retried))
                == "Could not remove the worktree at /tmp/worktrees/alpha/fix-login-3f2a: " + retried
        )
        // The refusal outside Ottam's folder promises nothing.
        let refused = WorktreeText.removalNotice(removal(
            removed: false,
            branchKept: true,
            message: "Ottam removes only worktrees it made in its own folder."
        ))
        #expect(refused == "Could not remove the worktree at /tmp/worktrees/alpha/fix-login-3f2a: "
            + "Ottam removes only worktrees it made in its own folder.")
        #expect(refused?.contains("next launch") == false)
        #expect(
            WorktreeText.removalNotice(removal(
                removed: true,
                branchKept: true,
                message: "The project's checkout is gone, so its branch was left alone."
            )) == "Removed the worktree. The project's checkout is gone, so its branch was left alone."
        )
    }
}
