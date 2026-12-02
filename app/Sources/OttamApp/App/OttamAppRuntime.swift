import AppKit
import OttamBackendClient
import OttamPresentationLogic
import Observation

@MainActor
@Observable
final class OttamAppRuntime {
    enum ConnectionState: Equatable {
        case starting
        case ready(CoreInstanceID)
        case recovering(attempt: Int)
        case failed(String)
    }

    let client: OttamCoreProcessClient
    let windows = WorkspaceWindowRegistry()
    /// One managed Node runtime per Mac, so one install controller per process.
    /// Every surface that offers the install shares this state.
    let runtimeInstall: RuntimeInstallController
    /// Adapter installs, keyed per agent. Settings is the only surface today,
    /// but the state is process-wide for the same reason the runtime's is.
    let agentInstall: AgentInstallController
    /// Remote MCP servers' sign-ins, which Settings and chat cards share.
    let mcpSignIn: McpSignInController
    /// Nil outside release bundles, which alone carry a feed URL.
    let updater: AppUpdater?
    /// Core's attention for the sidebar, the Dock badge and banners.
    let attention: AttentionStore
    let focusReporter: FocusReporter
    /// Runs the embedded cua-driver daemon while core's switch is on; the app
    /// owns it so it runs on Ottam's grants.
    let computerUse: ComputerUseController
    /// Nil without a notification center: tests and UI-test runs.
    var notifications: NotificationPresenter? { attention.presenter }
    private(set) var connectionState: ConnectionState = .starting {
        didSet {
            // Observed here, not in the lifecycle handler, so every path
            // that reaches ready (startup, recovery, a replaced core) reseeds.
            guard case .ready(let instance) = connectionState, connectionState != oldValue else { return }
            attention.connected(to: instance)
            focusReporter.coreBecameReady()
            computerUse.coreBecameReady()
        }
    }
    private(set) var coreExitError: CoreExitError?
    private(set) var workspaces: [WorkspaceListItem] = []
    /// A one-shot deep-link into the Settings window, set just before
    /// `openWindow(id: "settings")` and cleared by the window on consumption.
    /// Deliberately transient — persisting it would make a plain ⌘, reopen
    /// whatever pane a deep-link once targeted.
    var pendingSettingsPane: SettingsPane?
    /// Whether first-launch onboarding still owns the app: decided once from
    /// `onboarding.json` before any scene, and cleared when it finishes.
    private(set) var onboardingPending: Bool
    let onboardingStore: OnboardingStore
    private(set) var workspaceListError: String?
    private var recoveryTask: Task<Void, Never>?
    private var lifecycleInstalled = false
    private var didStart = false

    init(
        client: OttamCoreProcessClient = OttamCoreProcessClient(
            executableURL: ReviewEnvironment.ottamCoreExecutableURL
        ),
        onboardingStore: OnboardingStore = .default(),
        updater: AppUpdater? = nil,
        notificationCenter: (any NotificationCenterCapability)? = nil
    ) {
        self.client = client
        self.onboardingStore = onboardingStore
        self.updater = updater
        self.attention = AttentionStore(
            client: client,
            presenter: notificationCenter.map {
                NotificationPresenter(center: $0, settings: .shared)
            }
        )
        self.focusReporter = FocusReporter(client: client, windows: windows)
        let environment = ProcessInfo.processInfo.environment
#if DEBUG
        let enableComputerUse = DevComputerUse.isRequested(environment: environment)
#else
        let enableComputerUse = false
#endif
        self.computerUse = ComputerUseController(
            daemon: ComputerUseDaemon(client: client),
            core: .live(client),
            enableOnReady: enableComputerUse,
            suppressed: environment["OTTAM_UI_TEST_MODE"] == "1"
        )
        self.onboardingPending = onboardingStore.launchNeedsOnboarding()
        self.runtimeInstall = RuntimeInstallController(client: client)
        self.agentInstall = AgentInstallController(client: client)
        self.mcpSignIn = McpSignInController(client: client)
        // Seed the chooser dimensions before Core is up; refreshed lists
        // replace the snapshot after startup.
        workspaces = WorkspaceListSnapshotCache.load()
        windows.suppressesDefaultWindow = onboardingPending
        let windows = self.windows
        updater?.start(canRemind: { windows.showsSidebar })
        if let presenter = attention.presenter {
            presenter.onOpen = { [weak self] workspaceID, conversationID in
                self?.reveal(conversationID, in: workspaceID)
            }
            let attention = self.attention
            focusReporter.onFocus = { [weak attention] conversationID in
                attention?.withdrawBanners(for: conversationID)
            }
        }
    }

    /// Brings a conversation forward from outside its window, as a banner
    /// click does, opening the workspace's window when it is closed.
    func reveal(_ conversationID: ConversationID, in workspaceID: WorkspaceID) {
        if windows.focus(workspaceID), let session = windows.session(for: workspaceID) {
            session.reveal(conversationID)
        } else {
            windows.open(workspaceID, runtime: self).session.reveal(conversationID)
        }
    }

    var activeWorkspaces: [WorkspaceListItem] {
        workspaces.filter { $0.workspace.archivedAt == nil }
    }

    var archivedWorkspaces: [WorkspaceListItem] {
        workspaces.filter { $0.workspace.archivedAt != nil }
    }

    /// Records onboarding as done; the caller then opens the Welcome window.
    func completeOnboarding() throws {
        try onboardingStore.save(.complete)
        onboardingPending = false
        windows.suppressesDefaultWindow = false
    }

    func start() async {
        if !lifecycleInstalled {
            lifecycleInstalled = true
            await client.setLifecycleHandler { [weak self] event in
                await self?.receiveLifecycleEvent(event)
            }
        }
        guard !didStart else { return }
        didStart = true
        // Off the startup path: a chat calls a server only once its workspace
        // has opened, long after this subscription lands.
        Task { await mcpSignIn.start() }
        // Off the startup path too: the first snapshot waits for the
        // subscription, so nothing here waits on it.
        attention.start()
        computerUse.start()
        await refreshWorkspaces()
    }

    func refreshWorkspaces() async {
        do {
            let result = try await client.listWorkspaces(includeArchived: true)
            workspaces = result.workspaces
            workspaceListError = nil
            coreExitError = nil
            WorkspaceListSnapshotCache.save(result.workspaces)
            if case .ready = connectionState {
                return
            }
            let initialized = try await client.initializeResult()
            connectionState = .ready(initialized.coreInstanceID)
        } catch {
            retainCoreExitError(error)
            workspaceListError = error.localizedDescription
            await recover(after: error)
        }
    }

    func createWorkspace(displayName: String) async throws -> WorkspaceDetail {
        let detail = try await client.createWorkspace(displayName: displayName)
        await refreshWorkspaces()
        return detail
    }

    func openWorkspace(_ workspaceID: WorkspaceID) async throws -> WorkspaceDetail {
        let detail = try await client.openWorkspace(workspaceID: workspaceID)
        await refreshWorkspaces()
        return detail
    }

    func getWorkspace(_ workspaceID: WorkspaceID) async throws -> WorkspaceDetail {
        try await client.getWorkspace(workspaceID: workspaceID)
    }

    func renameWorkspace(_ workspaceID: WorkspaceID, displayName: String) async throws -> WorkspaceDetail {
        let detail = try await client.updateWorkspace(
            workspaceID: workspaceID,
            displayName: displayName
        )
        await refreshWorkspaces()
        return detail
    }

    func archiveWorkspace(_ workspaceID: WorkspaceID) async throws {
        _ = try await client.archiveWorkspace(workspaceID: workspaceID)
        await refreshWorkspaces()
    }

    func restoreWorkspace(_ workspaceID: WorkspaceID) async throws {
        _ = try await client.restoreWorkspace(workspaceID: workspaceID)
        await refreshWorkspaces()
    }

    func addProject(workspaceID: WorkspaceID, path: String) async throws -> WorkspaceAddProjectResult {
        let result = try await client.addProject(workspaceID: workspaceID, path: path)
        await refreshWorkspaces()
        return result
    }

    func removeProject(workspaceID: WorkspaceID, projectID: ProjectID) async throws -> WorkspaceDetail {
        let detail = try await client.removeProject(
            workspaceID: workspaceID,
            projectID: projectID
        )
        await refreshWorkspaces()
        return detail
    }

    func openProject(path: String) async throws -> ProjectOpenPathResult {
        let result = try await client.openProject(path: path)
        await refreshWorkspaces()
        return result
    }

    func retryConnection() {
        recoveryTask?.cancel()
        recoveryTask = nil
        didStart = false
        coreExitError = nil
        connectionState = .starting
        Task { await start() }
    }

    private func recover(after error: Error) async {
        retainCoreExitError(error)
        guard recoveryTask == nil else { return }
        recoveryTask = Task { @MainActor [weak self] in
            guard let self else { return }
            let delays: [UInt64] = [250_000_000, 1_000_000_000, 3_000_000_000]
            var latestError = error
            for (index, delay) in delays.enumerated() {
                guard !Task.isCancelled else { return }
                connectionState = .recovering(attempt: index + 1)
                try? await Task.sleep(nanoseconds: delay)
                do {
                    let result = try await client.listWorkspaces(includeArchived: true)
                    let initialized = try await client.initializeResult()
                    workspaces = result.workspaces
                    workspaceListError = nil
                    coreExitError = nil
                    WorkspaceListSnapshotCache.save(result.workspaces)
                    connectionState = .ready(initialized.coreInstanceID)
                    recoveryTask = nil
                    return
                } catch {
                    latestError = error
                    retainCoreExitError(error)
                    workspaceListError = error.localizedDescription
                }
            }
            connectionState = .failed(latestError.localizedDescription)
            recoveryTask = nil
        }
    }

    private func receiveLifecycleEvent(_ event: CoreProcessLifecycleEvent) async {
        switch event {
        case .starting:
            if recoveryTask == nil {
                connectionState = .starting
            }
        case .ready(let result):
            connectionState = .ready(result.coreInstanceID)
        case .terminated(_, let error):
            connectionState = .recovering(attempt: 1)
            await recover(after: error.map(AgentConnectionError.coreExited) ?? .processTerminated)
        }
    }

    private func retainCoreExitError(_ error: Error) {
        if case AgentConnectionError.coreExited(let exitError) = error {
            coreExitError = exitError
        }
    }
}

struct WorkspaceWindowSnapshot: Equatable {
    let workspaceID: WorkspaceID
    let windowNumber: Int
    let title: String
    let isKeyWindow: Bool
}

/// Owns the open workspace windows, one per workspace.
@MainActor
@Observable
final class WorkspaceWindowRegistry {
    /// The main workspace window's actions, read by the menu-bar commands. Nil
    /// while another window (chooser, Settings) is main.
    var activeActions: OttamWindowActions?
    @ObservationIgnored private var controllers: [WorkspaceID: WorkspaceWindowController] = [:]
    @ObservationIgnored private weak var chooserWindow: NSWindow?
    /// Set while onboarding owns the launch, so a restore that brings back
    /// no workspace window does not open the Welcome window beside it.
    @ObservationIgnored var suppressesDefaultWindow = false

    init() {
        NotificationCenter.default.addObserver(
            forName: NSApplication.didFinishRestoringWindowsNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.didFinishRestoringWindows()
            }
        }
    }

    func registerChooser(_ window: NSWindow) {
        chooserWindow = window
    }

    /// SwiftUI skips the chooser whenever the app has saved windows, so a
    /// launch whose saved windows all fail to restore would start with none.
    private func didFinishRestoringWindows() {
        guard controllers.isEmpty, !suppressesDefaultWindow else { return }
        restorationLogger.notice("no workspace window restored; opening the default window")
        _ = NSApplication.shared.delegate?.applicationOpenUntitledFile?(NSApplication.shared)
    }

    func closeChooser() {
        chooserWindow?.performClose(nil)
        chooserWindow = nil
    }

    /// Shows the workspace's window, creating it on first open. Restoration
    /// passes the saved state and lets AppKit show the window.
    @discardableResult
    func open(
        _ workspaceID: WorkspaceID,
        runtime: OttamAppRuntime,
        restored: WorkspaceRestorationState? = nil,
        show: Bool = true
    ) -> WorkspaceWindowController {
        let controller = controllers[workspaceID] ?? {
            let session = WorkspaceWindowSession(workspaceID: workspaceID, runtime: runtime)
            if let restored {
                session.restored = restored
                session.restoredAtLaunch = true
            }
            let controller = WorkspaceWindowController(session: session, registry: self)
            if restored == nil, !controller.hasSavedFrame, let anchor = frontmostWindow {
                controller.cascade(from: anchor)
            }
            controllers[workspaceID] = controller
            return controller
        }()
        if show {
            NSApplication.shared.activate()
            controller.showWindow(nil)
        }
        return controller
    }

    func focus(_ workspaceID: WorkspaceID) -> Bool {
        guard let window = controllers[workspaceID]?.window else { return false }
        NSApplication.shared.activate()
        window.makeKeyAndOrderFront(nil)
        return true
    }

    func close(_ workspaceID: WorkspaceID) {
        controllers[workspaceID]?.close()
    }

    /// Called by a closing window.
    func release(_ controller: WorkspaceWindowController) {
        let workspaceID = controller.session.workspaceID
        guard controllers[workspaceID] === controller else { return }
        controllers.removeValue(forKey: workspaceID)
    }

    func contains(_ window: NSWindow, for workspaceID: WorkspaceID) -> Bool {
        controllers[workspaceID]?.window === window
    }

    func session(for workspaceID: WorkspaceID) -> WorkspaceWindowSession? {
        controllers[workspaceID]?.session
    }

    func session(owning window: NSWindow) -> WorkspaceWindowSession? {
        controllers.values.first { $0.window === window }?.session
    }

    var openWorkspaceCount: Int {
        controllers.count
    }

    /// Whether a workspace window is up with its sidebar open: the update
    /// button's only home.
    var showsSidebar: Bool {
        controllers.values.contains { $0.showsSidebar }
    }

    private var frontmostWindow: NSWindow? {
        let windows = Set(controllers.values.compactMap { $0.window.map(ObjectIdentifier.init) })
        return NSApplication.shared.orderedWindows.first { windows.contains(ObjectIdentifier($0)) }
    }

    var snapshots: [WorkspaceWindowSnapshot] {
        controllers.compactMap { workspaceID, controller in
            guard let window = controller.window else { return nil }
            return WorkspaceWindowSnapshot(
                workspaceID: workspaceID,
                windowNumber: window.windowNumber,
                title: window.title,
                isKeyWindow: window.isKeyWindow
            )
        }
        .sorted { $0.workspaceID.rawValue < $1.workspaceID.rawValue }
    }
}
