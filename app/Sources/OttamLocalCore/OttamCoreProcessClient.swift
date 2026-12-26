import Foundation
import OttamBackendClient
import OttamCore

public final class OttamCoreProcessClient: @unchecked Sendable {
    private let connection: LocalProcessConnection
    private let eventHub: AgentEventHub
    private let permissionRouter: AgentPermissionRouter

    public init(executableURL: URL, maximumResponseBytes: Int = 16 * 1024 * 1024) {
        let eventHub = AgentEventHub()
        let permissionRouter = AgentPermissionRouter()
        self.eventHub = eventHub
        self.permissionRouter = permissionRouter
        connection = LocalProcessConnection(
            executableURL: executableURL,
            maximumMessageBytes: maximumResponseBytes,
            notificationHandler: { notification in
                await eventHub.publish(notification)
            },
            clientRequestHandler: { request in
                await permissionRouter.handle(request)
            }
        )
    }

    deinit {
        let connection = self.connection
        Task {
            await connection.close()
        }
    }

    public func diffSnapshot(
        projectSourceID: ProjectSourceID,
        target: GitDiffTarget = .workingTree
    ) async throws -> CoreDiffSnapshot {
        try await connection.diffSnapshot(projectSourceID: projectSourceID, target: target)
    }

    public func gitLog(projectSourceID: ProjectSourceID, baseRef: String?) async throws -> GitLogResult {
        try await connection.gitLog(projectSourceID: projectSourceID, baseRef: baseRef)
    }

    public func gitBranches(projectSourceID: ProjectSourceID) async throws -> GitBranchesResult {
        try await connection.gitBranches(projectSourceID: projectSourceID)
    }

    public func initializeResult() async throws -> InitializeResult {
        try await connection.initializeResult()
    }

    public func setLifecycleHandler(
        _ handler: (@Sendable (CoreProcessLifecycleEvent) async -> Void)?
    ) async {
        await connection.setLifecycleHandler(handler)
    }

    public func listAgents(refreshRuntime: Bool = false) async throws -> AgentListResult {
        try await connection.listAgents(refreshRuntime: refreshRuntime)
    }

    public func detectAgentSetups() async throws -> AgentDetectSetupsResult {
        try await connection.request(method: "agent.detectSetups", params: AgentListParams())
    }

    public func createAgent(harnessID: String, layout: AgentHomeKind, label: String? = nil) async throws -> AgentInstanceResult {
        try await connection.request(method: "agent.create", params: AgentCreateParams(harnessID: harnessID, layout: layout, label: label))
    }

    public func renameAgent(agentID: AgentID, label: String) async throws -> AgentInstanceResult {
        try await connection.request(method: "agent.rename", params: AgentRenameParams(agentID: agentID, label: label))
    }

    public func deleteAgent(agentID: AgentID, purge: Bool, operationKey: String) async throws {
        let _: AgentEmptyResult = try await connection.request(method: "agent.delete", params: AgentDeleteParams(agentID: agentID, purge: purge, operationKey: operationKey))
    }

    public func agentShutdownReadiness() async throws -> AgentShutdownReadinessResult {
        try await connection.request(method: "agent.shutdownReadiness", params: AgentListParams())
    }

    public func shutdownReadinessIfRunning() async throws -> AgentShutdownReadinessResult? {
        try await connection.shutdownReadinessIfRunning()
    }

    public func listAttention() async throws -> AttentionListResult {
        try await connection.request(method: "attention.list", params: AttentionListParams())
    }

    public func setAttentionFocusIfRunning(conversationID: ConversationID?) async throws {
        try await connection.setAttentionFocusIfRunning(conversationID: conversationID)
    }

    public func setComputerUseDaemonIfRunning(_ report: ComputerUseDaemonChangedParams) async throws {
        try await connection.setComputerUseDaemonIfRunning(report)
    }

    public func computerUseState() async throws -> ComputerUseState {
        try await connection.request(method: "computerUse.get", params: ComputerUseGetParams())
    }

    public func setComputerUse(_ params: ComputerUseSetParams) async throws -> ComputerUseState {
        try await connection.request(method: "computerUse.set", params: params)
    }

    public func setComputerUseAppRule(_ params: ComputerUseSetAppRuleParams) async throws -> ComputerUseState {
        try await connection.request(method: "computerUse.setAppRule", params: params)
    }

    public func prepareShutdownIfRunning(operationKey: String) async throws {
        try await connection.prepareShutdownIfRunning(operationKey: operationKey)
    }

    public func prepareAgentShutdown(operationKey: String) async throws {
        let _: AgentEmptyResult = try await connection.request(method: "agent.prepareShutdown", params: AgentShutdownOperationParams(operationKey: operationKey))
    }

    public func cancelAgentShutdown(operationKey: String) async throws {
        try await connection.cancelShutdownIfRunning(operationKey: operationKey)
    }

    public func agentAuthState(agentID: AgentID, refresh: Bool = false) async throws -> AgentAuthStateResult {
        try await connection.agentAuthState(agentID: agentID, refresh: refresh)
    }

    public func agentHomeInfo(agentID: AgentID) async throws -> AgentHomeInfoResult {
        try await connection.agentHomeInfo(agentID: agentID)
    }

    /// The agent's last-known plan usage; a stale snapshot refreshes and
    /// arrives on `agent.planUsageChanged`.
    public func agentPlanUsage(agentID: AgentID, refresh: Bool = false) async throws -> AgentPlanUsageResult {
        try await connection.agentPlanUsage(agentID: agentID, refresh: refresh)
    }

    public func storageStatus() async throws -> StorageStatusResult {
        try await connection.storageRequest(method: "storage.status")
    }

    public func updateStorageLimit(gb: UInt64) async throws -> StorageStatusResult {
        try await connection.storageRequest(method: "storage.update", limitGB: gb)
    }

    public func clearStorageCache() async throws -> StorageStatusResult {
        try await connection.storageRequest(method: "storage.clearCache")
    }

    /// Every configured MCP server, secret values left out.
    public func listMcpServers() async throws -> McpListResult {
        try await connection.request(method: "mcp.list", params: McpListParams())
    }

    public func addMcpServer(_ config: McpServerConfig) async throws -> McpServerSummary {
        let result: McpServerResult = try await connection.request(method: "mcp.add", params: McpAddParams(config: config))
        return result.server
    }

    /// A secret sent without a value keeps the one stored under its name.
    public func updateMcpServer(serverID: McpServerID, config: McpServerConfig) async throws -> McpServerSummary {
        let result: McpServerResult = try await connection.request(
            method: "mcp.update",
            params: McpUpdateParams(serverID: serverID, config: config)
        )
        return result.server
    }

    public func removeMcpServer(serverID: McpServerID) async throws {
        let _: McpRemoveResult = try await connection.request(method: "mcp.remove", params: McpRemoveParams(serverID: serverID))
    }

    public func setMcpServerEnabled(
        serverID: McpServerID,
        workspaceID: WorkspaceID,
        enabled: Bool
    ) async throws -> McpServerSummary {
        let result: McpServerResult = try await connection.request(
            method: "mcp.setWorkspaceEnabled",
            params: McpSetWorkspaceEnabledParams(serverID: serverID, workspaceID: workspaceID, enabled: enabled)
        )
        return result.server
    }

    /// The servers a detected setup or `.mcp.json` defines, read but not added.
    public func importMcpServerCandidates(source: McpImportSource) async throws -> McpImportCandidatesResult {
        try await connection.request(method: "mcp.importCandidates", params: McpImportCandidatesParams(source: source))
    }

    /// Starts a remote server's sign-in; the browser goes to the result's
    /// authorization URL, and `mcp.signInFinished` says how it ended.
    public func signInMcpServer(serverID: McpServerID, clientID: String? = nil) async throws -> McpSignInResult {
        try await connection.request(method: "mcp.signIn", params: McpSignInParams(serverID: serverID, clientID: clientID))
    }

    public func cancelMcpSignIn(serverID: McpServerID) async throws {
        let _: McpCancelSignInResult = try await connection.request(
            method: "mcp.cancelSignIn",
            params: McpCancelSignInParams(serverID: serverID)
        )
    }

    public func signOutMcpServer(serverID: McpServerID) async throws -> McpServerSummary {
        let result: McpServerResult = try await connection.request(
            method: "mcp.signOut",
            params: McpSignOutParams(serverID: serverID)
        )
        return result.server
    }

    /// The named agents a conversation can delegate to.
    public func listNamedAgents() async throws -> [NamedAgent] {
        let result: NamedAgentListResult = try await connection.request(method: "namedAgent.list", params: NamedAgentListParams())
        return result.namedAgents
    }

    public func createNamedAgent(_ config: NamedAgentConfig) async throws -> NamedAgent {
        let result: NamedAgentResult = try await connection.request(
            method: "namedAgent.create",
            params: NamedAgentCreateParams(config: config)
        )
        return result.namedAgent
    }

    public func updateNamedAgent(namedAgentID: NamedAgentID, config: NamedAgentConfig) async throws -> NamedAgent {
        let result: NamedAgentResult = try await connection.request(
            method: "namedAgent.update",
            params: NamedAgentUpdateParams(namedAgentID: namedAgentID, config: config)
        )
        return result.namedAgent
    }

    public func deleteNamedAgent(namedAgentID: NamedAgentID) async throws {
        let _: NamedAgentDeleteResult = try await connection.request(
            method: "namedAgent.delete",
            params: NamedAgentDeleteParams(namedAgentID: namedAgentID)
        )
    }

    /// Continue on a note card: delivers the conversation's waiting notes
    /// in a run, or returns no run when none are waiting.
    public func continueDelegation(
        workspaceID: WorkspaceID,
        conversationID: ConversationID
    ) async throws -> ConversationContinueDelegationResult {
        try await connection.request(
            method: "conversation.continueDelegation",
            params: ConversationContinueDelegationParams(workspaceID: workspaceID, conversationID: conversationID)
        )
    }

    /// Send to Parent in a delegated child: its deferred reports wake the
    /// parent, at once or when the parent's running turn ends.
    public func sendToParent(
        workspaceID: WorkspaceID,
        conversationID: ConversationID
    ) async throws -> ConversationSendToParentResult {
        try await connection.request(
            method: "conversation.sendToParent",
            params: ConversationSendToParentParams(workspaceID: workspaceID, conversationID: conversationID)
        )
    }

    /// Begin a sign-in, or re-join the one already running for this agent.
    /// Progress arrives as `agent.signInEvent` notifications; the result only
    /// says the flow was accepted.
    /// Omit `workspaceID` to run the login in the agent's own home — Settings
    /// has no workspace, and a fresh install may have none at all.
    public func signInToAgent(
        agentID: AgentID,
        workspaceID: WorkspaceID? = nil,
        methodID: String? = nil
    ) async throws -> AgentSignInResult {
        try await connection.signInToAgent(
            agentID: agentID,
            workspaceID: workspaceID,
            methodID: methodID
        )
    }

    public func cancelAgentSignIn(
        agentID: AgentID,
        authSessionID: AgentAuthSessionID
    ) async throws {
        try await connection.cancelAgentSignIn(agentID: agentID, authSessionID: authSessionID)
    }

    /// Declare a terminal login complete. Core closes the login terminal,
    /// restarts the adapter, and reports the outcome via `agent.signInEvent`.
    public func finishAgentSignIn(
        agentID: AgentID,
        authSessionID: AgentAuthSessionID
    ) async throws {
        try await connection.finishAgentSignIn(agentID: agentID, authSessionID: authSessionID)
    }

    /// Install the Node runtime Ottam owns, or join the install already
    /// running. Progress arrives as `runtime.installEvent`; the result only
    /// says the work was accepted.
    public func installRuntime() async throws -> RuntimeInstallResult {
        try await connection.installRuntime()
    }

    public func cancelRuntimeInstall(installID: RuntimeInstallID) async throws {
        try await connection.cancelRuntimeInstall(installID: installID)
    }

    /// Install one agent's pinned adapter into Ottam's managed store, or
    /// join the install already running for it. Progress arrives as
    /// `agent.installEvent`; the result only says the work was accepted.
    public func installAgentAdapter(agentID: AgentID) async throws -> AgentInstallResult {
        try await connection.installAgentAdapter(agentID: agentID)
    }

    public func cancelAgentAdapterInstall(installID: AgentInstallID) async throws {
        try await connection.cancelAgentAdapterInstall(installID: installID)
    }

    /// Remove one agent's installed adapter, and with `removeHome` its
    /// Ottam-managed home too. Core shuts the adapter down first; the
    /// agent reports `notInstalled` afterwards.
    public func uninstallAgentAdapter(agentID: AgentID, removeHome: Bool, operationKey: String? = nil) async throws {
        try await connection.uninstallAgentAdapter(agentID: agentID, removeHome: removeHome, operationKey: operationKey)
    }

    /// `workspaceID` nil lists engines before any workspace exists.
    public func listEngines(
        workspaceID: WorkspaceID?,
        refreshRuntime: Bool = false
    ) async throws -> EngineListResult {
        try await connection.listEngines(
            workspaceID: workspaceID,
            refreshRuntime: refreshRuntime
        )
    }

    /// The composer is about to use `engineID`. Core fills its catalog in the
    /// background if missing or stale; the result lands as `engine.changed`.
    public func prepareEngine(engineID: EngineID) async throws {
        try await connection.prepareEngine(engineID: engineID)
    }

    /// Re-probes `engineID`'s models whatever the catalog's freshness and
    /// returns once the probe settles; throws when it failed, leaving the
    /// cached models. A changed list lands as `engine.changed`.
    public func refreshEngineModels(engineID: EngineID) async throws {
        try await connection.refreshEngineModels(engineID: engineID)
    }

    public func createConversation(
        workspaceID: WorkspaceID,
        workingRoot: WorkingRootSelection,
        contextProjectIDs: [ProjectID] = [],
        title: String? = nil,
        message: ConversationInitialMessage? = nil,
        createWorktree: Bool = false,
        worktreeBaseRef: String? = nil
    ) async throws -> ConversationCreateResult {
        try await connection.createConversation(
            workspaceID: workspaceID,
            workingRoot: workingRoot,
            contextProjectIDs: contextProjectIDs,
            title: title,
            message: message,
            createWorktree: createWorktree,
            worktreeBaseRef: worktreeBaseRef
        )
    }

    public func worktreeBaseBranches(
        workspaceID: WorkspaceID,
        projectSourceID: ProjectSourceID
    ) async throws -> WorktreeBaseBranchesResult {
        try await connection.worktreeBaseBranches(
            workspaceID: workspaceID,
            projectSourceID: projectSourceID
        )
    }

    public func worktreeStatus(
        workspaceID: WorkspaceID,
        projectSourceID: ProjectSourceID
    ) async throws -> WorktreeStatusResult {
        try await connection.worktreeStatus(workspaceID: workspaceID, projectSourceID: projectSourceID)
    }

    public func removeWorktree(
        workspaceID: WorkspaceID,
        projectSourceID: ProjectSourceID
    ) async throws -> WorktreeRemoveResult {
        try await connection.removeWorktree(workspaceID: workspaceID, projectSourceID: projectSourceID)
    }

    public func listConversations(workspaceID: WorkspaceID) async throws -> ConversationListResult {
        try await connection.listConversations(workspaceID: workspaceID)
    }

    public func deleteConversation(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        children: ConversationDeleteChildren = .keep,
        confirmedWorktrees: [ProjectSourceID]? = nil
    ) async throws -> ConversationDeleteResult {
        try await connection.deleteConversation(
            workspaceID: workspaceID,
            conversationID: conversationID,
            children: children,
            confirmedWorktrees: confirmedWorktrees
        )
    }

    public func getConversation(
        workspaceID: WorkspaceID,
        conversationID: ConversationID
    ) async throws -> ConversationGetResult {
        try await connection.getConversation(workspaceID: workspaceID, conversationID: conversationID)
    }

    public func listConversationTranscript(workspaceID: WorkspaceID, conversationID: ConversationID, cursor: String? = nil, subagentThreadID: String? = nil) async throws -> ConversationListTranscriptResult {
        try await connection.listConversationTranscript(workspaceID: workspaceID, conversationID: conversationID, cursor: cursor, subagentThreadID: subagentThreadID)
    }

    public func readConversationTranscriptBody(workspaceID: WorkspaceID, conversationID: ConversationID, itemID: String, revision: UInt64, offset: UInt64) async throws -> ConversationReadTranscriptBodyResult {
        try await connection.readConversationTranscriptBody(workspaceID: workspaceID, conversationID: conversationID, itemID: itemID, revision: revision, offset: offset)
    }

    public func readConversationTranscriptPayload(_ params: ConversationReadTranscriptPayloadParams) async throws -> ConversationReadTranscriptPayloadResult {
        try await connection.readConversationTranscriptPayload(params)
    }

    public func listConversationRuns(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        limit: Int? = nil,
        cursor: String? = nil
    ) async throws -> ConversationListRunsResult {
        try await connection.listConversationRuns(
            workspaceID: workspaceID,
            conversationID: conversationID,
            limit: limit,
            cursor: cursor
        )
    }

    public func listConversationRunInputs(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        limit: Int? = nil,
        cursor: String? = nil
    ) async throws -> ConversationListRunInputsResult {
        try await connection.listConversationRunInputs(
            workspaceID: workspaceID,
            conversationID: conversationID,
            limit: limit,
            cursor: cursor
        )
    }

    public func postConversationMessage(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        message: String,
        attachmentIDs: [ConversationAttachmentID] = [],
        idempotencyKey: String
    ) async throws -> ConversationPostMessageResult {
        try await connection.postConversationMessage(
            workspaceID: workspaceID,
            conversationID: conversationID,
            message: message,
            attachmentIDs: attachmentIDs,
            idempotencyKey: idempotencyKey
        )
    }

    public func createConversationAttachment(
        workspaceID: WorkspaceID,
        sourcePath: String,
        mimeType: String,
        width: Int,
        height: Int,
        sourceKind: ConversationAttachmentSourceKind,
        originPath: String? = nil,
        idempotencyKey: String
    ) async throws -> ConversationCreateAttachmentResult {
        try await connection.createConversationAttachment(
            workspaceID: workspaceID,
            sourcePath: sourcePath,
            mimeType: mimeType,
            width: width,
            height: height,
            sourceKind: sourceKind,
            originPath: originPath,
            idempotencyKey: idempotencyKey
        )
    }

    public func discardConversationAttachment(
        workspaceID: WorkspaceID,
        attachmentID: ConversationAttachmentID
    ) async throws -> ConversationDiscardAttachmentResult {
        try await connection.discardConversationAttachment(
            workspaceID: workspaceID,
            attachmentID: attachmentID
        )
    }

    public func startConversationRun(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        engineID: EngineID,
        modelID: String? = nil,
        modeID: String? = nil,
        thoughtLevelID: String? = nil,
        runInputID: ConversationRunInputID
    ) async throws -> ConversationStartRunResult {
        try await connection.startConversationRun(
            workspaceID: workspaceID,
            conversationID: conversationID,
            engineID: engineID,
            modelID: modelID,
            modeID: modeID,
            thoughtLevelID: thoughtLevelID,
            runInputID: runInputID
        )
    }

    public func cancelConversationRun(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        runID: ConversationRunID
    ) async throws -> ConversationCancelRunResult {
        try await connection.cancelConversationRun(
            workspaceID: workspaceID,
            conversationID: conversationID,
            runID: runID
        )
    }

    public func stopBackgroundTask(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        runID: ConversationRunID,
        asyncTaskID: String
    ) async throws -> ConversationStopBackgroundTaskResult {
        try await connection.stopBackgroundTask(
            workspaceID: workspaceID,
            conversationID: conversationID,
            runID: runID,
            asyncTaskID: asyncTaskID
        )
    }

    public func setConversationMode(
        _ params: ConversationSetModeParams
    ) async throws -> ConversationSetModeResult {
        try await connection.setConversationMode(params)
    }

    public func setConversationAlwaysAllowToolActions(
        _ params: ConversationSetAlwaysAllowToolActionsParams
    ) async throws -> ToolPermissionsState {
        try await connection.setConversationAlwaysAllowToolActions(params)
    }

    public func toolPermissions() async throws -> ToolPermissionsState {
        try await connection.toolPermissions()
    }

    public func setToolPermissions(_ state: ToolPermissionsState) async throws -> ToolPermissionsState {
        try await connection.setToolPermissions(state)
    }

    public func steerConversationRun(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        runID: ConversationRunID,
        message: String,
        attachmentIDs: [ConversationAttachmentID] = [],
        idempotencyKey: String
    ) async throws -> ConversationSteerRunResult {
        try await connection.steerConversationRun(
            workspaceID: workspaceID,
            conversationID: conversationID,
            runID: runID,
            message: message,
            attachmentIDs: attachmentIDs,
            idempotencyKey: idempotencyKey
        )
    }

    public func resolveConversationRunInputDelivery(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        runInputID: ConversationRunInputID,
        resolution: RunInputDeliveryResolution
    ) async throws -> ConversationResolveRunInputDeliveryResult {
        try await connection.resolveConversationRunInputDelivery(
            workspaceID: workspaceID,
            conversationID: conversationID,
            runInputID: runInputID,
            resolution: resolution
        )
    }

    public func openProject(path: String) async throws -> ProjectOpenPathResult {
        try await connection.openProject(path: path)
    }

    public func listWorkspaces(includeArchived: Bool = false) async throws -> WorkspaceListResult {
        try await connection.listWorkspaces(includeArchived: includeArchived)
    }

    public func createWorkspace(displayName: String) async throws -> WorkspaceDetail {
        try await connection.createWorkspace(displayName: displayName)
    }

    public func openWorkspace(workspaceID: WorkspaceID) async throws -> WorkspaceDetail {
        try await connection.openWorkspace(workspaceID: workspaceID)
    }

    public func getWorkspace(workspaceID: WorkspaceID) async throws -> WorkspaceDetail {
        try await connection.getWorkspace(workspaceID: workspaceID)
    }

    public func updateWorkspace(workspaceID: WorkspaceID, displayName: String) async throws -> WorkspaceDetail {
        try await connection.updateWorkspace(workspaceID: workspaceID, displayName: displayName)
    }

    public func archiveWorkspace(workspaceID: WorkspaceID) async throws -> WorkspaceSummary {
        try await connection.archiveWorkspace(workspaceID: workspaceID)
    }

    public func restoreWorkspace(workspaceID: WorkspaceID) async throws -> WorkspaceSummary {
        try await connection.restoreWorkspace(workspaceID: workspaceID)
    }

    public func addProject(workspaceID: WorkspaceID, path: String) async throws -> WorkspaceAddProjectResult {
        try await connection.addProject(workspaceID: workspaceID, path: path)
    }

    public func removeProject(workspaceID: WorkspaceID, projectID: ProjectID) async throws -> WorkspaceDetail {
        try await connection.removeProject(workspaceID: workspaceID, projectID: projectID)
    }

    public func openTerminal(
        workspaceID: WorkspaceID,
        workingRoot: WorkingRootSelection,
        rows: UInt16,
        cols: UInt16,
        cwd: String? = nil
    ) async throws -> TerminalSessionSummary {
        try await connection.openTerminal(
            workspaceID: workspaceID,
            workingRoot: workingRoot,
            rows: rows,
            cols: cols,
            cwd: cwd
        )
    }

    public func writeTerminal(sessionID: TerminalSessionID, data: Data) async throws {
        try await connection.writeTerminal(sessionID: sessionID, data: data)
    }

    public func resizeTerminal(sessionID: TerminalSessionID, rows: UInt16, cols: UInt16) async throws {
        try await connection.resizeTerminal(sessionID: sessionID, rows: rows, cols: cols)
    }

    public func closeTerminal(sessionID: TerminalSessionID) async throws {
        try await connection.closeTerminal(sessionID: sessionID)
    }

    public func deleteTerminal(workspaceID: WorkspaceID, terminalID: TerminalID) async throws {
        try await connection.deleteTerminal(workspaceID: workspaceID, terminalID: terminalID)
    }

    public func updateTerminalMetadata(workspaceID: WorkspaceID, terminalID: TerminalID, title: String?) async throws {
        try await connection.updateTerminalMetadata(workspaceID: workspaceID, terminalID: terminalID, title: title)
    }

    /// `workspaceID` scopes the lookup when given; a login terminal belongs to
    /// no workspace and is addressed by terminal id alone.
    public func replayTerminal(workspaceID: WorkspaceID? = nil, terminalID: TerminalID, maxBytes: UInt64? = nil) async throws -> TerminalReplayResult {
        try await connection.replayTerminal(workspaceID: workspaceID, terminalID: terminalID, maxBytes: maxBytes)
    }

    /// Registers the handlers for an agent's permission requests and, when
    /// given, its questions; both route the same way.
    public func registerPermissionHandler(
        workspaceID: WorkspaceID,
        conversationID: ConversationID? = nil,
        handler: @escaping AgentPermissionHandler,
        questionHandler: AgentQuestionHandler? = nil
    ) async -> AgentPermissionRegistrationToken {
        await permissionRouter.register(
            workspaceID: workspaceID,
            conversationID: conversationID,
            handler: handler,
            questionHandler: questionHandler
        )
    }

    public func updatePermissionRegistration(
        _ token: AgentPermissionRegistrationToken,
        workspaceID: WorkspaceID,
        conversationID: ConversationID?
    ) async {
        await permissionRouter.update(
            token,
            workspaceID: workspaceID,
            conversationID: conversationID
        )
    }

    public func focusPermissionRegistration(_ token: AgentPermissionRegistrationToken) async {
        await permissionRouter.focus(token)
    }

    public func unregisterPermissionHandler(_ token: AgentPermissionRegistrationToken) async {
        await permissionRouter.unregister(token)
    }

    public func subscribeToEvents(
        filter: AgentEventFilter = .all,
        handler: @escaping @Sendable (AgentNotification) async -> Void
    ) async -> AgentEventSubscriptionToken {
        await eventHub.subscribe(filter: filter, handler: handler)
    }

    public func unsubscribeFromEvents(_ token: AgentEventSubscriptionToken) async {
        await eventHub.unsubscribe(token)
    }
}
