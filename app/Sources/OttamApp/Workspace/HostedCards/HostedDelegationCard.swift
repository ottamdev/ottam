import OttamAccessibility
import OttamBackendClient
import OttamMarkdownEngine
import OttamWorkspaceLogic
import SwiftUI

/// A child this conversation delegated to, as the conversation list has it.
struct ChatDelegatedChild: Equatable {
    var conversationID: ConversationID
    var agentName: String
    /// The task's title, as core keeps it apart from the child's title.
    var title: String
    var activity: DelegationActivity?
    var isRunning = false
    var needsApproval = false
    /// The child's tile.
    var avatar: AgentAvatar?
    /// The parent's turn that delegated it, and when it started, for a
    /// card in that turn when no call there is recognizably `delegate`.
    var fromRunID: ConversationRunID?
    var createdAt: String?

    init(
        conversationID: ConversationID, agentName: String, title: String,
        activity: DelegationActivity? = nil, isRunning: Bool = false, needsApproval: Bool = false,
        avatar: AgentAvatar? = nil, fromRunID: ConversationRunID? = nil, createdAt: String? = nil
    ) {
        self.conversationID = conversationID
        self.agentName = agentName
        self.title = title
        self.activity = activity
        self.isRunning = isRunning
        self.needsApproval = needsApproval
        self.avatar = avatar
        self.fromRunID = fromRunID
        self.createdAt = createdAt
    }

    init(_ summary: ConversationSummary, isRunning: Bool = false, needsApproval: Bool = false) {
        self.init(
            conversationID: summary.conversationID, agentName: summary.delegatedAgentName ?? "Agent",
            title: summary.taskTitle,
            activity: summary.delegationActivity, isRunning: isRunning, needsApproval: needsApproval,
            avatar: summary.delegatedAvatar, fromRunID: summary.delegatedFromRunID,
            createdAt: summary.createdAt
        )
    }
}

extension DelegationStopCause {
    /// Why a child stopped, after "stopped" or "Stopped". `agent` names
    /// the parent's agent, when it stopped the child.
    func phrase(agent: String? = nil) -> String {
        switch self {
        case .user: "by you"
        case .parentAgent: "by \(agent ?? "the agent")"
        case .parentStopped: "with this turn"
        case .quit: "when Ottam quit"
        }
    }
}

extension DelegationActivity {
    /// "10 commands, 4 reads, 2 subagents"; nil before the first tool call.
    var summary: String? {
        let counts: [(Int, String, String)] = [
            (commands, "command", "commands"), (reads, "read", "reads"), (edits, "edit", "edits"),
            (searches, "search", "searches"), (fetches, "fetch", "fetches"), (other, "other tool", "other tools"),
            (subagents, "subagent", "subagents"),
        ]
        let parts = counts.filter { $0.0 > 0 }.map { "\($0.0) \($0.0 == 1 ? $0.1 : $0.2)" }
        return parts.isEmpty ? nil : parts.joined(separator: ", ")
    }
}

/// The top of a delegated child: who started it, from where, and the task.
struct ChatDelegationTaskPresentation: Equatable {
    var task: DelegationTask
    /// The parent's agent, by its display name, named when the parent is
    /// gone.
    var startedBy: String?
    var parentConversationID: ConversationID?
    var parentTitle: String?
    /// This child's tile.
    var avatar: AgentAvatar?

    /// The parent's title as "Started by" shows it, on one line.
    var parentTitleLabel: String? {
        guard let title = parentTitle?.cappedTitle(), !title.isEmpty else { return nil }
        return title
    }
}

/// A `delegate` call, as its card reads until the child is there.
struct ChatDelegateCall: Equatable {
    enum State: Equatable {
        /// The agent is still writing the call's arguments.
        case writing
        case starting
        /// The turn is over and the list has no child: it was deleted.
        case ended
        /// The call was dropped before it ran.
        case stopped
        /// The tool refused it.
        case failed
    }

    var state: State
    /// Nil until the arguments say which agent.
    var agent: String?
    var title: String?
}

/// Delegation in a transcript: a `delegate` call's child card and the
/// reports waiting in the parent, and the task atop the child.
struct ChatDelegationPresentation: Equatable {
    enum Kind: Equatable {
        /// A `delegate` call. The child is there once the conversation list
        /// has it.
        case delegated(ChatDelegateCall, child: ChatDelegatedChild?, stopCause: DelegationStopCause?)
        /// Reports and messages no turn has carried while the conversation
        /// is idle: Continue delivers them now. `messages` when none is a
        /// child's final report.
        case waiting(count: Int, messages: Bool)
        case task(ChatDelegationTaskPresentation)
    }

    var kind: Kind
    var isMutating = false
    /// This conversation's agent, for "Stopped by Claude Code".
    var agentName: String?

    /// The tile the card shows: a child's, once it exists.
    var avatar: AgentAvatar? {
        switch kind {
        case .delegated(_, let child, _): child?.avatar
        case .waiting: nil
        case .task(let task): task.avatar
        }
    }

    /// The conversation the card opens.
    var openConversationID: ConversationID? {
        switch kind {
        case .delegated(_, let child, _): child?.conversationID
        case .waiting: nil
        case .task(let task): task.parentConversationID
        }
    }

    var title: String {
        switch kind {
        case .delegated(_, let child?, _): child.title
        case .delegated(let call, nil, _):
            switch call.state {
            case .writing, .starting: call.title ?? call.agent.map { "Delegating to \($0)" } ?? "Delegating…"
            case .ended: call.title ?? call.agent.map { "Delegated to \($0)" } ?? "Delegated"
            case .stopped: "Delegation stopped"
            case .failed: call.agent.map { "Could not delegate to \($0)" } ?? "Could not delegate"
            }
        case .waiting(let count, let messages):
            "\(count) \(messages ? "message" : "report")\(count == 1 ? "" : "s") waiting"
        case .task(let task): task.task.title
        }
    }

    /// A call that started no child, shown as a plain row.
    var startedNoChild: Bool {
        guard case .delegated(let call, nil, _) = kind else { return false }
        return call.state == .failed || call.state == .stopped
    }

    /// The child's state: Working, Approval required, Finished, Failed or
    /// Stopped and why. Before the child, the call's.
    var state: String? {
        guard case .delegated(let call, let child, let stopCause) = kind else { return nil }
        guard let child else {
            return switch call.state {
            case .writing: "Writing the task"
            case .starting: "Starting"
            case .ended, .stopped, .failed: nil
            }
        }
        if child.needsApproval { return "Approval required" }
        if child.isRunning { return "Working" }
        switch child.activity?.latestRunStatus {
        case nil, .queued, .running: return "Working"
        case .completed: return "Finished"
        case .failed: return "Failed"
        // An interrupted run is over, as core's note says.
        case .canceled, .interrupted: return stopCause.map { "Stopped \($0.phrase(agent: agentName))" } ?? "Stopped"
        }
    }

    /// "review-bot · Working · 10 commands, 4 reads"
    var subtitle: String? {
        guard case .delegated(let call, let child, _) = kind, !startedNoChild else { return nil }
        let parts = [child?.agentName ?? call.agent, state, child?.activity?.summary].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    var isWorking: Bool {
        ["Writing the task", "Starting", "Working", "Approval required"].contains(state)
    }

    var accessibilityValue: String {
        switch kind {
        case .delegated(let call, nil, _) where call.state == .failed: "failed: \(call.agent ?? "an agent")"
        case .delegated: subtitle ?? title
        case .waiting(let count, _): "\(count)"
        case .task(let task): task.task.title
        }
    }

    var accessibilityIdentifier: String {
        switch kind {
        case .delegated: AccessibilityID.chatDelegated
        case .waiting: AccessibilityID.chatDelegationWaiting
        case .task: AccessibilityID.chatDelegationTask
        }
    }
}

struct DelegationCardPayload: HostedCardPayload {
    struct Actions {
        var onOpen: () -> Void
        var onContinue: () -> Void
        var onToggleFullPrompt: () -> Void = {}
        var onToggleContext: () -> Void = {}
    }

    var presentation: ChatDelegationPresentation
    /// The Task card's prompt, past its first lines.
    var showsFullPrompt = false
    /// The Task card's instructions.
    var showsContext = false

    var signature: AnyHashable {
        "\(presentation.title)|\(presentation.subtitle ?? "")|\(presentation.state ?? "")|\(presentation.openConversationID?.rawValue ?? "")|\(presentation.isMutating)|\(showsFullPrompt)|\(showsContext)|\(presentation.avatar?.seed.description ?? "")"
    }

    var heightSignature: AnyHashable {
        if case .task(let task) = presentation.kind {
            return AnyHashable([task.task.prompt, task.task.instructions, task.parentTitle ?? "", "\(showsFullPrompt)", "\(showsContext)"])
        }
        return signature
    }

    func makeBody(actions: Actions) -> some View {
        ChatDelegationCard(
            presentation: presentation, showsFullPrompt: showsFullPrompt, showsContext: showsContext,
            open: actions.onOpen, continueAction: actions.onContinue,
            toggleFullPrompt: actions.onToggleFullPrompt, toggleContext: actions.onToggleContext
        )
        .frame(maxWidth: 560, alignment: .leading)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    mutating func adopt(_ fresh: Self) {
        let (showsFullPrompt, showsContext) = (self.showsFullPrompt, self.showsContext)
        self = fresh
        self.showsFullPrompt = showsFullPrompt
        self.showsContext = showsContext
    }

    var accessibilityPlaceholder: TranscriptCardAccessibilityPlaceholder? {
        TranscriptCardAccessibilityPlaceholder(
            identifier: presentation.accessibilityIdentifier,
            value: presentation.accessibilityValue
        )
    }

    @MainActor static func bindActions(_ actions: inout Actions, to card: HostedCard<Self>) {
        actions.onToggleFullPrompt = { [weak card] in card?.updatePayload { $0.showsFullPrompt.toggle() } }
        actions.onToggleContext = { [weak card] in card?.updatePayload { $0.showsContext.toggle() } }
    }
}

typealias HostedDelegationCard = HostedCard<DelegationCardPayload>

struct ChatDelegationCard: View {
    let presentation: ChatDelegationPresentation
    var showsFullPrompt = false
    var showsContext = false
    let open: () -> Void
    let continueAction: () -> Void
    var toggleFullPrompt: () -> Void = {}
    var toggleContext: () -> Void = {}

    /// The prompt's lines before Show more.
    private static let promptLines = 6

    var body: some View {
        switch presentation.kind {
        case .delegated(let call, _, _) where presentation.startedNoChild:
            Label(presentation.title, systemImage: call.state == .failed ? "exclamationmark.triangle" : "stop.circle")
                .appFont(.callout)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .padding(.vertical, 2)
                .accessibilityIdentifier(AccessibilityID.chatDelegated)
                .accessibilityValue(presentation.accessibilityValue)
        case .delegated:
            childCard
        case .waiting:
            HStack(spacing: 8) {
                Label(presentation.title, systemImage: "tray")
                    .appFont(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Button("Continue", action: continueAction)
                    .controlSize(.small)
                    .disabled(presentation.isMutating)
                    .help("Hand what is waiting to the agent now.")
                    .accessibilityIdentifier(AccessibilityID.chatDelegationContinue)
            }
            .padding(.vertical, 2)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier(AccessibilityID.chatDelegationWaiting)
            .accessibilityValue(presentation.accessibilityValue)
        case .task(let task):
            taskCard(task)
        }
    }

    /// The child a `delegate` call started: its task, agent, state and
    /// work so far. Clicking it opens the child. Until there is one it is not
    /// a button, since a disabled one dims work that is under way.
    @ViewBuilder
    private var childCard: some View {
        if presentation.openConversationID != nil {
            Button(action: open) { childCardContent }
                .buttonStyle(.plain)
                .help("Open this agent's conversation")
                .accessibilityElement(children: .ignore)
                .accessibilityAddTraits(.isButton)
                .accessibilityLabel(presentation.title)
                .accessibilityIdentifier(AccessibilityID.chatDelegated)
                .accessibilityValue(presentation.accessibilityValue)
        } else {
            childCardContent
                .accessibilityElement(children: .ignore)
                // Without a role, AX drops the value.
                .accessibilityAddTraits(.isStaticText)
                .accessibilityLabel(presentation.title)
                .accessibilityIdentifier(AccessibilityID.chatDelegated)
                .accessibilityValue(presentation.accessibilityValue)
        }
    }

    private var childCardContent: some View {
        HStack(spacing: 10) {
            // The size the child's own Task card uses, kept free until the
            // child has a tile so nothing moves when it comes.
            if let avatar = presentation.avatar {
                AgentAvatarView(avatar: avatar, size: 22)
            } else {
                RoundedRectangle(cornerRadius: 22 * 0.24, style: .continuous)
                    .fill(.quaternary)
                    .frame(width: 22, height: 22)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(presentation.title)
                    .appFont(.body, .bold)
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                // Kept, empty, before the call names its agent, so the card
                // keeps its height when the child comes.
                Text(presentation.subtitle ?? " ")
                    .appFont(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            stateMark
            // Hidden, not absent, so the state mark stays put.
            Image(systemName: "chevron.right")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(.tertiary)
                .opacity(presentation.openConversationID == nil ? 0 : 1)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 9)
        .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
        .contentShape(RoundedRectangle(cornerRadius: 10))
    }

    @ViewBuilder
    private var stateMark: some View {
        switch presentation.state {
        case nil:
            // Its slot stays, so the title's width does not change.
            Color.clear.frame(width: 16, height: 16)
        case "Approval required":
            Circle().fill(.orange).frame(width: 8, height: 8).frame(width: 16)
        case "Writing the task", "Starting", "Working":
            Circle().fill(Color.accentColor).frame(width: 8, height: 8).frame(width: 16)
        case "Finished":
            Image(systemName: "checkmark.circle").foregroundStyle(.green).frame(width: 16)
        case "Failed":
            Image(systemName: "exclamationmark.triangle").foregroundStyle(.orange).frame(width: 16)
        default:
            Image(systemName: "stop.circle").foregroundStyle(.secondary).frame(width: 16)
        }
    }

    private func taskCard(_ task: ChatDelegationTaskPresentation) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            startedLine(task)
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    if let avatar = task.avatar {
                        AgentAvatarView(avatar: avatar, size: 22)
                    }
                    Text(task.task.title)
                        .appFont(.body, .bold)
                        .lineLimit(2)
                }
                Text(task.task.prompt)
                    .appFont(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(showsFullPrompt ? nil : Self.promptLines)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier(AccessibilityID.chatDelegationPrompt)
                if task.task.prompt.split(whereSeparator: \.isNewline).count > Self.promptLines || task.task.prompt.count > 480 {
                    Button(showsFullPrompt ? "Show less" : "Show more", action: toggleFullPrompt)
                        .buttonStyle(.link)
                        .controlSize(.small)
                }
                if !task.task.instructions.isEmpty {
                    Button(action: toggleContext) {
                        HStack(spacing: 5) {
                            Text("Context")
                            Image(systemName: "chevron.right")
                                .font(.system(size: 10, weight: .semibold))
                                .rotationEffect(.degrees(showsContext ? 90 : 0))
                        }
                        .appFont(.callout)
                        .foregroundStyle(.secondary)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help("The named agent's instructions, sent ahead of the task")
                    .accessibilityIdentifier(AccessibilityID.chatDelegationContext)
                    .accessibilityValue(showsContext ? "expanded" : "collapsed")
                    if showsContext {
                        Text(task.task.instructions)
                            .appFont(.callout)
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier(AccessibilityID.chatDelegationTask)
        .accessibilityValue(task.task.title)
    }

    /// "Started by Claude Code from <parent> · 4 min. ago"
    private func startedLine(_ task: ChatDelegationTaskPresentation) -> some View {
        // The time is on the row under the card, with the message's other
        // actions.
        HStack(spacing: 4) {
            Text("Started by")
            if let parent = task.parentTitleLabel, task.parentConversationID != nil {
                // Dotted, like the parent's "Received message from <child>"
                // link the other way. Cut to fit one line, whole in the
                // tooltip.
                Button(parent, action: open)
                    .buttonStyle(.plain)
                    .underline(pattern: .dot)
                    .pointerStyle(.link)
                    .fixedSize()
                    .help("Open “\(task.parentTitle ?? parent)”")
                    .accessibilityIdentifier(AccessibilityID.chatDelegationOpen)
            } else {
                Text(task.startedBy ?? "another conversation")
            }
        }
        .appFont(.callout)
        .foregroundStyle(.secondary)
        .lineLimit(1)
    }
}
