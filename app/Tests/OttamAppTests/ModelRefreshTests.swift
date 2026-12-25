import Foundation
import OttamBackendClient
import Testing
@testable import OttamApp

/// The Model page's refresh: its running and failed states, which outlive
/// the popover and belong to the engine they were asked for.
@MainActor
@Suite("Model refresh")
struct ModelRefreshTests {
    private struct ProbeFailed: LocalizedError {
        var errorDescription: String? { "network unreachable" }
    }

    /// Holds a refresh's request open until the test lets it answer.
    private final class Gate {
        private var continuation: CheckedContinuation<Void, Error>?
        private(set) var sent: [EngineID] = []

        func send(_ engineID: EngineID) async throws {
            sent.append(engineID)
            try await withCheckedThrowingContinuation { continuation = $0 }
        }

        func answer(_ result: Result<Void, Error>) {
            continuation?.resume(with: result)
            continuation = nil
        }

        var isWaiting: Bool { continuation != nil }
    }

    private func engine(_ id: String) -> EngineSummary {
        EngineSummary(
            engineID: EngineID(id), displayName: id,
            authState: .ready, installState: .ready,
            capabilities: [], models: [], modes: [], thoughtLevels: [],
            steeringCapability: .interruptThenPrompt, authMethods: [], runtime: nil
        )
    }

    private func makeModel() -> ChatWorkspaceModel {
        let model = ChatWorkspaceModel(defaults: UserDefaults(suiteName: "model-refresh-\(UUID())")!)
        model.applyListedEngines([engine("claude"), engine("codex")], onLoad: true) { _ in }
        return model
    }

    private func waitUntil(_ condition: () -> Bool) async {
        for _ in 0..<1000 where !condition() {
            await Task.yield()
        }
    }

    @Test("idle, then refreshing, then idle and re-listed on success")
    func refreshSucceeds() async {
        let model = makeModel()
        let gate = Gate()
        var relisted = 0
        #expect(!model.isRefreshingModels)

        let refresh = Task {
            await model.refreshModels(send: gate.send) { relisted += 1 }
        }
        await waitUntil { gate.isWaiting }
        #expect(model.isRefreshingModels)
        #expect(gate.sent == [EngineID("claude")])

        gate.answer(.success(()))
        await refresh.value
        #expect(!model.isRefreshingModels)
        #expect(model.modelRefreshError == nil)
        #expect(relisted == 1)
    }

    @Test("a failure says why, keeps the list, and lets the next refresh clear it")
    func refreshFails() async {
        let model = makeModel()
        let gate = Gate()
        var relisted = 0

        let failing = Task {
            await model.refreshModels(send: gate.send) { relisted += 1 }
        }
        await waitUntil { gate.isWaiting }
        gate.answer(.failure(ProbeFailed()))
        await failing.value
        #expect(!model.isRefreshingModels)
        #expect(model.modelRefreshError == "network unreachable")
        #expect(relisted == 0)

        let retry = Task {
            await model.refreshModels(send: gate.send) { relisted += 1 }
        }
        await waitUntil { gate.isWaiting }
        #expect(model.modelRefreshError == nil)
        gate.answer(.success(()))
        await retry.value
        #expect(relisted == 1)
    }

    /// Closing the popover leaves the request running on the model; the
    /// reopened page's click joins nothing new and the spinner ends with it.
    @Test("a reopened page shows the running refresh and never sends a second")
    func reopenWhileRefreshing() async {
        let model = makeModel()
        let gate = Gate()

        let first = Task {
            await model.refreshModels(send: gate.send) {}
        }
        await waitUntil { gate.isWaiting }
        // The reopened popover reads the same state and its click is a no-op.
        #expect(model.isRefreshingModels)
        await model.refreshModels(send: gate.send) {}
        #expect(gate.sent.count == 1)

        gate.answer(.success(()))
        await first.value
        #expect(!model.isRefreshingModels)
    }

    @Test("a cancelled refresh stops spinning and shows no error")
    func cancelledRefresh() async {
        let model = makeModel()
        let gate = Gate()

        let refresh = Task {
            await model.refreshModels(send: gate.send) {}
        }
        await waitUntil { gate.isWaiting }
        refresh.cancel()
        gate.answer(.failure(CancellationError()))
        await refresh.value
        #expect(!model.isRefreshingModels)
        #expect(model.modelRefreshError == nil)
    }

    /// The answer belongs to the engine it was asked for, not to whichever
    /// engine is on screen when it lands.
    @Test("switching engines mid-refresh leaves the other engine's page idle")
    func switchingEnginesMidRefresh() async {
        let model = makeModel()
        let gate = Gate()

        let refresh = Task {
            await model.refreshModels(send: gate.send) {}
        }
        await waitUntil { gate.isWaiting }
        model.selectedEngineID = EngineID("codex")
        #expect(!model.isRefreshingModels)

        gate.answer(.failure(ProbeFailed()))
        await refresh.value
        #expect(model.modelRefreshError == nil)

        model.selectedEngineID = EngineID("claude")
        #expect(model.modelRefreshError == "network unreachable")
    }
}
