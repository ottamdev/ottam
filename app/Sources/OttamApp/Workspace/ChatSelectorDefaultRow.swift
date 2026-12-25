import Foundation

/// How the Model, Effort and Mode pages of the composer's session selector
/// show what runs: only the agent's real options, exactly one checked, and the
/// one the agent runs on its own captioned "Default".
///
/// There is no "Default" row of its own. The captioned option stands for
/// following the agent: it reads as checked while nothing is picked, and
/// choosing it clears the pick rather than freezing today's default, so a
/// later change to the agent's default is followed.
///
/// Split out of the view because the view has no seam: deciding it here lets
/// the rules be tested without a rendered popover.
enum ChatSelectorDefaultRow {
    struct Option: Equatable {
        var id: String
        var label: String
        var description: String? = nil
    }

    /// One option page as drawn.
    struct Page: Equatable {
        var options: [Option]
        /// The row with the check: the pick, else what runs without one.
        var checkedID: String?
        /// The row captioned "Default", whose choice clears the pick.
        var defaultID: String?
    }

    /// Whether an option's name presents it as the agent's default rather
    /// than as a model, level or mode of its own.
    static func saysDefault(_ text: String) -> Bool {
        text.localizedCaseInsensitiveContains("default")
    }

    /// Aliases, keyed by alias id, to the option each one stands for: an option
    /// whose name says "default" and whose description is another option's
    /// name. Claude advertises "Default (recommended)", described as
    /// "Opus 5.5", beside the "Opus 5.5" option itself.
    static func aliases(_ options: [Option]) -> [String: String] {
        var result: [String: String] = [:]
        for option in options where saysDefault(option.label) {
            guard let description = option.description,
                  let target = options.first(where: { $0.id != option.id && $0.label == description })
            else { continue }
            result[option.id] = target.id
        }
        return result
    }

    /// A page for `options` with aliases hidden, a value naming an alias read
    /// as the option it stands for. `defaultID` is what the agent runs without
    /// a pick, `selectedID` the pick. A pick the list lacks checks nothing: it
    /// is still what gets sent, so checking the default would misstate it.
    static func page(options: [Option], defaultID: String?, selectedID: String?) -> Page {
        let aliases = aliases(options)
        let visible = options.filter { aliases[$0.id] == nil }
        let shown = { (id: String?) -> String? in
            guard let id else { return nil }
            let resolved = aliases[id] ?? id
            return visible.contains { $0.id == resolved } ? resolved : nil
        }
        let defaultOption = shown(defaultID)
        let checkedID = selectedID == nil ? defaultOption : shown(selectedID)
        return Page(options: visible, checkedID: checkedID, defaultID: defaultOption)
    }

    /// Whether the default option's row carries the "Default" caption: not when
    /// its own name already says so, as an agent's mode named "Default" does.
    static func badges(label: String) -> Bool {
        !saysDefault(label)
    }

    /// The effort a model runs without a pick, and whether the agent decides
    /// it or Ottam has to send it.
    struct Effort: Equatable {
        /// The levels to offer: the agent's own "default" level is hidden.
        var levels: [Option]
        /// The level checked while nothing is picked.
        var unpickedID: String?
        /// Whether the agent runs `unpickedID` on its own; it is then captioned
        /// "Default" and nothing is sent. Otherwise Ottam sends it, so the
        /// checked level is the one that runs.
        var isAgentDefault: Bool

        /// The level a message with no pick sends.
        var sentWithoutPick: String? { isAgentDefault ? nil : unpickedID }
    }

    /// Resolves a model's effort, in order: (1) a concrete level the agent
    /// reported for the model; (2) for the agent's own "default" level, the
    /// level it recommends for the model; (3) for a model not yet observed,
    /// its recommended level, sent; (4) else Medium, else the agent's
    /// engine-wide default level, else the middle of the list, sent.
    static func effort(
        levels: [Option], reported: String?, recommended: String?, engineDefault: String?
    ) -> Effort {
        let agentDefaults = Set(levels.filter { isAgentDefaultLevel($0) }.map(\.id))
        let visible = levels.filter { !agentDefaults.contains($0.id) }
        let offered = { (id: String?) -> String? in
            guard let id, visible.contains(where: { $0.id == id }) else { return nil }
            return id
        }
        guard !visible.isEmpty else { return Effort(levels: [], unpickedID: nil, isAgentDefault: false) }
        if let level = offered(reported) {
            return Effort(levels: visible, unpickedID: level, isAgentDefault: true)
        }
        if let reported, agentDefaults.contains(reported), let level = offered(recommended) {
            return Effort(levels: visible, unpickedID: level, isAgentDefault: true)
        }
        if let level = offered(recommended) {
            return Effort(levels: visible, unpickedID: level, isAgentDefault: false)
        }
        let fallback = offered("medium") ?? offered(engineDefault) ?? visible[(visible.count - 1) / 2].id
        return Effort(levels: visible, unpickedID: fallback, isAgentDefault: false)
    }

    /// An agent's own level that names no level: Claude's `default`.
    static func isAgentDefaultLevel(_ level: Option) -> Bool {
        saysDefault(level.id) || saysDefault(level.label)
    }
}
