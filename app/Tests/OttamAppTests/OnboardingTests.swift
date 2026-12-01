import Foundation
import OttamBackendClient
import Testing
@testable import OttamApp

private func agent(
    _ id: String,
    harness: String? = nil,
    homeKind: AgentHomeKind = .managed,
    installed: Bool = true,
    source: AgentAdapterSource = .npm,
    authState: AgentAuthState = .unknown
) -> AgentSummary {
    AgentSummary(
        harnessID: harness ?? id,
        homeKind: homeKind,
        agentID: AgentID(id),
        displayName: id,
        vendorName: "Vendor",
        accountLabel: "Account",
        accountKind: .subscription,
        signInScope: .home,
        runtime: AgentRuntimeStatus(
            availability: .ready, component: nil, foundMajor: nil, minimumMajor: nil,
            nodeVersion: nil, npxVersion: nil
        ),
        adapter: AgentAdapterStatus(
            lifecycle: .stopped, authState: authState, authMethods: [],
            steeringCapability: .unsupported, supportsImageInput: false, compatibility: [],
            credentialsSeen: false, generation: 0, lastError: nil
        ),
        adapterPackage: AgentAdapterPackage(
            name: "adapter", version: "1.0.0", source: source,
            installState: installed ? .installed : .notInstalled
        )
    )
}

private func engine(_ id: String, defaultModeID: String? = nil) -> EngineSummary {
    EngineSummary(
        engineID: EngineID(id), displayName: id, authState: .ready, installState: .ready,
        capabilities: [], models: [], modes: [], defaultModeID: defaultModeID, thoughtLevels: [],
        steeringCapability: .unsupported, authMethods: []
    )
}

private func temporaryHome() throws -> URL {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("onboarding-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
    return url
}

@Suite("Onboarding launch decision")
struct OnboardingStoreTests {
    @Test("a fresh home opens onboarding")
    func freshHome() throws {
        let home = try temporaryHome()
        let store = OnboardingStore(directory: home)
        #expect(store.launchNeedsOnboarding(environment: [:]))
        // Core creates the database once running; a relaunch before any
        // Continue still opens onboarding.
        FileManager.default.createFile(atPath: home.appendingPathComponent("ottam.sqlite").path, contents: Data())
        #expect(store.launchNeedsOnboarding(environment: [:]))
        #expect(store.load()?.status == .inProgress)
    }

    @Test("a home that predates onboarding is recorded complete and skips it")
    func legacyHome() throws {
        let home = try temporaryHome()
        FileManager.default.createFile(atPath: home.appendingPathComponent("ottam.sqlite").path, contents: Data())
        let store = OnboardingStore(directory: home)
        #expect(!store.launchNeedsOnboarding(environment: [:]))
        #expect(store.load() == .complete)
    }

    @Test("an unfinished onboarding resumes even after core created its database")
    func inProgressResumes() throws {
        let home = try temporaryHome()
        let store = OnboardingStore(directory: home)
        try store.save(OnboardingRecord(status: .inProgress, selectedHarnessIDs: ["codex"]))
        FileManager.default.createFile(atPath: store.databaseURL.path, contents: Data())
        #expect(store.launchNeedsOnboarding(environment: [:]))
        #expect(store.load()?.selectedHarnessIDs == ["codex"])
    }

    @Test("UI test runs skip onboarding unless they force it")
    func environmentOverrides() throws {
        let store = OnboardingStore(directory: try temporaryHome())
        #expect(!store.launchNeedsOnboarding(environment: ["OTTAM_UI_TEST_MODE": "1"]))
        #expect(store.launchNeedsOnboarding(environment: ["OTTAM_UI_TEST_MODE": "1", "OTTAM_ONBOARDING": "1"]))
        #expect(!store.launchNeedsOnboarding(environment: ["OTTAM_ONBOARDING": "0"]))
    }
}

@Suite("Onboarding progress")
struct OnboardingProgressTests {
    @Test("no saved choice starts at Choose")
    func noChoice() {
        #expect(OnboardingProgress.resumeStep(record: nil, agents: [agent("codex")]) == .chooseAgents)
    }

    @Test("an uninstalled chosen agent resumes at Install")
    func resumesAtInstall() {
        let record = OnboardingRecord(status: .inProgress, selectedHarnessIDs: ["codex", "claude"])
        let agents = [agent("codex"), agent("claude", installed: false)]
        #expect(OnboardingProgress.resumeStep(record: record, agents: agents) == .install)
    }

    @Test("a Node-launched agent without a working runtime resumes at Install, where Node installs")
    func missingNodeResumesAtInstall() {
        let record = OnboardingRecord(status: .inProgress, selectedHarnessIDs: ["codex"])
        var codex = agent("codex", authState: .ready)
        codex.runtime = AgentRuntimeStatus(
            availability: .missing, component: nil, foundMajor: nil, minimumMajor: nil,
            nodeVersion: nil, npxVersion: nil
        )
        #expect(OnboardingProgress.resumeStep(record: record, agents: [codex]) == .install)
        // A prebuilt binary has nothing for Install to fix.
        var binary = agent("codex", source: .binary, authState: .ready)
        binary.runtime = codex.runtime
        #expect(OnboardingProgress.resumeStep(record: record, agents: [binary]) != .install)
    }

    @Test("a chosen CLI setup with only an Ottam profile resumes at Install, which adds it")
    func layoutPendingResumesAtInstall() {
        let record = OnboardingRecord(status: .inProgress, selectedHarnessIDs: ["codex"], cliSetupHarnessIDs: ["codex"])
        #expect(OnboardingProgress.resumeStep(record: record, agents: [agent("codex")]) == .install)
        #expect(OnboardingProgress.resumeStep(record: record, agents: []) == .install)
    }

    @Test("installed but not signed in resumes at Sign In; all signed in goes to the named agent")
    func resumesAfterInstall() {
        let record = OnboardingRecord(status: .inProgress, selectedHarnessIDs: ["codex"])
        #expect(OnboardingProgress.resumeStep(record: record, agents: [agent("codex")]) == .signIn)
        #expect(OnboardingProgress.resumeStep(record: record, agents: [agent("codex", authState: .ready)]) == .namedAgent)
    }

    @Test("a choice is served only by an instance in its layout")
    func instanceMatchesLayout() {
        let agents = [
            agent("codex.work", harness: "codex"),
            agent("codex.cli", harness: "codex", homeKind: .existing),
        ]
        #expect(OnboardingProgress.instance(harnessID: "codex", usesCLISetup: true, agents: agents)?.agentID == AgentID("codex.cli"))
        #expect(OnboardingProgress.instance(harnessID: "codex", usesCLISetup: false, agents: agents)?.agentID == AgentID("codex.work"))
        #expect(OnboardingProgress.instance(harnessID: "codex", usesCLISetup: true, agents: [agents[0]]) == nil)
        #expect(OnboardingProgress.instance(harnessID: "claude", usesCLISetup: false, agents: agents) == nil)
    }

    @Test("unchecking or switching layout drops only what onboarding created")
    func unchosenInstances() {
        let agents = [
            agent("codex.mine", harness: "codex"),
            agent("codex.made", harness: "codex"),
            agent("claude.cli", harness: "claude", homeKind: .existing),
        ]
        let created = [AgentID("codex.made"), AgentID("claude.cli")]
        let ids = { (selected: [String], cliSetup: Set<String>) in
            OnboardingProgress.unchosen(created: created, selected: selected, cliSetup: cliSetup, agents: agents).map(\.agentID.rawValue)
        }
        #expect(ids(["codex", "claude"], ["claude"]).isEmpty)
        // Unchecked: its created instance goes; one the user had stays.
        #expect(ids(["claude"], ["claude"]) == ["codex.made"])
        // Switched from the CLI setup to an Ottam profile.
        #expect(ids(["codex", "claude"], []) == ["claude.cli"])
    }

    @Test("a record from before created instances were kept still resumes")
    func legacyRecordDecodes() throws {
        let data = Data(#"{"status":"inProgress","selectedHarnessIDs":["codex"],"cliSetupHarnessIDs":[]}"#.utf8)
        let record = try JSONDecoder().decode(OnboardingRecord.self, from: data)
        #expect(record.selectedHarnessIDs == ["codex"])
        #expect(record.createdAgentIDs.isEmpty)
        let saved = OnboardingRecord(status: .inProgress, selectedHarnessIDs: ["codex"], createdAgentIDs: [AgentID("codex.made")])
        #expect(try JSONDecoder().decode(OnboardingRecord.self, from: JSONEncoder().encode(saved)) == saved)
    }

    @Test("suggestions go to the first chosen agent, not the engine list's first")
    func defaultEngineFollowsChoice() {
        let chosen = [agent("codex"), agent("claude")]
        let engines = [engine("claude"), engine("codex")]
        #expect(OnboardingProgress.defaultEngine(chosen: chosen, engines: engines)?.engineID == EngineID("codex"))
        #expect(OnboardingProgress.defaultEngine(chosen: chosen, engines: [engine("claude")])?.engineID == EngineID("claude"))
        #expect(OnboardingProgress.defaultEngine(chosen: [], engines: engines) == nil)
    }

    @Test("the implementer waits for the agent's modes; read-only roles do not")
    func writingRoleWaitsForModes() throws {
        let implementer = try #require(OnboardingRolePreset.all.filter(\.writes).first)
        let reviewer = try #require(OnboardingRolePreset.all.filter { !$0.writes }.first)
        #expect(!OnboardingProgress.canAdd(implementer, on: engine("codex")))
        #expect(OnboardingProgress.canAdd(implementer, on: engine("codex", defaultModeID: "auto")))
        #expect(OnboardingProgress.canAdd(reviewer, on: engine("codex")))
        #expect(!OnboardingProgress.canAdd(reviewer, on: nil))
    }

    @Test("role presets use names core accepts and only the implementer writes")
    func presets() {
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-_"))
        for preset in OnboardingRolePreset.all {
            #expect(preset.name.unicodeScalars.allSatisfy(allowed.contains))
        }
        #expect(OnboardingRolePreset.all.filter(\.writes).map(\.id) == ["implementer"])
    }
}
