import Testing

@testable import OttamWorkspaceLogic

@Suite("NavigationHistory")
struct NavigationHistoryTests {
    private let always: (String) -> Bool = { _ in true }

    @Test("back and forward retrace visits in order")
    func backAndForward() {
        var history = NavigationHistory<String>()
        history.visit(from: "new", to: "a")
        history.visit(from: "a", to: "b")
        #expect(history.canGoBack(from: "b", isValid: always))
        #expect(!history.canGoForward(from: "b", isValid: always))

        #expect(history.back(from: "b", isValid: always) == "a")
        #expect(history.back(from: "a", isValid: always) == "new")
        #expect(!history.canGoBack(from: "new", isValid: always))
        #expect(history.forward(from: "new", isValid: always) == "a")
        #expect(history.forward(from: "a", isValid: always) == "b")
        #expect(!history.canGoForward(from: "b", isValid: always))
    }

    @Test("a new visit clears forward; re-visiting the current place does not")
    func visitClearsForward() {
        var history = NavigationHistory<String>()
        history.visit(from: "a", to: "b")
        _ = history.back(from: "b", isValid: always)
        history.visit(from: "a", to: "a")
        #expect(history.forwardStack == ["b"])
        history.visit(from: "a", to: "c")
        #expect(history.forwardStack.isEmpty)
        #expect(history.backStack == ["a"])
    }

    @Test("invalid places are skipped, and reachable again once valid")
    func skipsInvalid() {
        var history = NavigationHistory<String>()
        history.visit(from: "a", to: "b")
        history.visit(from: "b", to: "c")
        let withoutB: (String) -> Bool = { $0 != "b" }
        #expect(history.canGoBack(from: "c", isValid: withoutB))
        #expect(history.back(from: "c", isValid: withoutB) == "a")
        #expect(history.backStack.isEmpty)
        #expect(history.forwardStack == ["c", "b"])

        // "b" is listed again: Forward passes through it on the way to "c".
        #expect(history.forward(from: "a", isValid: always) == "b")
        #expect(history.forward(from: "b", isValid: always) == "c")
        #expect(history.backStack == ["a", "b"])
    }

    @Test("with no valid place behind, back changes nothing")
    func noValidBack() {
        var history = NavigationHistory<String>()
        history.visit(from: "a", to: "b")
        let none: (String) -> Bool = { _ in false }
        #expect(!history.canGoBack(from: "b", isValid: none))
        #expect(history.back(from: "b", isValid: none) == nil)
        #expect(history.backStack == ["a"])
        #expect(history.forwardStack.isEmpty)
    }

    @Test("prune removes a place and collapses the neighbors it separated")
    func pruneCollapses() {
        var history = NavigationHistory<String>()
        history.visit(from: "a", to: "b")
        history.visit(from: "b", to: "a")
        history.visit(from: "a", to: "c")
        #expect(history.backStack == ["a", "b", "a"])
        history.prune { $0 == "b" }
        #expect(history.backStack == ["a"])
    }

    @Test("the stacks keep only the most recent places")
    func limit() {
        var history = NavigationHistory<Int>(limit: 3)
        for place in 0..<10 { history.visit(from: place, to: place + 1) }
        #expect(history.backStack == [7, 8, 9])
    }
}
