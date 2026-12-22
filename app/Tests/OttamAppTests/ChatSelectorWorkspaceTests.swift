import Foundation
import OttamBackendClient
import Testing
@testable import OttamApp

/// The selector pages as the workspace model builds them from an engine list,
/// and the level each state sends.
@MainActor
@Suite("Chat selector workspace")
struct ChatSelectorWorkspaceTests {
    private let chat = ConversationID("chat")

    private func level(_ id: String) -> EngineSelectOption {
        EngineSelectOption(id: id, displayName: id.prefix(1).uppercased() + id.dropFirst())
    }

    /// Claude as recorded: an alias model, and an effort select whose current
    /// value is its own `default` level.
    private func claude() -> EngineSummary {
        var engine = TranscriptFixture.engine()
        engine.models = [
            .init(modelID: "default", displayName: "Default (recommended)", description: "Opus 5.5",
                  recommendedThoughtLevelID: "medium"),
            .init(modelID: "opus", displayName: "Opus 5.5", recommendedThoughtLevelID: "medium"),
            .init(modelID: "fable", displayName: "Fable 5.2", recommendedThoughtLevelID: "medium")
        ]
        engine.defaultModelID = "default"
        engine.thoughtLevels = ["default", "low", "medium", "high"].map(level)
        engine.defaultThoughtLevelID = "default"
        engine.modes = [.init(id: "default", displayName: "Manual"), .init(id: "plan", displayName: "Plan")]
        engine.defaultModeID = "default"
        return engine
    }

    /// Codex as recorded: concrete levels, one reported for the default model,
    /// and a recommendation on every model.
    private func codex() -> EngineSummary {
        var engine = TranscriptFixture.engine()
        engine.engineID = EngineID("codex")
        engine.displayName = "Codex"
        engine.models = [
            .init(modelID: "luna", displayName: "GPT-6 Luna", recommendedThoughtLevelID: "medium"),
            .init(modelID: "astra", displayName: "GPT-6.3 Astra", recommendedThoughtLevelID: "low")
        ]
        engine.defaultModelID = "luna"
        engine.thoughtLevels = ["low", "medium", "high"].map(level)
        engine.defaultThoughtLevelID = "high"
        return engine
    }

    private func makeModel(_ engine: EngineSummary) -> ChatWorkspaceModel {
        let model = ChatWorkspaceModel(defaults: UserDefaults(suiteName: "selector-\(UUID())")!)
        model.applyListedEngines([engine], onLoad: true) { _ in }
        model.selectedEngineID = engine.engineID
        return model
    }

    private func openChat(_ model: ChatWorkspaceModel, engine: EngineID, modelID: String?, level: String?) {
        model.selectedConversationID = chat
        model.noteConversationSelections(
            runs: [ConversationRunSummary(
                runID: .init("r1"), conversationID: chat, engineID: engine, modelID: nil, modeID: nil,
                thoughtLevelID: nil, status: .completed, startedAt: "2026-12-21T10:00:00Z",
                agentSessionID: AgentSessionID("external"), cost: .object([:]), error: .object([:])
            )],
            sessions: [AgentSessionSummary(
                agentSessionID: AgentSessionID("s1"), conversationID: chat, engineID: engine, state: .active,
                sourceScopeFingerprint: "scope", createdAt: "2026-12-21T10:00:00Z",
                lastUsedAt: "2026-12-21T10:00:00Z", currentModelID: modelID, currentThoughtLevelID: level
            )],
            conversationID: chat
        )
    }

    @Test("A new Claude chat names Opus 5.5 at Medium, captions both, and sends neither")
    func claudeDefaults() {
        let model = makeModel(claude())
        #expect(model.modelPage.options.map(\.id) == ["opus", "fable"])
        #expect(model.modelPage.checkedID == "opus")
        #expect(model.modelPage.defaultID == "opus")
        #expect(model.selectedModelName == "Opus 5.5")
        #expect(model.availableThoughtLevels.map(\.id) == ["low", "medium", "high"])
        #expect(model.effortPage.checkedID == "medium")
        #expect(model.effortPage.defaultID == "medium")
        #expect(model.selectedThoughtLevelLabel == "Medium")
        #expect(model.selectedModelID == nil)
        #expect(model.effectiveThoughtLevelID == nil, "the agent runs its own default")
        #expect(model.modePage.checkedID == "default")
        #expect(model.selectedModeLabel == "Manual")
    }

    @Test("A Claude model no session has run on sends its recommended level, uncaptioned")
    func claudeUnobservedModel() {
        let model = makeModel(claude())
        model.selectModel("fable")
        #expect(model.effortPage.checkedID == "medium")
        #expect(model.effortPage.defaultID == nil)
        #expect(model.effectiveThoughtLevelID == "medium")
        model.selectThoughtLevel("high")
        #expect(model.effectiveThoughtLevelID == "high")
        #expect(model.effortPage.checkedID == "high")
    }

    @Test("Going back to the captioned level in a chat names the agent's default level")
    func existingChatReturnsToDefault() {
        let model = makeModel(claude())
        openChat(model, engine: EngineID("claude"), modelID: "default", level: "high")
        #expect(model.effortPage.checkedID == "high")
        #expect(model.effortPage.defaultID == "medium")
        model.selectThoughtLevel(nil)
        #expect(model.effectiveThoughtLevelID == "default", "nil would keep the confirmed High")
        #expect(model.effortPage.checkedID == "medium")
        #expect(model.selectedModelName == "Opus 5.5", "the confirmed alias reads as its model")
    }

    @Test("Codex captions the level it reported, and sends an unobserved model's recommendation")
    func codexLevels() {
        var engine = codex()
        let model = makeModel(engine)
        #expect(model.effortPage.checkedID == "high")
        #expect(model.effortPage.defaultID == "high")
        #expect(model.effectiveThoughtLevelID == nil)

        model.selectModel("astra")
        #expect(model.effortPage.checkedID == "low")
        #expect(model.effortPage.defaultID == nil, "a recommendation is not what the agent reported")
        #expect(model.effectiveThoughtLevelID == "low")
        #expect(!model.effortPage.options.contains { $0.label == "Default" })

        engine.models[1].thoughtLevels = ["low", "medium", "high"].map(level)
        engine.models[1].defaultThoughtLevelID = "medium"
        model.applyListedEngines([engine], onLoad: false) { _ in }
        #expect(model.effortPage.checkedID == "medium")
        #expect(model.effortPage.defaultID == "medium")
        #expect(model.effectiveThoughtLevelID == nil)
    }

    @Test("An agent with no recommendation falls back to Medium, sent")
    func noRecommendation() {
        var engine = codex()
        engine.models = [.init(modelID: "luna", displayName: "Luna"), .init(modelID: "other", displayName: "Other")]
        let model = makeModel(engine)
        model.selectModel("other")
        #expect(model.effortPage.checkedID == "medium")
        #expect(model.effectiveThoughtLevelID == "medium")
    }
}
