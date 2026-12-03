import AppKit
import OttamAccessibility
import OttamBackendClient
import OttamWorkspaceLogic
import SwiftUI

/// The pull-down that picks what Review compares. AppKit, because its menu
/// items carry subtitles.
struct ReviewTargetButton: NSViewRepresentable {
    let model: DiffReviewModel
    let title: String
    let selectTarget: (ReviewTarget) -> Void

    func makeCoordinator() -> ReviewTargetMenu {
        ReviewTargetMenu(model: model, selectTarget: selectTarget)
    }

    func makeNSView(context: Context) -> NSPopUpButton {
        let button = Self.button()
        button.menu?.delegate = context.coordinator
        button.menu?.autoenablesItems = false
        button.setAccessibilityIdentifier(AccessibilityID.conversationToolsReviewTarget)
        button.setAccessibilityHelp("Chooses what Review compares")
        return button
    }

    func updateNSView(_ button: NSPopUpButton, context: Context) {
        context.coordinator.model = model
        context.coordinator.selectTarget = selectTarget
        button.menu?.items.first?.title = title
        button.toolTip = title
    }

    /// A pull-down sizes itself to its widest menu item, so a button holding
    /// only the title says how wide that title is.
    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSPopUpButton, context: Context) -> CGSize? {
        let sizer = Self.button()
        sizer.menu?.items.first?.title = title
        let size = sizer.intrinsicContentSize
        return CGSize(width: min(size.width, proposal.width ?? size.width), height: size.height)
    }

    private static func button() -> NSPopUpButton {
        let button = NSPopUpButton(frame: .zero, pullsDown: true)
        button.bezelStyle = .accessoryBar
        button.cell?.lineBreakMode = .byTruncatingTail
        // A pull-down shows its first item as its title and never lists it.
        button.menu?.addItem(withTitle: "", action: nil, keyEquivalent: "")
        return button
    }
}

/// Fills the pull-down's menu as it opens.
@MainActor
final class ReviewTargetMenu: NSObject, NSMenuDelegate {
    var model: DiffReviewModel
    var selectTarget: (ReviewTarget) -> Void

    init(model: DiffReviewModel, selectTarget: @escaping (ReviewTarget) -> Void) {
        self.model = model
        self.selectTarget = selectTarget
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        while menu.numberOfItems > 1 { menu.removeItem(at: 1) }
        for item in items(target: model.target, branches: model.branches, log: model.log) { menu.addItem(item) }
    }

    func items(target: ReviewTarget, branches: GitBranchesResult?, log: GitLogResult?) -> [NSMenuItem] {
        let all = item("All changes", shows: target.showing(.allChanges), isOn: target.shown == .allChanges)
        all.subtitle = target.baseName(in: branches).map { "vs \($0)" }

        // The checkout's own base, which follows the checkout; a chosen branch
        // stays chosen, even once it is deleted.
        let own = ReviewTarget(shown: .allChanges)
        let ownName = own.baseName(in: branches)
        var ownItems: [NSMenuItem] = []
        if ownName != nil || target.baseRef != nil {
            ownItems = [item("Default", shows: own, isOn: target == own)]
            ownItems[0].subtitle = ownName
        }
        let branchItems = [WorktreeBaseBranchKind.local, .remote].map { kind in
            (branches?.branches ?? []).filter { $0.kind == kind }.map { branch in
                let chosen = ReviewTarget(shown: .allChanges, baseRef: branch.refName)
                return item(branch.name, shows: chosen, isOn: target == chosen)
            }
        }
        var comparable: [NSMenuItem] = []
        for group in [ownItems] + branchItems where !group.isEmpty {
            if !comparable.isEmpty { comparable.append(.separator()) }
            comparable += group
        }

        var commitItems = (log?.commits ?? []).map { commit in
            let title = commit.subject.cappedTitle()
            let item = item(
                title,
                shows: target.showing(.commit(sha: commit.sha, subject: commit.subject)),
                isOn: target.diffTarget == .commit(sha: commit.sha)
            )
            item.subtitle = String(commit.sha.prefix(7))
            if title != commit.subject { item.toolTip = commit.subject }
            return item
        }
        // Recent commits are a sample; a branch's own are meant to be all.
        if let log, log.truncated, !log.recent {
            let more = NSMenuItem(title: "Older commits aren’t listed", action: nil, keyEquivalent: "")
            more.isEnabled = false
            commitItems.append(more)
        }

        return [
            all,
            item("Uncommitted", shows: target.showing(.uncommitted), isOn: target.shown == .uncommitted),
            .separator(),
            submenu("Compare against", comparable),
            submenu(log?.recent == true ? "Recent commits" : "Commits", commitItems),
        ]
    }

    private func item(_ title: String, shows target: ReviewTarget, isOn: Bool) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: #selector(choose(_:)), keyEquivalent: "")
        item.target = self
        item.representedObject = target
        item.state = isOn ? .on : .off
        return item
    }

    private func submenu(_ title: String, _ items: [NSMenuItem]) -> NSMenuItem {
        let parent = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        let menu = NSMenu()
        menu.autoenablesItems = false
        menu.items = items
        parent.submenu = menu
        parent.isEnabled = !items.isEmpty
        return parent
    }

    @objc private func choose(_ sender: NSMenuItem) {
        guard let target = sender.representedObject as? ReviewTarget else { return }
        selectTarget(target)
    }
}
