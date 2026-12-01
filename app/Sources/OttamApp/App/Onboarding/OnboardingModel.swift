import Foundation
import Observation
import OttamBackendClient
import OttamPresentationLogic
import OttamWorkspaceLogic

/// First-launch onboarding's state: which agents the user chose, and driving
/// their layout, install, sign-in, and the first named agent. Install and
/// sign-in state stay with the process-wide controllers and `agent.list`;
/// this only decides what to start next.
@MainActor
@Observable
final class OnboardingModel {
    let runtime: OttamAppRuntime
    let agents: AgentsSettingsModel
    let namedAgents: NamedAgentsSettingsModel
    let signIn = AgentSignInController()

    private(set) var step: OnboardingStep = .intro
    /// Harness IDs in the order the picker lists them.
    private(set) var selected: [String]
    private(set) var cliSetup: Set<String>
    /// Instances this onboarding created, recorded as each is made.
    @ObservationIgnored private var created: [AgentID]
    private(set) var errorText: String?
    private(set) var isPreparing = false
    /// Agents whose sign-in recheck is in flight, so their row can show a
    /// spinner while it runs and Check Again once it settles.
    private(set) var rechecking: Set<AgentID> = []
    @ObservationIgnored private var autoStarted: Set<String> = []
    @ObservationIgnored private var nodeAutoStarted = false
    @ObservationIgnored private var probed: Set<AgentID> = []
    /// While `start()` runs, core becoming ready is its own doing, not a
    /// reconnect.
    @ObservationIgnored private var isStarting = false

    init(runtime: OttamAppRuntime) {
        self.runtime = runtime
        agents = AgentsSettingsModel(client: runtime.client)
        namedAgents = NamedAgentsSettingsModel(client: runtime.client)
        let record = runtime.onboardingStore.load()
        selected = record?.selectedHarnessIDs ?? []
        cliSetup = Set(record?.cliSetupHarnessIDs ?? [])
        created = record?.createdAgentIDs ?? []
    }

    /// The agents the picker offers, in core's order.
    var harnesses: [AgentHarnessSummary] { agents.harnesses }

    // MARK: Startup

    func start() async {
        isStarting = true
        defer { isStarting = false }
        await runtime.start()
        await runtime.runtimeInstall.start()
        await runtime.agentInstall.start()
        await signIn.configure(workspaceID: nil, backend: runtime.client)
        signIn.onSignedIn = { [weak self] _ in self?.agents.requestReload() }
        await agents.load()
        do { try await agents.detectSetups() } catch { errorText = error.localizedDescription }
    }

    /// After a core restart: re-read what the failed start never got. An
    /// Install step that ran without the agent list sets layouts again.
    func coreBecameReady() async {
        guard !isStarting else { return }
        errorText = nil
        await agents.load()
        do { try await agents.detectSetups() } catch { errorText = error.localizedDescription }
        if step == .install {
            await prepareInstall()
        } else {
            drive()
        }
    }

    /// Why the agent list never loaded, while it has not: every step needs
    /// it, and the later reloads wait for a first success.
    var agentListError: String? { agents.didLoadOnce ? nil : agents.errorText }

    func retryAgentList() async {
        await agents.load()
        guard agents.didLoadOnce else { return }
        do { try await agents.detectSetups() } catch { errorText = error.localizedDescription }
        if step == .install { await prepareInstall() }
    }

    /// Leaves the intro for wherever a resumed onboarding should pick up.
    func finishIntro() async {
        while !agents.didLoadOnce, agents.errorText == nil, !Task.isCancelled {
            try? await Task.sleep(for: .milliseconds(100))
        }
        let resume = OnboardingProgress.resumeStep(record: record, agents: agents.agents)
        enter(resume)
    }

    // MARK: Choose

    func isSelected(_ harnessID: String) -> Bool { selected.contains(harnessID) }

    func setSelected(_ harnessID: String, _ isOn: Bool) {
        if isOn, !selected.contains(harnessID) {
            selected = harnesses.map(\.harnessID).filter { $0 == harnessID || selected.contains($0) }
        } else if !isOn {
            selected.removeAll { $0 == harnessID }
            cliSetup.remove(harnessID)
        }
    }

    func usesCLISetup(_ harnessID: String) -> Bool { cliSetup.contains(harnessID) }

    func setUsesCLISetup(_ harnessID: String, _ isOn: Bool) {
        if isOn { cliSetup.insert(harnessID) } else { cliSetup.remove(harnessID) }
    }

    func harness(_ harnessID: String) -> AgentHarnessSummary? { agents.harness(harnessID) }

    func detected(_ harnessID: String) -> AgentDetectedSetup? {
        agents.detectedSetups.first { $0.harnessID == harnessID && $0.available }
    }

    var canContinueFromChoose: Bool { !selected.isEmpty && agents.didLoadOnce && !isPreparing }

    func continueFromChoose() {
        // Unrecorded, a relaunch could not resume this choice; stay with the
        // error instead.
        guard save() else { return }
        enter(.install)
    }

    // MARK: Install

    func instance(_ harnessID: String) -> AgentSummary? {
        OnboardingProgress.instance(harnessID: harnessID, usesCLISetup: cliSetup.contains(harnessID), agents: agents.agents)
    }

    var chosenInstances: [AgentSummary] { selected.compactMap(instance) }

    /// Node is in the plan while any chosen agent needs it and it is not ready,
    /// and stays listed (as done) once installed here.
    var needsNode: Bool {
        selected.compactMap(instance).contains { EngineRuntimeProblem(adapterOf: $0) != nil }
    }

    /// Core is still looking for Node for a chosen agent that runs on it. The
    /// search can run the user's login shell twice, which on a heavily
    /// configured Mac takes seconds — long enough to need saying.
    var isCheckingNode: Bool {
        selected.compactMap(instance).contains(where: Self.isCheckingNode)
    }

    static func isCheckingNode(_ agent: AgentSummary) -> Bool {
        agent.adapterPackage?.source != .binary && agent.runtime.availability == .checking
    }

    /// Node installed here, yet core still reports a chosen agent unable to
    /// use it: a first run slowed past the version probe's budget, say. The
    /// row offers Check Again rather than a "Waiting" with no way on. An
    /// `OTTAM_NODE` override outranks the installed runtime, so it is named:
    /// otherwise the row blames Node the user just watched install.
    var nodeProblemAfterInstall: String? {
        guard runtime.runtimeInstall.state.phase == .ready else { return nil }
        for agent in selected.compactMap(instance) {
            guard let problem = EngineRuntimeProblem(adapterOf: agent) else { continue }
            return agent.runtime.source == .override ? "OTTAM_NODE is not a working Node.js" : problem.title
        }
        return nil
    }

    var showsNodeRow: Bool { needsNode || nodeAutoStarted || isCheckingNode }

    func cancelNode() { runtime.runtimeInstall.cancel() }

    func recheckNode() { agents.requestRuntimeRefresh() }

    var installComplete: Bool {
        !selected.isEmpty && !isPreparing
            && selected.allSatisfy { harnessID in
                guard let agent = instance(harnessID) else { return false }
                return OnboardingProgress.isInstalled(agent) && EngineRuntimeProblem(adapterOf: agent) == nil
            }
    }

    /// Removes what onboarding created for agents no longer chosen, creates
    /// one instance per choice that has none in its layout, then starts
    /// installs. Each creation is recorded at once, so a retry or a resumed
    /// launch finds the instance instead of making a second.
    private func prepareInstall() async {
        isPreparing = true
        errorText = nil
        if !agents.didLoadOnce { await agents.load() }
        // Without the list every choice looks like it has no instance, and
        // this would create profiles that already exist. A reconnect retries.
        guard agents.didLoadOnce else {
            errorText = agents.errorText
            isPreparing = false
            return
        }
        await removeUnchosen()
        for harnessID in selected where instance(harnessID) == nil {
            do {
                let agentID = if cliSetup.contains(harnessID) {
                    try await agents.addExistingSetup(harnessID: harnessID)
                } else {
                    // Named for the product, as the profile a seeded home
                    // already shows.
                    try await agents.createProfile(harnessID: harnessID, label: harness(harnessID)?.displayName ?? harnessID)
                }
                if !created.contains(agentID) { created.append(agentID) }
                save()
            } catch {
                errorText = error.localizedDescription
            }
        }
        await agents.load()
        // Before driving: drive() waits out preparation.
        isPreparing = false
        drive()
    }

    /// Starts whatever can start now: Node first when a chosen agent needs it,
    /// then every adapter whose runtime is ready. Each starts automatically
    /// once; after a failure or cancel the row's Retry starts it again.
    func drive() {
        guard step == .install, !isPreparing else { return }
        let nodeState = runtime.runtimeInstall.state
        if needsNode, !nodeAutoStarted, !nodeState.isInFlight {
            nodeAutoStarted = true
            runtime.runtimeInstall.install()
        }
        for harnessID in selected where !autoStarted.contains(harnessID) {
            guard let agent = instance(harnessID), !OnboardingProgress.isInstalled(agent) else { continue }
            // Started mid-search, core refuses the npm install, and the row
            // would fail before Node had a chance to install.
            if EngineRuntimeProblem(adapterOf: agent) != nil || Self.isCheckingNode(agent) { continue }
            autoStarted.insert(harnessID)
            runtime.agentInstall.install(agentID: AgentID(harnessID))
        }
    }

    /// Deletes the instances onboarding created that no choice uses now. An
    /// Ottam profile goes with its home; a CLI setup only detaches, and core
    /// never purges a CLI home.
    private func removeUnchosen() async {
        let unchosen = OnboardingProgress.unchosen(created: created, selected: selected, cliSetup: cliSetup, agents: agents.agents)
        for agent in unchosen {
            do {
                try await agents.deleteProfile(agentID: agent.agentID, purge: agent.homeKind != .existing)
                created.removeAll { $0 == agent.agentID }
            } catch {
                errorText = error.localizedDescription
            }
        }
        // Forget what is already gone, so the record holds only live IDs.
        let live = Set(agents.agents.map(\.agentID))
        created.removeAll { !live.contains($0) }
        if !unchosen.isEmpty { save() }
    }

    func retryNode() { runtime.runtimeInstall.install() }

    func retry(_ harnessID: String) {
        runtime.agentInstall.forgetOutcome(agentID: AgentID(harnessID))
        runtime.agentInstall.install(agentID: AgentID(harnessID))
    }

    func cancel(_ harnessID: String) { runtime.agentInstall.cancel(agentID: AgentID(harnessID)) }

    /// Drops a chosen agent, so one that will not install never blocks the
    /// rest, along with the instance onboarding created for it.
    func remove(_ harnessID: String) {
        runtime.agentInstall.cancel(agentID: AgentID(harnessID))
        selected.removeAll { $0 == harnessID }
        cliSetup.remove(harnessID)
        save()
        Task { await removeUnchosen() }
        if selected.isEmpty { enter(.chooseAgents) }
    }

    /// A finished Node install changes every agent's runtime status; reload
    /// with a fresh resolve before starting the adapters that waited on it.
    func runtimePhaseChanged(_ phase: RuntimeInstallPhase?) {
        if phase == .ready { agents.requestRuntimeRefresh() }
    }

    // MARK: Sign in

    var signInComplete: Bool {
        !chosenInstances.isEmpty && chosenInstances.count == selected.count
            && chosenInstances.allSatisfy(OnboardingProgress.isSignedIn)
    }

    /// Nothing persists sign-in across launches, so an agent nobody has
    /// started this session reads as unknown until core asks it once. A CLI
    /// setup is always asked: one already signed in never signs in here, and
    /// its recheck is what fills the model list the named-agent step offers.
    func probeUnknownSignIns() {
        for agent in chosenInstances where !probed.contains(agent.agentID) {
            let stopped = if case .stopped = AgentSetupStatus(agent: agent) { true } else { false }
            if stopped || agent.homeKind == .existing {
                probed.insert(agent.agentID)
                recheck(agent.agentID)
            }
        }
    }

    /// Asks core for the agent's sign-in once more. A row left stopped after
    /// it offers Check Again rather than a spinner that never resolves.
    func recheck(_ agentID: AgentID) {
        guard !rechecking.contains(agentID) else { return }
        rechecking.insert(agentID)
        Task {
            await agents.probeProfile(agentID: agentID)
            rechecking.remove(agentID)
        }
    }

    func startSignIn(_ agent: AgentSummary) {
        let presentation = AgentSettingsPresentation(agent: agent)
        signIn.signIn(agentID: agent.agentID, displayName: agent.displayName, methodID: presentation.providerSetupMethodID)
    }

    // MARK: Named agent

    /// The agent a new named agent runs on: the first one chosen here.
    var defaultEngine: EngineSummary? {
        OnboardingProgress.defaultEngine(chosen: chosenInstances, engines: namedAgents.engines)
    }

    func canAdd(_ preset: OnboardingRolePreset) -> Bool {
        addingPreset == nil && OnboardingProgress.canAdd(preset, on: defaultEngine)
    }

    func reloadNamedAgents() async { await namedAgents.load(workspaceID: nil) }

    /// Suggestions not yet added, by name.
    var suggestions: [OnboardingRolePreset] {
        let taken = Set(namedAgents.namedAgents.map { $0.name.lowercased() })
        return OnboardingRolePreset.all.filter { !taken.contains($0.name) }
    }

    private(set) var addingPreset: String?

    /// Adds a suggestion as is, on the default agent and model. A writing role
    /// starts in the agent's own default mode; the rest stay read-only, which
    /// an empty mode means.
    func add(_ preset: OnboardingRolePreset) async {
        guard let engine = defaultEngine, OnboardingProgress.canAdd(preset, on: engine) else { return }
        addingPreset = preset.name
        defer { addingPreset = nil }
        errorText = nil
        let config = NamedAgentConfig(
            name: preset.name,
            engineID: engine.engineID,
            modelID: nil,
            modeID: preset.writes ? engine.defaultModeID : nil,
            instructions: preset.instructions,
            avatarSeed: Int(preset.avatar.seed)
        )
        do { try await namedAgents.save(nil, config: config) } catch { errorText = error.localizedDescription }
    }

    var canFinish: Bool { !namedAgents.namedAgents.isEmpty }

    func finish() -> Bool {
        errorText = nil
        do {
            try runtime.completeOnboarding()
            return true
        } catch {
            errorText = error.localizedDescription
            return false
        }
    }

    // MARK: Steps

    private var record: OnboardingRecord {
        OnboardingRecord(status: .inProgress, selectedHarnessIDs: selected, cliSetupHarnessIDs: selected.filter(cliSetup.contains), createdAgentIDs: created)
    }

    @discardableResult
    private func save() -> Bool {
        do {
            try runtime.onboardingStore.save(record)
            return true
        } catch {
            errorText = error.localizedDescription
            return false
        }
    }

    private func enter(_ next: OnboardingStep) {
        step = next
        errorText = nil
        switch next {
        case .install:
            Task { await prepareInstall() }
        case .signIn:
            probeUnknownSignIns()
        case .namedAgent:
            Task { await reloadNamedAgents() }
        case .intro, .chooseAgents:
            break
        }
    }

    func continueFromInstall() { enter(.signIn) }
    func continueFromSignIn() { enter(.namedAgent) }

    /// Choose has no Back: onboarding has no way out but finishing.
    var canGoBack: Bool { step > .chooseAgents && !isPreparing }

    /// Steps back one page. Installs and sign-ins already started carry on,
    /// and returning to Install starts only what has not run yet.
    func goBack() {
        guard canGoBack, let previous = OnboardingStep(rawValue: step.rawValue - 1) else { return }
        enter(previous)
    }
}
