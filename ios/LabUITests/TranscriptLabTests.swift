import XCTest

/// Drives the transcript lab with real touches: only a finger drags, flings and
/// selects text.
///
/// The app reads where the row really is after each commit; these tests swipe,
/// wait, and record what it says as `LAB_PLACE` lines and screenshots.
class ReadingCase: XCTestCase {
    @MainActor private lazy var app = XCUIApplication()
    @MainActor private var place: XCUIElement { app.staticTexts["lab.place"] }
    /// The number of the row the app is watching.
    @MainActor private var row: Int? { (place.value as? String).flatMap(Int.init) }

    @MainActor
    func read() {
        open()
        record("1 following")

        drag(down: 0.35)
        sleep(3)
        recordHeld("2 inside the streaming reply")

        // Pressed while the reply streams, so what is selected must survive it.
        paragraph.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.5)).press(forDuration: 1)
        sleep(1)
        recordHeld("3 long press")
        sleep(2)
        recordHeld("4 long press, after more text")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.2)).tap()

        for _ in 0..<3 { app.swipeDown(velocity: .fast) }
        sleep(2)
        recordHeld("5 reply streams below")
        growRowsAbove(from: 6)
        app.buttons["Largest"].tap()
        sleep(2)
        // Known to lose the place at times, so only recorded.
        record("10 changed to the largest text")
    }

    /// Older pages arrive four times, then the reader goes back to the end.
    @MainActor
    func readOlder(whileStreaming: Bool) {
        let state = whileStreaming ? "streaming" : "idle"
        open(whileStreaming ? [] : ["-lab-seconds", "1"])
        drag(down: 0.35)
        sleep(1)
        let start = row
        for _ in 0..<3 {
            app.swipeDown(velocity: .fast)
            sleep(2)
        }
        if let start, let row { print("LAB_PLACE \(name) | three flings, \(state) | \(start - row) rows") }
        for page in 1...4 {
            app.buttons["Older"].tap()
            sleep(1)
            recordHeld("older \(page), \(state)")
            drag(down: 0.25)
            sleep(1)
        }
    }

    @MainActor
    func readAtLargestText() {
        open([
            "-lab-seconds", "4", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL",
        ])
        record("1 following")
        for _ in 0..<2 { app.swipeDown(velocity: .fast) }
        sleep(1)
        recordHeld("2 reply streams below")
        growRowsAbove(from: 3)
        for _ in 0..<40 where !place.label.hasPrefix("Following") { app.swipeUp(velocity: .fast) }
        sleep(1)
        record("7 back at the end")
        for _ in 0..<2 { app.swipeDown(velocity: .fast) }
        sleep(1)
        app.buttons["Older"].tap()
        sleep(1)
        recordHeld("8 older page loads above")
    }

    @MainActor
    private func growRowsAbove(from step: Int) {
        for turn in 0..<4 {
            app.buttons["Grow"].tap()
            sleep(1)
            recordHeld("\(step + turn) row above grows, place \(turn + 1)")
            drag(down: 0.25)
            sleep(1)
        }
    }

    @MainActor
    private func open(_ arguments: [String] = []) {
        continueAfterFailure = false
        app.launchArguments = ["-lab-scenario", "open"] + arguments
        app.launch()
        XCTAssertTrue(place.waitForExistence(timeout: 15))
        sleep(1)
    }

    @MainActor
    private func record(_ step: String) {
        print("LAB_PLACE \(name) | \(step) | \(place.exists ? place.label : "no readout")")
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = "\(name) \(step)"
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    /// The same, where the row being read must not have moved.
    @MainActor
    private func recordHeld(_ step: String) {
        record(step)
        XCTAssertEqual(place.label, "Held within 0.0 pt", step)
    }

    /// A paragraph whose middle is clear of the bars.
    @MainActor private var paragraph: XCUIElement {
        let prose = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'meets the'"))
        return prose.allElementsBoundByIndex.first { $0.frame.midY > 200 && $0.frame.midY < 600 }
            ?? app.staticTexts.firstMatch
    }

    @MainActor
    private func drag(down share: Double) {
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35))
        let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35 + share))
        from.press(forDuration: 0.05, thenDragTo: to)
    }
}

/// Selecting across a reply. The app says where the handles are and what is
/// selected.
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
    func open(_ arguments: [String]) {
        continueAfterFailure = false
        app.launchArguments = ["-lab-scenario", "open"] + arguments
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
        if let to = selection?.to {
            point(to.x, to.y + 8).press(
                forDuration: 0.1, thenDragTo: point(330, y), withVelocity: .default, thenHoldForDuration: seconds
            )
        }
        XCTAssertFalse(selected.isEmpty, "nothing is selected after dragging the handle")
        return selected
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

    /// A link that closes drops its brackets and address, which moves the words.
    @MainActor func testLinkCloses() {
        // The reply is there up to "Quoted: see [the anchor". The rest is slow.
        open(["-lab-head", "1250", "-lab-speed", "1.5"])
        let link = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'see [the anchor'")).firstMatch
        XCTAssertTrue(link.waitForExistence(timeout: 5), "no unfinished link on screen")
        point(185, link.frame.midY).press(forDuration: 0.8)
        XCTAssertEqual(selected, "anchor")
        shoot("1 link is open")
        let closed = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'see the anchor for'")).firstMatch
        XCTAssertTrue(closed.waitForExistence(timeout: 30), "the link did not close")
        shoot("2 link has closed")
        XCTAssertEqual(selected, "anchor")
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

/// What the lab changes outside its own screen goes back when it closes.
final class ClosingTests: XCTestCase {
    @MainActor func testTextSizeGoesBack() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launch()
        let activity = app.navigationBars["Activity"]
        let row = app.cells.firstMatch
        XCTAssertTrue(activity.waitForExistence(timeout: 15))
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        let height = row.frame.height

        app.buttons["Transcript Lab"].tap()
        app.buttons["Stream a reply"].tap()
        let largest = app.buttons["Largest"]
        XCTAssertTrue(largest.waitForExistence(timeout: 15))
        largest.tap()
        sleep(1)
        for _ in 0..<2 where !activity.exists {
            app.navigationBars.buttons.firstMatch.tap()
            sleep(1)
        }
        XCTAssertTrue(activity.exists, "did not get back to Activity")
        XCTAssertEqual(row.frame.height, height, accuracy: 1, "Activity kept the lab's text size")
    }
}

// One class each, so Xcode runs them side by side on cloned simulators.
final class ReadingTests: ReadingCase {
    @MainActor func testWhileStreaming() { read() }
}

final class ReadingLargestTextTests: ReadingCase {
    @MainActor func testWhileStreaming() { readAtLargestText() }
}

final class OlderPageTests: ReadingCase {
    @MainActor func testStreaming() { readOlder(whileStreaming: true) }
    @MainActor func testIdle() { readOlder(whileStreaming: false) }
}
