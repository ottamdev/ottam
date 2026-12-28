import OttamBackendClient

/// What a deletion says about the agents' own copies of its sessions.
public enum HarnessCleanupText {
    /// One sentence per agent whose copies could not be deleted. Nil when
    /// none failed: an agent that cannot delete sessions is no failure, and
    /// the alert already said "where supported".
    ///
    /// - Parameter displayName: the engine's display name; nil once its agent
    ///   was removed.
    public static func failureNotice(
        _ cleanup: [HarnessSessionCleanup],
        displayName: (EngineID) -> String?
    ) -> String? {
        let owners = cleanup.filter { $0.status == .failed }.map { item in
            displayName(item.engineID).map { "\(productName($0))’s" } ?? "a removed agent’s"
        }
        let counts = Dictionary(owners.map { ($0, 1) }, uniquingKeysWith: +)
        guard !counts.isEmpty else { return nil }
        return counts.sorted { $0.key < $1.key }
            .map { owner, count in
                "Couldn’t delete \(owner) copy of \(count == 1 ? "1 session" : "\(count) sessions")."
            }
            .joined(separator: " ")
    }

    /// "Codex" for "Codex — Your setup": Core's `engine_display_name` puts
    /// the profile's label after the product, which reads badly in a sentence.
    private static func productName(_ displayName: String) -> String {
        displayName.components(separatedBy: " — ")[0]
    }
}
