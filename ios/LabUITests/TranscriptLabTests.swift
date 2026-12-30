import XCTest

/// Drives the transcript lab with real touches. A programmatic scroll cannot
/// stand in for them: SwiftUI treats a scroll view nobody touched as still at
/// its opening position, and only a finger selects text.
///
/// The app reads where the row really is after each commit; these tests swipe,
/// wait, and record what it says as `LAB_PLACE` lines and screenshots.
class TranscriptLabCase: XCTestCase {
    @MainActor private lazy var app = XCUIApplication()
    private var variant = ""
    @MainActor private var place: XCUIElement { app.staticTexts["lab.place"] }
    /// The number of the row the app is watching.
    @MainActor private var row: Int? { (place.value as? String).flatMap(Int.init) }

    @MainActor
    func read(_ container: String, text: String) {
        open(container, text)
        record("1 following")

        drag(down: 0.35)
        sleep(3)
        record("2 inside the streaming reply")

        // Pressed while the reply streams, so what is selected must survive it.
        paragraph(in: app).coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.5)).press(forDuration: 1)
        sleep(1)
        record("3 long press")
        sleep(2)
        record("4 long press, after more text")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.2)).tap()

        for _ in 0..<3 { app.swipeDown(velocity: .fast) }
        sleep(2)
        record("5 reply streams below")
        growRowsAbove(from: 6)
        app.buttons["Largest"].tap()
        sleep(2)
        record("10 changed to the largest text")
    }

    /// Older pages arrive four times, then the reader goes back to the end.
    @MainActor
    func readOlder(_ container: String, text: String, whileStreaming: Bool) {
        open(container, text, whileStreaming ? [] : ["-lab-seconds", "1"])
        drag(down: 0.35)
        sleep(1)
        let start = row
        for _ in 0..<3 {
            app.swipeDown(velocity: .fast)
            sleep(2)
        }
        if let start, let row { print("LAB_PLACE \(variant) | three flings, \(whileStreaming ? "streaming" : "idle") | \(start - row) rows") }
        for page in 1...4 {
            app.buttons["Older"].tap()
            sleep(1)
            record("older \(page), \(whileStreaming ? "streaming" : "idle")")
            // The other containers are known to lose it.
            if container == "collection" { XCTAssertEqual(place.label, "Held within 0.0 pt", "older page \(page)") }
            drag(down: 0.25)
            sleep(1)
        }
    }

    @MainActor
    func readAtLargestText(_ container: String, text: String) {
        open(container, text, [
            "-lab-seconds", "4", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL",
        ])
        record("1 following")
        for _ in 0..<2 { app.swipeDown(velocity: .fast) }
        sleep(1)
        record("2 reply streams below")
        growRowsAbove(from: 3)
        for _ in 0..<40 where !place.label.hasPrefix("Following") { app.swipeUp(velocity: .fast) }
        sleep(1)
        record("7 back at the end")
        for _ in 0..<2 { app.swipeDown(velocity: .fast) }
        sleep(1)
        app.buttons["Older"].tap()
        sleep(1)
        record("8 older page loads above")
    }

    @MainActor
    private func growRowsAbove(from step: Int) {
        for turn in 0..<4 {
            app.buttons["Grow"].tap()
            sleep(1)
            record("\(step + turn) row above grows, place \(turn + 1)")
            drag(down: 0.25)
            sleep(1)
        }
    }

    @MainActor
    private func open(_ container: String, _ text: String, _ arguments: [String] = []) {
        continueAfterFailure = false
        variant = "\(container)-\(text)\(arguments.count > 2 ? "-largest" : "")"
        app.launchArguments = ["-lab-container", container, "-lab-text", text] + arguments
        app.launch()
        XCTAssertTrue(place.waitForExistence(timeout: 15))
        sleep(1)
    }

    @MainActor
    private func record(_ step: String) {
        print("LAB_PLACE \(variant) | \(step) | \(place.exists ? place.label : "no readout")")
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = "\(variant) \(step)"
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    /// A paragraph whose middle is clear of the bars.
    @MainActor
    private func paragraph(in app: XCUIApplication) -> XCUIElement {
        let prose = NSPredicate(format: "label CONTAINS 'meets the' OR value CONTAINS 'meets the'")
        for query in [app.textViews, app.staticTexts] {
            let match = query.matching(prose).allElementsBoundByIndex.first {
                $0.frame.midY > 200 && $0.frame.midY < 600
            }
            if let match { return match }
        }
        return app.staticTexts.firstMatch
    }

    @MainActor
    private func drag(down share: Double) {
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35))
        let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35 + share))
        from.press(forDuration: 0.05, thenDragTo: to)
    }
}

/// Selecting across a reply, in native rows. The app says where the handles are
/// and what is selected.
class SelectionCase: XCTestCase {
    @MainActor lazy var app = XCUIApplication()
    @MainActor private var view: XCUIElement { app.collectionViews["lab.list"] }

    private struct Selection {
        var from, to: CGPoint
        var text: String
    }

    @MainActor private var selection: Selection? {
        guard view.exists, let value = view.value as? String, let split = value.firstIndex(of: "\n") else { return nil }
        let ends = value[..<split].split(separator: " ").compactMap { Double($0) }
        guard ends.count == 4 else { return nil }
        return Selection(
            from: CGPoint(x: ends[0], y: ends[1]), to: CGPoint(x: ends[2], y: ends[3]),
            text: String(value[value.index(after: split)...])
        )
    }

    @MainActor
    func open(_ arguments: [String], text: String = "native") {
        continueAfterFailure = false
        app.launchArguments = ["-lab-container", "collection", "-lab-text", text] + arguments
        app.launch()
        XCTAssertTrue(app.staticTexts["lab.place"].waitForExistence(timeout: 15))
    }

    @MainActor
    func point(_ x: Double, _ y: Double) -> XCUICoordinate {
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: x, dy: y))
    }

    @MainActor
    func scroll(_ distance: Double) {
        point(200, 300).press(forDuration: 0.05, thenDragTo: point(200, 300 + distance))
        sleep(1)
    }

    @MainActor
    func hold(_ y: Double) -> String {
        point(120, y).press(forDuration: 0.8)
        XCTAssertNotNil(selection, "holding selected nothing")
        XCTAssertFalse(selected.trimmingCharacters(in: .whitespaces).isEmpty, "holding selected a space")
        return selected
    }

    /// Drags the end handle and says what is selected then.
    @MainActor
    func dragEnd(to y: Double, holding seconds: Double = 0) -> String {
        guard let to = selection?.to else { return "" }
        point(to.x, to.y + 8).press(
            forDuration: 0.1, thenDragTo: point(330, y), withVelocity: .default, thenHoldForDuration: seconds
        )
        return selection?.text ?? ""
    }

    @MainActor var selected: String { selection?.text ?? "" }

    @MainActor
    func press(_ button: String) { app.buttons[button].tap() }

    /// What the menu's Copy put on the pasteboard.
    @MainActor
    func copyFromMenu() -> String {
        let copy = app.menuItems["Copy"].exists ? app.menuItems["Copy"] : app.buttons["Copy"]
        XCTAssertTrue(copy.waitForExistence(timeout: 3), "no Copy in the menu")
        copy.tap()
        return view.label
    }

    @MainActor
    func shoot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        print("LAB_SELECTED \(name) | \(selected.debugDescription.prefix(600))")
    }

    /// The text is there word for word and in reading order.
    func assertOrdered(_ text: String, file: StaticString = #filePath, line: UInt = #line) {
        let numbers = text.matches(of: /item (\d+) holds|Section (\d+):/).compactMap { $0.output.2.flatMap { Int($0) } }
        XCTAssertEqual(numbers, numbers.sorted(), "sections out of order", file: file, line: line)
    }
}

final class SelectionAcrossBlocksTests: SelectionCase {
    @MainActor func testAcrossBlocks() {
        open(["-lab-seconds", "2"])
        sleep(3)
        scroll(150)
        let word = hold(260)
        shoot("1 word")
        XCTAssertFalse(word.contains(" "), "a hold selects one word, not \(word)")
        let text = dragEnd(to: 640)
        shoot("2 across blocks")
        XCTAssertTrue(text.hasPrefix(word) || text.contains(word))
        XCTAssertGreaterThanOrEqual(text.components(separatedBy: "\n\n").count, 3, "crossed fewer than 3 blocks")
        assertOrdered(text)
        XCTAssertEqual(copyFromMenu(), text)
    }

    /// A card in the middle of the reply is passed over.
    @MainActor func testPastToolCard() {
        open(["-lab-seconds", "2"])
        sleep(3)
        scroll(150)
        press("Grow")
        sleep(1)
        scroll(330)
        shoot("1 card on screen")
        _ = hold(170)
        let text = dragEnd(to: 660)
        shoot("2 past the card")
        XCTAssertFalse(text.contains("of the finished command"), "copied the card")
        XCTAssertGreaterThanOrEqual(text.components(separatedBy: "\n\n").count, 2)
        XCTAssertEqual(copyFromMenu(), text)
    }
}

final class SelectionWhileStreamingTests: SelectionCase {
    /// The words stay selected while text arrives, and out of sight.
    @MainActor func testSurvives() {
        open([])
        sleep(2)
        scroll(250)
        _ = hold(300)
        let text = dragEnd(to: 600)
        shoot("1 while streaming")
        sleep(3)
        XCTAssertEqual(selected, text, "changed while text arrived")
        shoot("2 after more text")
        for _ in 0..<2 { app.swipeDown(velocity: .fast) }
        sleep(1)
        shoot("3 scrolled away")
        XCTAssertEqual(selected, text, "changed out of sight")
        app.buttons["Older"].tap()
        sleep(1)
        XCTAssertEqual(selected, text, "changed when an older page loaded")
        for _ in 0..<2 { app.swipeUp(velocity: .fast) }
        sleep(1)
        shoot("4 back again")
        XCTAssertEqual(selected, text)
    }

    /// Holding a handle at the bottom edge scrolls and keeps selecting.
    @MainActor func testScrollsAtEdge() {
        open(["-lab-seconds", "4"])
        sleep(5)
        for _ in 0..<2 { app.swipeDown(velocity: .fast) }
        sleep(1)
        let word = hold(300)
        let text = dragEnd(to: 770, holding: 2)
        shoot("1 after two seconds at the edge")
        XCTAssertGreaterThan(text.count, 1_500, "did not scroll far, from \(word)")
        assertOrdered(text)
    }
}

final class SelectionLargestTextTests: SelectionCase {
    /// The highlight moves to where the words are in the new size.
    @MainActor func testTextSizeChanges() {
        open(["-lab-seconds", "2"])
        sleep(3)
        _ = hold(180)
        let text = dragEnd(to: 300)
        press("Largest")
        sleep(2)
        shoot("3 changed to the largest text")
        XCTAssertEqual(selected, text)
    }

    @MainActor func testAcrossBlocks() {
        open(["-lab-seconds", "2", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
        sleep(3)
        scroll(300)
        let word = hold(250)
        shoot("1 word, largest text")
        XCTAssertFalse(word.contains("•"), "one word of a list item came with its bullet")
        let text = dragEnd(to: 770, holding: 1.5)
        shoot("2 across blocks, largest text")
        XCTAssertGreaterThanOrEqual(text.components(separatedBy: "\n").count, 2)
        assertOrdered(text)
    }
}

/// UIKit's own selection, in one text view per run of text. In the lab a view's
/// label is what is selected in it.
final class RunSelectionTests: SelectionCase {
    @MainActor private var chosen: String {
        app.textViews.allElementsBoundByIndex.map(\.label).first { !$0.isEmpty } ?? ""
    }

    @MainActor
    private func photograph(_ name: String) {
        shoot(name)
        print("LAB_SELECTED \(name) | \(chosen.debugDescription.prefix(600))")
    }

    @MainActor func testAcrossBlocks() {
        open(["-lab-seconds", "2", "-lab-reply", "text"], text: "run")
        sleep(3)
        scroll(150)
        point(120, 260).press(forDuration: 0.8, thenDragTo: point(330, 560), withVelocity: .slow, thenHoldForDuration: 0.3)
        sleep(1)
        photograph("run 1 across blocks")
        XCTAssertGreaterThanOrEqual(chosen.components(separatedBy: "\n").count, 3, "crossed fewer than 3 blocks")
        assertOrdered(chosen)
        XCTAssertTrue(app.menuItems["Copy"].exists || app.buttons["Copy"].exists, "no Copy in the menu")
    }

    @MainActor func testSurvivesStreaming() {
        // Slow enough that the selected run is still the one that grows.
        open(["-lab-reply", "text", "-lab-speed", "25"], text: "run")
        sleep(6)
        scroll(60)
        let reply = app.textViews.matching(NSPredicate(format: "value BEGINSWITH 'Section 0'")).allElementsBoundByIndex.last
        let top = reply?.frame.minY ?? 0
        point(120, top + 60).press(
            forDuration: 0.8, thenDragTo: point(300, top + 110), withVelocity: .slow, thenHoldForDuration: 0.3
        )
        let text = chosen
        let length = chosenRun
        photograph("run 2 while streaming")
        XCTAssertFalse(text.isEmpty)
        sleep(4)
        photograph("run 3 after more text")
        XCTAssertEqual(chosen, text, "changed while text arrived")
        XCTAssertGreaterThan(chosenRun, length, "the selected run did not grow, so this proved nothing")
    }

    /// How long the text is that something is selected in.
    @MainActor private var chosenRun: Int {
        let run = app.textViews.allElementsBoundByIndex.first { !$0.label.isEmpty }
        return (run?.value as? String)?.count ?? 0
    }
}

/// Cells are used again for other cards of their kind.
final class CardReuseTests: SelectionCase {
    @MainActor func testCodeStartsAtItsLeft() {
        open(["-lab-seconds", "7.6", "-lab-speed", "100", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryXXXL"])
        sleep(9)
        let code = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'func run'"))
        let screen = app.frame.insetBy(dx: 0, dy: 100)
        guard let first = code.allElementsBoundByIndex.last(where: { screen.intersects($0.frame) }) else {
            return XCTFail("no code on screen")
        }
        let left = first.frame.minX
        let y = max(first.frame.midY, 130)
        point(330, y).press(forDuration: 0.05, thenDragTo: point(60, y))
        sleep(1)
        XCTAssertLessThan(first.frame.minX, left - 40, "the code did not scroll sideways")
        shoot("1 scrolled sideways")

        let scrolled = first.label
        var passed = 0
        for _ in 0..<16 {
            point(8, 200).press(forDuration: 0.05, thenDragTo: point(8, 720), withVelocity: .fast, thenHoldForDuration: 0)
            for card in code.allElementsBoundByIndex where card.label != scrolled && screen.intersects(card.frame) {
                XCTAssertEqual(card.frame.minX, left, accuracy: 1, "a card began scrolled sideways: \(card.label.prefix(60))")
                passed += 1
            }
        }
        shoot("2 after \(passed) cards")
        XCTAssertGreaterThan(passed, 8, "passed too few cards to tell")
    }
}

final class CollectionRunTests: TranscriptLabCase {
    @MainActor func testReading() { read("collection", text: "run") }
}

final class CollectionLargestRunTests: TranscriptLabCase {
    @MainActor func testReading() { readAtLargestText("collection", text: "run") }
}

final class CollectionOlderPageRunTests: TranscriptLabCase {
    @MainActor func testStreaming() { readOlder("collection", text: "run", whileStreaming: true) }
    @MainActor func testIdle() { readOlder("collection", text: "run", whileStreaming: false) }
}

// One class each, so Xcode runs them side by side on cloned simulators.
final class StackSwiftUITextTests: TranscriptLabCase {
    @MainActor func testReading() { read("stack", text: "swiftui") }
}

final class ListSwiftUITextTests: TranscriptLabCase {
    @MainActor func testReading() { read("list", text: "swiftui") }
}

final class CollectionSwiftUITextTests: TranscriptLabCase {
    @MainActor func testReading() { read("collection", text: "swiftui") }
}

final class StackTextViewTests: TranscriptLabCase {
    @MainActor func testReading() { read("stack", text: "uikit") }
}

final class CollectionTextViewTests: TranscriptLabCase {
    @MainActor func testReading() { read("collection", text: "uikit") }
}

final class CollectionNativeTests: TranscriptLabCase {
    @MainActor func testReading() { read("collection", text: "native") }
}

final class CollectionLargestNativeTests: TranscriptLabCase {
    @MainActor func testReading() { readAtLargestText("collection", text: "native") }
}

final class CollectionOlderPageNativeTests: TranscriptLabCase {
    @MainActor func testStreaming() { readOlder("collection", text: "native", whileStreaming: true) }
    @MainActor func testIdle() { readOlder("collection", text: "native", whileStreaming: false) }
}

final class CollectionDrawnTests: TranscriptLabCase {
    @MainActor func testReading() { read("collection", text: "drawn") }
}

final class CollectionLargestDrawnTests: TranscriptLabCase {
    @MainActor func testReading() { readAtLargestText("collection", text: "drawn") }
}

final class CollectionOlderPageDrawnTests: TranscriptLabCase {
    @MainActor func testStreaming() { readOlder("collection", text: "drawn", whileStreaming: true) }
    @MainActor func testIdle() { readOlder("collection", text: "drawn", whileStreaming: false) }
}

final class StackLargestTextTests: TranscriptLabCase {
    @MainActor func testReading() { readAtLargestText("stack", text: "swiftui") }
}

final class ListLargestTextTests: TranscriptLabCase {
    @MainActor func testReading() { readAtLargestText("list", text: "swiftui") }
}

final class CollectionLargestTextTests: TranscriptLabCase {
    @MainActor func testReading() { readAtLargestText("collection", text: "swiftui") }
}

final class CollectionLargestTextViewTests: TranscriptLabCase {
    @MainActor func testReading() { readAtLargestText("collection", text: "uikit") }
}

final class StackOlderPageTests: TranscriptLabCase {
    @MainActor func testStreaming() { readOlder("stack", text: "swiftui", whileStreaming: true) }
    @MainActor func testIdle() { readOlder("stack", text: "swiftui", whileStreaming: false) }
}

final class ListOlderPageTests: TranscriptLabCase {
    @MainActor func testStreaming() { readOlder("list", text: "swiftui", whileStreaming: true) }
    @MainActor func testIdle() { readOlder("list", text: "swiftui", whileStreaming: false) }
}

final class CollectionOlderPageTests: TranscriptLabCase {
    @MainActor func testStreaming() { readOlder("collection", text: "swiftui", whileStreaming: true) }
    @MainActor func testIdle() { readOlder("collection", text: "swiftui", whileStreaming: false) }
}
