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
