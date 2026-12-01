import Foundation
import OttamBackendClient
import Testing
@testable import OttamApp

/// Which engine an `engine.list` answer has core prepare, and when the new
/// chat's engine may move.
@MainActor
@Suite("Engine prepare")
struct EnginePrepareTests {
    private func engine(_ id: String, auth: EngineAuthState = .ready) -> EngineSummary {
        EngineSummary(
            engineID: EngineID(id), displayName: id,
            authState: auth, installState: .ready,
            capabilities: [], models: [], modes: [], thoughtLevels: [],
            steeringCapability: .interruptThenPrompt, authMethods: [], runtime: nil
        )
    }

    private func makeModel() -> ChatWorkspaceModel {
        ChatWorkspaceModel(defaults: UserDefaults(suiteName: "engine-prepare-\(UUID())")!)
    }

    @Test("load prepares the defaulted engine nobody picked")
    func loadPreparesTheDefault() {
        let model = makeModel()
        var prepared: [EngineID] = []
        model.applyListedEngines([engine("claude"), engine("codex")], onLoad: true) { prepared.append($0) }
        #expect(model.draftEngineID == EngineID("claude"))
        #expect(prepared == [EngineID("claude")])
    }

    @Test("a verdict that signs the default out keeps it, and prepares no other engine")
    func refreshKeepsADefaultTheProbeSignedOut() {
        let model = makeModel()
        var prepared: [EngineID] = []
        model.applyListedEngines([engine("claude"), engine("codex")], onLoad: true) { prepared.append($0) }
        model.applyListedEngines(
            [engine("claude", auth: .missing), engine("codex")], onLoad: false
        ) { prepared.append($0) }
        #expect(model.draftEngineID == EngineID("claude"))
        #expect(!prepared.contains(EngineID("codex")))
    }

    @Test("an already unusable choice lands on a ready engine, which is not prepared")
    func landingDoesNotPrepare() {
        let model = makeModel()
        model.draftEngineID = EngineID("claude")
        var prepared: [EngineID] = []
        model.applyListedEngines(
            [engine("claude", auth: .missing), engine("codex", auth: .missing)], onLoad: true
        ) { prepared.append($0) }
        #expect(model.draftEngineID == EngineID("claude"))
        prepared.removeAll()

        // Setup made codex ready while the saved choice was already signed out.
        model.applyListedEngines(
            [engine("claude", auth: .missing), engine("codex")], onLoad: false
        ) { prepared.append($0) }
        #expect(model.draftEngineID == EngineID("codex"))
        #expect(prepared.isEmpty)

        // Picking it makes it the user's: the next list prepares it.
        model.selectedEngineID = EngineID("codex")
        model.applyListedEngines(
            [engine("claude", auth: .missing), engine("codex")], onLoad: false
        ) { prepared.append($0) }
        #expect(prepared == [EngineID("codex")])
    }
}
