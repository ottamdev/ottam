import OttamBackendClient

extension EngineSummary {
    /// The effort levels, and the level the agent runs without a pick, for a
    /// model choice (`nil` means the engine's default model).
    ///
    /// Agents tie both to the model: omp applies each model's own default
    /// level, and Claude and OpenCode re-list (or drop) levels per model. A
    /// model a session has run on carries what the agent reported for it.
    /// Otherwise the engine-wide select, observed on the default model, holds
    /// for that model only; for any other model its levels are a best guess
    /// and the default is unknown.
    func thoughtLevelSelect(forModel modelID: String?) -> (levels: [EngineSelectOption], defaultID: String?) {
        let effectiveID = modelID ?? defaultModelID
        if let model = models.first(where: { $0.modelID == effectiveID }),
           let levels = model.thoughtLevels {
            return (levels, model.defaultThoughtLevelID)
        }
        let isDefaultModel = modelID == nil || modelID == defaultModelID
        return (thoughtLevels, isDefaultModel ? defaultThoughtLevelID : nil)
    }

    /// The effort a model choice runs at without a pick, and whether the agent
    /// picks it or Ottam must send it (`ChatSelectorDefaultRow.effort`).
    func effort(forModel modelID: String?) -> ChatSelectorDefaultRow.Effort {
        let select = thoughtLevelSelect(forModel: modelID)
        let effectiveID = modelID ?? defaultModelID
        return ChatSelectorDefaultRow.effort(
            levels: select.levels.map { .init(id: $0.id, label: $0.displayName) },
            reported: select.defaultID,
            recommended: models.first { $0.modelID == effectiveID }?.recommendedThoughtLevelID,
            engineDefault: defaultThoughtLevelID
        )
    }

    /// The Model page: aliases hidden, the agent's default model captioned.
    func modelPage(selectedID: String?) -> ChatSelectorDefaultRow.Page {
        ChatSelectorDefaultRow.page(
            options: models.map { .init(id: $0.modelID, label: $0.displayName, description: $0.description) },
            defaultID: defaultModelID,
            selectedID: selectedID
        )
    }
}
