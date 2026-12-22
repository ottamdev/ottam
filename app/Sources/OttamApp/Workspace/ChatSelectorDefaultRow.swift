import Foundation

/// How a Model/Effort/Mode page in the composer's session selector offers
/// "run whatever this agent defaults to".
///
/// The advertised option the agent runs by default stands for it, marked with
/// a badge: it reads as selected while nothing is pinned, and choosing it
/// clears the pin rather than freezing today's default id. Pinning today's
/// default ahead of a change is therefore not offered; once the agent's
/// default moves, the old option is an ordinary row and pins like one.
/// Only a default the page cannot point at keeps a row of its own.
///
/// Split out of the view because the view has no seam: deciding it here lets
/// the rule be tested without a rendered popover.
enum ChatSelectorDefaultRow {
    /// The label of the page's own default row, shown only when no advertised
    /// option stands for the default: resolved to the value the engine runs
    /// when known. A name that already says "default" is used as-is.
    static func label(_ name: String?) -> String {
        guard let name else { return "Default" }
        return name.localizedCaseInsensitiveContains("default") ? name : "Default — \(name)"
    }

    /// The id of the advertised option that stands for the agent's default, or
    /// `nil` when the default is unknown or not advertised and the page shows
    /// its own row instead.
    static func defaultOption(
        defaultID: String?,
        options: [(id: String, label: String)]
    ) -> String? {
        guard let defaultID, options.contains(where: { $0.id == defaultID }) else { return nil }
        return defaultID
    }

    /// Whether the default option's row carries a "Default" badge. Not when its
    /// own name already says so: Claude advertises a model literally named
    /// "Default (recommended)".
    static func badges(label: String) -> Bool {
        !label.localizedCaseInsensitiveContains("default")
    }
}
