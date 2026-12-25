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

    @Test("A model with no recommendation sends the Medium it checks, not a confirmed default level")
    func agentDefaultLevelWithoutRecommendation() {
        var engine = claude()
        engine.models.append(.init(modelID: "haiku", displayName: "Haiku 4.5"))
        let model = makeModel(engine)
        openChat(model, engine: EngineID("claude"), modelID: "haiku", level: "default")
        #expect(model.effortPage.checkedID == "medium")
        #expect(model.effortPage.defaultID == nil)
        #expect(model.effectiveThoughtLevelID == "medium", "sending default would run what the CLI picks")
    }

    @Test("A chat whose model the agent no longer lists names that model, with nothing checked")
    func existingChatOnUnlistedModel() {
        let model = makeModel(claude())
        openChat(model, engine: EngineID("claude"), modelID: "claude-opus-4", level: nil)
        #expect(model.modelPage.checkedID == nil)
        #expect(model.selectedModelName == "claude-opus-4")
        #expect(model.modelID(for: chat) == "claude-opus-4")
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

    @Test("The chip names the agent only when another configured agent shares its icon")
    func chipNamesAgentOnSharedIcon() {
        var claude = claude()
        claude.brand = "anthropic"
        var codex = codex()
        codex.brand = "openai"
        let model = makeModel(claude)
        model.applyListedEngines([claude, codex], onLoad: false) { _ in }
        #expect(!model.chipNamesAgent)

        var work = claude
        work.engineID = EngineID("claude-work")
        work.displayName = "Claude Code — Work"
        model.applyListedEngines([claude, codex, work], onLoad: false) { _ in }
        #expect(model.chipNamesAgent, "two Claude agents draw the same tile")

        var unbranded = TranscriptFixture.engine()
        unbranded.engineID = EngineID("custom")
        unbranded.displayName = "Custom agent"
        unbranded.brand = nil
        model.applyListedEngines([claude, unbranded], onLoad: false) { _ in }
        #expect(!model.chipNamesAgent, "a monogram is not the Claude tile")
    }

    @Test("The composer names the product alone unless two agents run it")
    func composerNameDropsUnsharedLabel() {
        var claude = claude()
        claude.displayName = "Claude Code — Your setup"
        claude.productName = "Claude Code"
        var codex = codex()
        codex.displayName = "Codex — Your setup"
        codex.productName = "Codex"
        let model = makeModel(claude)
        model.applyListedEngines([claude, codex], onLoad: false) { _ in }
        #expect(model.composerName(for: claude) == "Claude Code")
        #expect(model.composerName(for: codex) == "Codex")

        var work = claude
        work.engineID = EngineID("claude-work")
        work.displayName = "Claude Code — Work"
        model.applyListedEngines([claude, codex, work], onLoad: false) { _ in }
        #expect(model.composerName(for: claude) == "Claude Code — Your setup")
        #expect(model.composerName(for: work) == "Claude Code — Work")
        #expect(model.composerName(for: codex) == "Codex")

        var older = codex
        older.productName = nil
        #expect(model.composerName(for: older) == "Codex — Your setup", "a server predating the field")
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
