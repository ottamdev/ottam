import OttamCore
import Foundation

public protocol AgentConnection: Sendable {
    func request<Params: Encodable & Sendable, Result: Decodable & Sendable>(
        method: String,
        params: Params
    ) async throws -> Result

    func notify<Params: Codable & Sendable>(
        method: String,
        params: Params
    ) async throws

    func setNotificationHandler(_ handler: (@Sendable (AgentNotification) async -> Void)?) async

    func setClientRequestHandler(_ handler: AgentClientRequestHandler?) async

    func close() async
}

public struct AgentClientRequest: Sendable {
    public var id: RequestID
    public var method: String
    public var payload: Data

    public init(id: RequestID, method: String, payload: Data) {
        self.id = id
        self.method = method
        self.payload = payload
    }
}

public enum AgentClientResponse: Sendable {
    case success(JSONValue)
    case failure(AgentProtocolError)
}

public typealias AgentClientRequestHandler = @Sendable (AgentClientRequest) async -> AgentClientResponse
public typealias AgentPermissionHandler = @Sendable (AgentRequestPermissionParams) async -> AgentPermissionOutcome
/// Answers an agent's questions. Core withdrawing the request cancels the
/// calling task; the handler then returns `.cancelled`.
public typealias AgentQuestionHandler = @Sendable (AgentAskQuestionParams) async -> AgentQuestionOutcome

public struct AgentPermissionRegistrationToken: Hashable, Sendable {
    private let rawValue = UUID()

    public init() {}
}

public enum AgentConnectionError: Error, LocalizedError, Equatable, Sendable {
    case executableNotFound(String)
    case failedToStart(String)
    case invalidResponse(String)
    case responseTooLarge(Int)
    case requestTooLarge(Int)
    case processTerminated
    case coreExited(CoreExitError)
    case rpcError(code: Int, message: String, data: JSONValue?)

    public var errorDescription: String? {
        switch self {
        case .executableNotFound(let path):
            return "ottam-core was not found at \(path)"
        case .failedToStart(let message):
            return "Failed to start ottam-core: \(message)"
        case .invalidResponse(let message):
            return "ottam-core returned an invalid response: \(message)"
        case .responseTooLarge(let limit):
            return "ottam-core response exceeded \(limit) bytes"
        case .requestTooLarge(let limit):
            return "This is too large to send to ottam-core, which accepts at most \(limit / 1_048_576) MB at a time."
        case .processTerminated:
            return "ottam-core terminated before returning a response"
        case .coreExited(let error):
            return [error.message, error.details].compactMap { $0 }.joined(separator: "\n")
        case .rpcError(_, let message, _):
            return message
        }
    }
}

public typealias OttamCoreProcessError = AgentConnectionError

public extension AgentConnection {
    func listWorkspaces(includeArchived: Bool = false) async throws -> WorkspaceListResult {
        try await request(
            method: "workspace.list",
            params: WorkspaceListParams(includeArchived: includeArchived)
        )
    }

    func createWorkspace(displayName: String) async throws -> WorkspaceDetail {
        try await request(
            method: "workspace.create",
            params: WorkspaceCreateParams(displayName: displayName)
        )
    }

    func openWorkspace(workspaceID: WorkspaceID) async throws -> WorkspaceDetail {
        try await request(
            method: "workspace.open",
            params: WorkspaceIDParams(workspaceID: workspaceID)
        )
    }

    func getWorkspace(workspaceID: WorkspaceID) async throws -> WorkspaceDetail {
        try await request(
            method: "workspace.get",
            params: WorkspaceIDParams(workspaceID: workspaceID)
        )
    }

    func updateWorkspace(workspaceID: WorkspaceID, displayName: String) async throws -> WorkspaceDetail {
        try await request(
            method: "workspace.update",
            params: WorkspaceUpdateParams(workspaceID: workspaceID, displayName: displayName)
        )
    }

    func archiveWorkspace(workspaceID: WorkspaceID) async throws -> WorkspaceSummary {
        try await request(
            method: "workspace.archive",
            params: WorkspaceIDParams(workspaceID: workspaceID)
        )
    }

    func restoreWorkspace(workspaceID: WorkspaceID) async throws -> WorkspaceSummary {
        try await request(
            method: "workspace.restore",
            params: WorkspaceIDParams(workspaceID: workspaceID)
        )
    }

    func addProject(workspaceID: WorkspaceID, path: String) async throws -> WorkspaceAddProjectResult {
        try await request(
            method: "workspace.addProject",
            params: WorkspaceAddProjectParams(workspaceID: workspaceID, path: path)
        )
    }

    func removeProject(workspaceID: WorkspaceID, projectID: ProjectID) async throws -> WorkspaceDetail {
        try await request(
            method: "workspace.removeProject",
            params: WorkspaceRemoveProjectParams(
                workspaceID: workspaceID,
                projectID: projectID
            )
        )
    }

    func listAgents(refreshRuntime: Bool = false) async throws -> AgentListResult {
        try await request(
            method: "agent.list",
            params: AgentListParams(refreshRuntime: refreshRuntime ? true : nil)
        )
    }

    func agentAuthState(agentID: AgentID, refresh: Bool = false) async throws -> AgentAuthStateResult {
        try await request(method: "agent.authState", params: AgentAuthStateParams(agentID: agentID, refresh: refresh ? true : nil))
    }

    func agentHomeInfo(agentID: AgentID) async throws -> AgentHomeInfoResult {
        try await request(method: "agent.homeInfo", params: AgentHomeInfoParams(agentID: agentID))
    }

    func agentPlanUsage(agentID: AgentID, refresh: Bool = false) async throws -> AgentPlanUsageResult {
        try await request(
            method: "agent.planUsage",
            params: AgentPlanUsageParams(agentID: agentID, refresh: refresh ? true : nil)
        )
    }

    func storageRequest(method: String, limitGB: UInt64? = nil) async throws -> StorageStatusResult {
        try await request(method: method, params: StorageUpdateParams(limitGb: limitGB))
    }

    func signInToAgent(
        agentID: AgentID,
        workspaceID: WorkspaceID?,
        methodID: String?
    ) async throws -> AgentSignInResult {
        try await request(
            method: "agent.signIn",
            params: AgentSignInParams(
                agentID: agentID,
                workspaceID: workspaceID,
                methodID: methodID
            )
        )
    }

    func cancelAgentSignIn(agentID: AgentID, authSessionID: AgentAuthSessionID) async throws {
        let _: AgentEmptyResult = try await request(
            method: "agent.signInCancel",
            params: AgentSignInCancelParams(agentID: agentID, authSessionID: authSessionID)
        )
    }

    func installRuntime() async throws -> RuntimeInstallResult {
        try await request(method: "runtime.install", params: RuntimeInstallParams())
    }

    func cancelRuntimeInstall(installID: RuntimeInstallID) async throws {
        let _: RuntimeEmptyResult = try await request(
            method: "runtime.installCancel",
            params: RuntimeInstallCancelParams(installID: installID)
        )
    }

    func installAgentAdapter(agentID: AgentID) async throws -> AgentInstallResult {
        try await request(
            method: "agent.install",
            params: AgentInstallParams(agentID: agentID)
        )
    }

    func cancelAgentAdapterInstall(installID: AgentInstallID) async throws {
        let _: AgentEmptyResult = try await request(
            method: "agent.installCancel",
            params: AgentInstallCancelParams(installID: installID)
        )
    }

    func uninstallAgentAdapter(agentID: AgentID, removeHome: Bool, operationKey: String? = nil) async throws {
        let _: AgentEmptyResult = try await request(
            method: "agent.uninstall",
            params: AgentUninstallParams(operationKey: operationKey, agentID: agentID, removeHome: removeHome ? true : nil)
        )
    }

    func finishAgentSignIn(agentID: AgentID, authSessionID: AgentAuthSessionID) async throws {
        let _: AgentEmptyResult = try await request(
            method: "agent.signInFinish",
            params: AgentSignInFinishParams(agentID: agentID, authSessionID: authSessionID)
        )
    }

    func openProject(path: String) async throws -> ProjectOpenPathResult {
        try await request(
            method: "project.openPath",
            params: ProjectOpenPathParams(path: path)
        )
    }

    func diffSnapshot(
        projectSourceID: ProjectSourceID,
        target: GitDiffTarget = .workingTree
    ) async throws -> CoreDiffSnapshot {
        try await request(
            method: "git.diffSnapshot",
            params: GitDiffSnapshotParams(projectSourceID: projectSourceID, target: target)
        )
    }

    func gitLog(projectSourceID: ProjectSourceID, baseRef: String?) async throws -> GitLogResult {
        try await request(
            method: "git.log",
            params: GitLogParams(projectSourceID: projectSourceID, baseRef: baseRef)
        )
    }

    func gitBranches(projectSourceID: ProjectSourceID) async throws -> GitBranchesResult {
        try await request(
            method: "git.branches",
            params: GitSourceParams(projectSourceID: projectSourceID)
        )
    }

    func listEngines(
        workspaceID: WorkspaceID?,
        refreshRuntime: Bool = false
    ) async throws -> EngineListResult {
        try await request(
            method: "engine.list",
            params: EngineListParams(
                workspaceID: workspaceID,
                refreshRuntime: refreshRuntime ? true : nil
            )
        )
    }

    func prepareEngine(engineID: EngineID) async throws {
        let _: EnginePrepareResult = try await request(
            method: "engine.prepare",
            params: EnginePrepareParams(engineID: engineID)
        )
    }

    func refreshEngineModels(engineID: EngineID) async throws {
        let _: EngineRefreshModelsResult = try await request(
            method: "engine.refreshModels",
            params: EngineRefreshModelsParams(engineID: engineID)
        )
    }

    func createConversation(
        workspaceID: WorkspaceID,
        workingRoot: WorkingRootSelection,
        contextProjectIDs: [ProjectID] = [],
        title: String? = nil,
        message: ConversationInitialMessage? = nil,
        createWorktree: Bool = false,
        worktreeBaseRef: String? = nil
    ) async throws -> ConversationCreateResult {
        try await request(
            method: "conversation.create",
            params: ConversationCreateParams(
                workspaceID: workspaceID,
                workingRoot: workingRoot,
                contextProjectIDs: contextProjectIDs,
                title: title,
                message: message,
                createWorktree: createWorktree,
                worktreeBaseRef: worktreeBaseRef
            )
        )
    }

    func worktreeBaseBranches(
        workspaceID: WorkspaceID,
        projectSourceID: ProjectSourceID
    ) async throws -> WorktreeBaseBranchesResult {
        try await request(
            method: "worktree.baseBranches",
            params: WorktreeSourceParams(workspaceID: workspaceID, projectSourceID: projectSourceID)
        )
    }

    func worktreeStatus(
        workspaceID: WorkspaceID,
        projectSourceID: ProjectSourceID
    ) async throws -> WorktreeStatusResult {
        try await request(
            method: "worktree.status",
            params: WorktreeSourceParams(workspaceID: workspaceID, projectSourceID: projectSourceID)
        )
    }

    func removeWorktree(
        workspaceID: WorkspaceID,
        projectSourceID: ProjectSourceID
    ) async throws -> WorktreeRemoveResult {
        try await request(
            method: "worktree.remove",
            params: WorktreeSourceParams(workspaceID: workspaceID, projectSourceID: projectSourceID)
        )
    }

    func listConversations(workspaceID: WorkspaceID) async throws -> ConversationListResult {
        try await request(
            method: "conversation.list",
            params: ConversationListParams(workspaceID: workspaceID)
        )
    }

    func deleteConversation(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        children: ConversationDeleteChildren,
        confirmedWorktrees: [ProjectSourceID]?
    ) async throws -> ConversationDeleteResult {
        try await request(
            method: "conversation.delete",
            params: ConversationDeleteParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                children: children,
                confirmedWorktreeSourceIDs: confirmedWorktrees?.map(\.rawValue)
            )
        )
    }

    func getConversation(
        workspaceID: WorkspaceID,
        conversationID: ConversationID
    ) async throws -> ConversationGetResult {
        try await request(
            method: "conversation.get",
            params: ConversationGetParams(workspaceID: workspaceID, conversationID: conversationID)
        )
    }

    func listConversationTranscript(workspaceID: WorkspaceID, conversationID: ConversationID, cursor: String? = nil, subagentThreadID: String? = nil) async throws -> ConversationListTranscriptResult {
        try await request(method: "conversation.listTranscript", params: ConversationListTranscriptParams(workspaceID: workspaceID, conversationID: conversationID, cursor: cursor, subagentThreadID: subagentThreadID))
    }

    func readConversationTranscriptBody(workspaceID: WorkspaceID, conversationID: ConversationID, itemID: String, revision: UInt64, offset: UInt64) async throws -> ConversationReadTranscriptBodyResult {
        try await request(method: "conversation.readTranscriptBody", params: ConversationReadTranscriptBodyParams(workspaceID: workspaceID, conversationID: conversationID, itemID: itemID, revision: revision, offset: offset))
    }

    func readConversationTranscriptPayload(_ params: ConversationReadTranscriptPayloadParams) async throws -> ConversationReadTranscriptPayloadResult {
        try await request(method: "conversation.readTranscriptPayload", params: params)
    }

    func listConversationRuns(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        limit: Int? = nil,
        cursor: String? = nil
    ) async throws -> ConversationListRunsResult {
        try await request(
            method: "conversation.listRuns",
            params: ConversationListRunsParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                limit: limit,
                cursor: cursor
            )
        )
    }

    func listConversationRunInputs(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        limit: Int? = nil,
        cursor: String? = nil
    ) async throws -> ConversationListRunInputsResult {
        try await request(
            method: "conversation.listRunInputs",
            params: ConversationListRunInputsParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                limit: limit,
                cursor: cursor
            )
        )
    }

    func postConversationMessage(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        message: String,
        attachmentIDs: [ConversationAttachmentID] = [],
        idempotencyKey: String
    ) async throws -> ConversationPostMessageResult {
        try await request(
            method: "conversation.postMessage",
            params: ConversationPostMessageParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                message: message,
                idempotencyKey: idempotencyKey,
                attachmentIDs: attachmentIDs
            )
        )
    }

    /// Hands Core the path to a file the client wrote. Image bytes cannot cross
    /// JSONL — the frame cap is 1 MiB on both sides — so Core copies from disk
    /// and the caller deletes its temp file afterwards.
    func createConversationAttachment(
        workspaceID: WorkspaceID,
        sourcePath: String,
        mimeType: String,
        width: Int,
        height: Int,
        sourceKind: ConversationAttachmentSourceKind,
        originPath: String? = nil,
        idempotencyKey: String
    ) async throws -> ConversationCreateAttachmentResult {
        try await request(
            method: "conversation.createAttachment",
            params: ConversationCreateAttachmentParams(
                workspaceID: workspaceID,
                sourcePath: sourcePath,
                mimeType: mimeType,
                width: width,
                height: height,
                sourceKind: sourceKind,
                originPath: originPath,
                idempotencyKey: idempotencyKey
            )
        )
    }

    func discardConversationAttachment(
        workspaceID: WorkspaceID,
        attachmentID: ConversationAttachmentID
    ) async throws -> ConversationDiscardAttachmentResult {
        try await request(
            method: "conversation.discardAttachment",
            params: ConversationDiscardAttachmentParams(
                workspaceID: workspaceID,
                attachmentID: attachmentID
            )
        )
    }

    func startConversationRun(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        engineID: EngineID,
        modelID: String? = nil,
        modeID: String? = nil,
        thoughtLevelID: String? = nil,
        runInputID: ConversationRunInputID
    ) async throws -> ConversationStartRunResult {
        try await request(
            method: "conversation.startRun",
            params: ConversationStartRunParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                engineID: engineID,
                modelID: modelID,
                modeID: modeID,
                thoughtLevelID: thoughtLevelID,
                runInputID: runInputID
            )
        )
    }

    func cancelConversationRun(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        runID: ConversationRunID
    ) async throws -> ConversationCancelRunResult {
        try await request(
            method: "conversation.cancelRun",
            params: ConversationCancelRunParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                runID: runID
            )
        )
    }

    /// Asks the agent to stop a background task `runID` started. The task's
    /// end arrives as a transcript revision; `stopped` says only whether the
    /// agent found it running.
    func stopBackgroundTask(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        runID: ConversationRunID,
        asyncTaskID: String
    ) async throws -> ConversationStopBackgroundTaskResult {
        try await request(
            method: "conversation.stopBackgroundTask",
            params: ConversationStopBackgroundTaskParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                runID: runID,
                asyncTaskID: asyncTaskID
            )
        )
    }

    func setConversationMode(
        _ params: ConversationSetModeParams
    ) async throws -> ConversationSetModeResult {
        try await request(method: "conversation.setMode", params: params)
    }

    func setConversationAlwaysAllowToolActions(
        _ params: ConversationSetAlwaysAllowToolActionsParams
    ) async throws -> ToolPermissionsState {
        try await request(method: "conversation.setAlwaysAllowToolActions", params: params)
    }

    func toolPermissions() async throws -> ToolPermissionsState {
        try await request(method: "toolPermissions.get", params: ToolPermissionsGetParams())
    }

    func setToolPermissions(_ state: ToolPermissionsState) async throws -> ToolPermissionsState {
        try await request(method: "toolPermissions.set", params: state)
    }

    func steerConversationRun(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        runID: ConversationRunID,
        message: String,
        attachmentIDs: [ConversationAttachmentID] = [],
        idempotencyKey: String
    ) async throws -> ConversationSteerRunResult {
        try await request(
            method: "conversation.steerRun",
            params: ConversationSteerRunParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                runID: runID,
                message: message,
                idempotencyKey: idempotencyKey,
                attachmentIDs: attachmentIDs
            )
        )
    }

    func resolveConversationRunInputDelivery(
        workspaceID: WorkspaceID,
        conversationID: ConversationID,
        runInputID: ConversationRunInputID,
        resolution: RunInputDeliveryResolution
    ) async throws -> ConversationResolveRunInputDeliveryResult {
        try await request(
            method: "conversation.resolveRunInputDelivery",
            params: ConversationResolveRunInputDeliveryParams(
                workspaceID: workspaceID,
                conversationID: conversationID,
                runInputID: runInputID,
                resolution: resolution
            )
        )
    }

    func openTerminal(
        workspaceID: WorkspaceID,
        workingRoot: WorkingRootSelection,
        rows: UInt16,
        cols: UInt16,
        cwd: String? = nil
    ) async throws -> TerminalSessionSummary {
        try await request(
            method: "terminal.open",
            params: TerminalOpenParams(
                workspaceID: workspaceID,
                workingRoot: workingRoot,
                rows: rows,
                cols: cols,
                cwd: cwd
            )
        )
    }

    func writeTerminal(sessionID: TerminalSessionID, data: Data) async throws {
        _ = try await request(
            method: "terminal.write",
            params: TerminalWriteParams(sessionID: sessionID, dataBase64: data.base64EncodedString())
        ) as TerminalEmptyResult
    }

    func resizeTerminal(sessionID: TerminalSessionID, rows: UInt16, cols: UInt16) async throws {
        _ = try await request(
            method: "terminal.resize",
            params: TerminalResizeParams(sessionID: sessionID, rows: rows, cols: cols)
        ) as TerminalEmptyResult
    }

    func closeTerminal(sessionID: TerminalSessionID) async throws {
        _ = try await request(
            method: "terminal.close",
            params: TerminalCloseParams(sessionID: sessionID)
        ) as TerminalEmptyResult
    }

    func deleteTerminal(workspaceID: WorkspaceID, terminalID: TerminalID) async throws {
        _ = try await request(
            method: "terminal.delete",
            params: TerminalDeleteParams(workspaceID: workspaceID, terminalID: terminalID)
        ) as TerminalEmptyResult
    }

    func updateTerminalMetadata(workspaceID: WorkspaceID, terminalID: TerminalID, title: String?) async throws {
        _ = try await request(
            method: "terminal.updateMetadata",
            params: TerminalUpdateMetadataParams(workspaceID: workspaceID, terminalID: terminalID, title: title)
        ) as TerminalEmptyResult
    }

    func replayTerminal(workspaceID: WorkspaceID?, terminalID: TerminalID, maxBytes: UInt64? = nil) async throws -> TerminalReplayResult {
        try await request(
            method: "terminal.replay",
            params: TerminalReplayParams(workspaceID: workspaceID, terminalID: terminalID, maxBytes: maxBytes)
        )
    }

    func initialize(
        clientName: String = "OttamApp",
        clientVersion: String = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.0.0"
    ) async throws -> InitializeResult {
        let params = InitializeParams(
            clientInfo: ClientInfo(name: clientName, version: clientVersion),
            capabilities: Capabilities.app
        )
        return try await request(method: "initialize", params: params)
    }

    func sendInitialized() async throws {
        try await notify(method: "initialized", params: InitializedParams())
    }
}
