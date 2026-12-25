import Testing
@testable import OttamApp

@Suite("Chat selector default row")
struct ChatSelectorDefaultRowTests {
    private typealias Option = ChatSelectorDefaultRow.Option

    /// Claude's model select, as recorded: an alias named as the default and
    /// described by the model it runs, beside that model's own option.
    private let claudeModels = [
        Option(id: "default", label: "Default (recommended)", description: "Opus 5.5"),
        Option(id: "opus", label: "Opus 5.5", description: "For complex work and everyday tasks"),
        Option(id: "fable", label: "Fable 5.2", description: "For your toughest challenges")
    ]

    private let claudeLevels = [
        Option(id: "default", label: "Default"),
        Option(id: "low", label: "Low"),
        Option(id: "medium", label: "Medium"),
        Option(id: "high", label: "High")
    ]

    @Test("An alias is hidden and its model checked and captioned in its place")
    func aliasResolvesToItsModel() {
        #expect(ChatSelectorDefaultRow.aliases(claudeModels) == ["default": "opus"])
        let page = ChatSelectorDefaultRow.page(options: claudeModels, defaultID: "default", selectedID: nil)
        #expect(page.options.map(\.id) == ["opus", "fable"])
        #expect(page.checkedID == "opus")
        #expect(page.defaultID == "opus")
    }

    @Test("A pick of the alias reads as its model; another pick moves the check, not the caption")
    func picksAgainstAnAlias() {
        let alias = ChatSelectorDefaultRow.page(options: claudeModels, defaultID: "default", selectedID: "default")
        #expect(alias.checkedID == "opus")
        let fable = ChatSelectorDefaultRow.page(options: claudeModels, defaultID: "default", selectedID: "fable")
        #expect(fable.checkedID == "fable")
        #expect(fable.defaultID == "opus")
    }

    /// Antigravity and Oh-My-Pi name a real mode "Default": no other option
    /// carries its description, so it is the mode itself, not an alias.
    @Test("An option named Default without a matching description stays, uncaptioned")
    func realDefaultNamedOptionStays() {
        let modes = [
            Option(id: "default", label: "Default", description: "Ask before edits and commands"),
            Option(id: "plan", label: "Plan")
        ]
        let page = ChatSelectorDefaultRow.page(options: modes, defaultID: "default", selectedID: nil)
        #expect(page.options.map(\.id) == ["default", "plan"])
        #expect(page.checkedID == "default")
        #expect(!ChatSelectorDefaultRow.badges(label: "Default"))
        #expect(ChatSelectorDefaultRow.badges(label: "Opus 5.5"))
    }

    @Test("A default the agent does not list is neither checked nor captioned")
    func unlistedDefault() {
        let page = ChatSelectorDefaultRow.page(
            options: [Option(id: "opus", label: "Opus")], defaultID: "retired", selectedID: nil
        )
        #expect(page.checkedID == nil)
        #expect(page.defaultID == nil)
    }

    @Test("A pick the agent no longer lists checks nothing rather than the default")
    func unlistedPick() {
        let page = ChatSelectorDefaultRow.page(options: claudeModels, defaultID: "default", selectedID: "retired")
        #expect(page.checkedID == nil, "the retired pick is still what gets sent")
        #expect(page.defaultID == "opus")
    }

    @Test("Rule 1: a concrete level the agent reported is captioned, and nothing is sent")
    func reportedLevelIsTheAgentsDefault() {
        let effort = ChatSelectorDefaultRow.effort(
            levels: claudeLevels.dropFirst().map { $0 }, reported: "high", recommended: "medium", engineDefault: nil
        )
        #expect(effort.unpickedID == "high")
        #expect(effort.isAgentDefault)
        #expect(effort.sentWithoutPick == nil)
    }

    @Test("Rule 2: the agent's own default level is hidden; the recommendation stands for it")
    func agentDefaultLevelResolvesToRecommendation() {
        let effort = ChatSelectorDefaultRow.effort(
            levels: claudeLevels, reported: "default", recommended: "medium", engineDefault: "default"
        )
        #expect(effort.levels.map(\.id) == ["low", "medium", "high"])
        #expect(effort.unpickedID == "medium")
        #expect(effort.isAgentDefault)
        #expect(effort.sentWithoutPick == nil)
    }

    @Test("Rule 3: an unobserved model's recommendation is checked without a caption, and sent")
    func unobservedModelSendsRecommendation() {
        let effort = ChatSelectorDefaultRow.effort(
            levels: claudeLevels, reported: nil, recommended: "low", engineDefault: "default"
        )
        #expect(effort.unpickedID == "low")
        #expect(!effort.isAgentDefault)
        #expect(effort.sentWithoutPick == "low")
    }

    @Test("Rule 4: Medium, else the engine-wide level, else the middle, sent")
    func fallbackLevels() {
        let withMedium = ChatSelectorDefaultRow.effort(
            levels: claudeLevels, reported: nil, recommended: nil, engineDefault: "high"
        )
        #expect(withMedium.sentWithoutPick == "medium")

        let noMedium = [Option(id: "low", label: "Low"), Option(id: "high", label: "High"),
                        Option(id: "max", label: "Max")]
        let engineWide = ChatSelectorDefaultRow.effort(
            levels: noMedium, reported: nil, recommended: nil, engineDefault: "max"
        )
        #expect(engineWide.sentWithoutPick == "max")
        let middle = ChatSelectorDefaultRow.effort(
            levels: noMedium, reported: "default", recommended: "medium", engineDefault: nil
        )
        #expect(middle.sentWithoutPick == "high", "an agent default without a usable recommendation")
        #expect(!middle.isAgentDefault)
    }

    @Test("A model without levels has no effort")
    func noLevels() {
        let effort = ChatSelectorDefaultRow.effort(
            levels: [Option(id: "default", label: "Default")], reported: "default", recommended: nil, engineDefault: nil
        )
        #expect(effort.levels.isEmpty)
        #expect(effort.unpickedID == nil)
    }
}
