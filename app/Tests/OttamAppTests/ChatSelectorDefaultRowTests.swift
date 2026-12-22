import Testing
@testable import OttamApp

@Suite("Chat selector default row")
struct ChatSelectorDefaultRowTests {
    @Test("A name that already says default is used as-is")
    func labelKeepsSelfDescribingName() {
        #expect(ChatSelectorDefaultRow.label("Default (recommended)") == "Default (recommended)")
        #expect(ChatSelectorDefaultRow.label("default") == "default")
    }

    @Test("Any other name is qualified, and an unknown one falls back")
    func labelQualifiesOtherNames() {
        #expect(ChatSelectorDefaultRow.label("GPT-5") == "Default — GPT-5")
        #expect(ChatSelectorDefaultRow.label(nil) == "Default")
    }

    /// Codex's shape: the default is one of the advertised models, so its row
    /// stands for the default instead of a separate row above the list.
    @Test("An advertised default is its own option's row")
    func advertisedDefaultIsItsOption() {
        let option = ChatSelectorDefaultRow.defaultOption(
            defaultID: "gpt-5",
            options: [
                (id: "gpt-5", label: "GPT-5"),
                (id: "gpt-5-codex", label: "GPT-5 Codex")
            ]
        )
        #expect(option == "gpt-5")
        #expect(ChatSelectorDefaultRow.badges(label: "GPT-5"))
    }

    /// Claude's shape: a literal `default` model whose display name already
    /// reads "Default (recommended)". It stands for the default, but a badge
    /// would only repeat its name.
    @Test("An option whose name says default stands for it without a badge")
    func selfDescribingOptionIsUnbadged() {
        let option = ChatSelectorDefaultRow.defaultOption(
            defaultID: "default",
            options: [
                (id: "default", label: "Default (recommended)"),
                (id: "opus", label: "Opus (1M context)")
            ]
        )
        #expect(option == "default")
        #expect(!ChatSelectorDefaultRow.badges(label: "Default (recommended)"))
    }

    @Test("A default the agent does not advertise keeps a row of its own")
    func unadvertisedDefaultKeepsOwnRow() {
        let option = ChatSelectorDefaultRow.defaultOption(
            defaultID: "retired-model",
            options: [(id: "opus", label: "Opus")]
        )
        #expect(option == nil)
    }

    @Test("An agent that reports no default keeps a row of its own")
    func noDefaultKeepsOwnRow() {
        let option = ChatSelectorDefaultRow.defaultOption(
            defaultID: nil,
            options: [(id: "default", label: "Default")]
        )
        #expect(option == nil)
    }

    @Test("An agent with no options at all keeps a row of its own")
    func emptyOptionsKeepOwnRow() {
        let option = ChatSelectorDefaultRow.defaultOption(defaultID: "default", options: [])
        #expect(option == nil)
    }
}
