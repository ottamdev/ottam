import AppKit
import Foundation
import OttamBackendClient
import OttamCore
import OttamPresentationLogic
import SwiftUI
import Testing
@testable import OttamApp

@MainActor
@Suite("Review file text")
struct DiffFileTextTests {
    /// Two hunks with unchanged lines before and between them.
    private func file() throws -> CoreDiffFile {
        let json = """
        {
          "path": "Sources/App.swift", "status": "modified", "additions": 2, "deletions": 1,
          "hunks": [
            {"kind": "diff", "header": "@@ -3,2 +3,3 @@", "oldStart": 3, "oldLines": 2, "newStart": 3, "newLines": 3,
             "lines": [
               {"kind": "context", "oldLine": 3, "newLine": 3, "content": "let a = 1"},
               {"kind": "deletion", "oldLine": 4, "content": "let b = 2\\r"},
               {"kind": "addition", "newLine": 4, "content": "let b = 3"},
               {"kind": "addition", "newLine": 5, "content": "let c\\u2028= 4"}
             ]},
            {"kind": "diff", "header": "@@ -10,1 +11,1 @@", "oldStart": 10, "oldLines": 1, "newStart": 11, "newLines": 1,
             "lines": [
               {"kind": "context", "oldLine": 10, "newLine": 11, "content": "\\treturn a"}
             ]}
          ]
        }
        """
        return try JSONDecoder().decode(CoreDiffFile.self, from: Data(json.utf8))
    }

    @Test("each diff row is one text line, mapped back to its old and new numbers")
    func lineMap() throws {
        let text = DiffFileText(file: try file(), typography: .builtIn)
        let string = text.string.string
        #expect(string.components(separatedBy: "\n") == [
            "2 unmodified lines",
            "let a = 1",
            "let b = 2",
            "let b = 3",
            "let c = 4",
            "5 unmodified lines",
            "\treturn a",
        ])
        #expect(text.lines.map(\.kind) == [
            .separator(count: 2),
            .diff(.context), .diff(.deletion), .diff(.addition), .diff(.addition),
            .separator(count: 5),
            .diff(.context),
        ])
        #expect(text.lines.map(\.displayNumber) == [nil, 3, 4, 4, 5, nil, 11])
        #expect(text.lines[2].oldLine == 4 && text.lines[2].newLine == nil)
        #expect(text.lines[6].oldLine == 10 && text.lines[6].newLine == 11)
        for (index, line) in text.lines.enumerated() {
            #expect(text.lineIndex(containing: line.range.location) == index)
        }
        #expect(text.height == 7 * text.metrics.lineHeight)
        #expect(text.lineIndices(in: 0...(text.metrics.lineHeight * 1.5)) == 0...2)
    }

    @Test("Copy takes the selected code, without numbers or separator labels")
    func copiedText() throws {
        let text = DiffFileText(file: try file(), typography: .builtIn)
        let lines = text.lines
        // From the middle of line 3 to the end of the file, across a separator.
        let start = lines[3].range.location + 4
        let range = NSRange(location: start, length: NSMaxRange(lines[6].range) - start)
        #expect(text.copiedText(in: [range]) == "b = 3\nlet c = 4\n\treturn a")
        // A whole line with its newline keeps the newline.
        let whole = NSRange(location: lines[1].range.location, length: lines[1].range.length + 1)
        #expect(text.copiedText(in: [whole]) == "let a = 1\n")
        // A selection inside a separator copies nothing.
        #expect(text.copiedText(in: [NSRange(location: 2, length: 4)]) == "")
    }

    @Test("the text view puts only code on the pasteboard")
    func textViewCopy() throws {
        let scrollView = DiffFileScrollView()
        let text = DiffFileText(file: try file(), typography: .builtIn)
        scrollView.show(text, path: "Sources/App.swift", finder: DiffFindController())
        let textView = scrollView.textView
        #expect(textView.string == text.string.string)
        #expect(textView.writablePasteboardTypes == [.string])
        textView.setSelectedRange(NSRange(location: 0, length: (textView.string as NSString).length))
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("DiffFileTextTests-\(UUID().uuidString)"))
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        #expect(textView.writeSelection(to: pasteboard, types: [.string]))
        #expect(pasteboard.string(forType: .string) == "let a = 1\nlet b = 2\nlet b = 3\nlet c = 4\n\treturn a")
        #expect(textView.accessibilityRole() == .textArea)
        // A visible ruler that is not an element breaks AppKit's child list.
        let children = scrollView.accessibilityChildren() ?? []
        #expect(children.contains { ($0 as AnyObject) === textView })
        let gutter = try #require(scrollView.verticalRulerView)
        #expect(gutter.isAccessibilityElement())
        #expect(gutter.accessibilityLabel() == "Line numbers")
        #expect(textView.accessibilityLabel() == "Sources/App.swift")
    }

    /// A tall file inside an outer vertical scroll view, as Review's list holds it.
    private func nestedFile(
        lines count: Int,
        length: Int = 120
    ) throws -> (NSWindow, NSScrollView, DiffFileScrollView) {
        let text = try contextText(lines: count, length: length)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 400, height: 300),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        let outer = NSScrollView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        outer.hasVerticalScroller = true
        let document = FlippedDocument(frame: NSRect(x: 0, y: 0, width: 400, height: text.height))
        let file = DiffFileScrollView()
        file.frame = document.bounds
        document.addSubview(file)
        outer.documentView = document
        window.contentView = outer
        file.show(text, path: "A.swift", finder: DiffFindController())
        window.layoutIfNeeded()
        return (window, outer, file)
    }

    /// Unchanged lines, each with `length` characters after its number.
    private func contextText(lines count: Int, length: Int) throws -> DiffFileText {
        let lines = (1...count).map { index in
            #"{"kind": "context", "oldLine": \#(index), "newLine": \#(index), "content": "let value\#(index) = \#(String(repeating: "x", count: length))"}"#
        }
        let json = #"{"path": "A.swift", "status": "modified", "additions": 0, "deletions": 0, "hunks": [{"kind": "diff", "header": "@@", "oldStart": 1, "oldLines": \#(count), "newStart": 1, "newLines": \#(count), "lines": [\#(lines.joined(separator: ","))]}]}"#
        return DiffFileText(
            file: try JSONDecoder().decode(CoreDiffFile.self, from: Data(json.utf8)),
            typography: .builtIn
        )
    }

    private func wheel(dx: Int32, dy: Int32) throws -> NSEvent {
        let event = try #require(CGEvent(
            scrollWheelEvent2Source: nil,
            units: .pixel,
            wheelCount: 2,
            wheel1: dy,
            wheel2: dx,
            wheel3: 0
        ))
        return try #require(NSEvent(cgEvent: event))
    }

    @Test("a vertical wheel goes to the list around a file; a sideways one stays with the file")
    func scrollRouting() throws {
        let (window, outer, file) = try nestedFile(lines: 200)
        defer { window.close() }
        let document = try #require(outer.documentView as? FlippedDocument)

        file.scrollWheel(with: try wheel(dx: 0, dy: -60))
        #expect(document.wheelEvents == 1)
        file.scrollWheel(with: try wheel(dx: -60, dy: 0))
        #expect(document.wheelEvents == 1)
        file.scrollWheel(with: try wheel(dx: -10, dy: -40))
        #expect(document.wheelEvents == 2)
    }

    @Test("the file is exactly as wide as the visible area beside the gutter when its lines fit")
    func fitsWithoutSidewaysScroll() throws {
        let scrollView = DiffFileScrollView()
        scrollView.frame = NSRect(x: 0, y: 0, width: 600, height: 200)
        scrollView.show(DiffFileText(file: try file(), typography: .builtIn), path: "A", finder: DiffFindController())
        scrollView.tile()
        let insets = scrollView.contentView.contentInsets
        #expect(insets.left == scrollView.verticalRulerView?.ruleThickness)
        #expect(scrollView.textView.frame.width == scrollView.contentView.bounds.width - insets.left - insets.right)
    }

    @Test("sliding open through widths narrower than the gutter keeps the sideways scroll")
    func slideKeepsScroll() throws {
        let (window, _, file) = try nestedFile(lines: 3)
        defer { window.close() }
        let clip = file.contentView
        // A split view's slide is a live resize, and at its end the text view
        // scrolls its caret into view without minding the gutter.
        @MainActor func slide() {
            for width in [400.0, 0, 10, 39, 41, 200, 400] {
                file.setFrameSize(NSSize(width: width, height: file.frame.height))
                file.layoutSubtreeIfNeeded()
                if width == 0 { file.textView.viewWillStartLiveResize() }
            }
            file.textView.viewDidEndLiveResize()
        }
        let inset = clip.contentInsets.left
        #expect(inset > 0)
        slide()
        #expect(clip.bounds.minX == -inset)

        clip.scroll(to: NSPoint(x: 100 - inset, y: 0))
        file.reflectScrolledClipView(clip)
        slide()
        #expect(clip.bounds.minX == 100 - inset)
    }

    @Test("a file that fits the pane keeps its text laid out while the pane is hidden, so it slides back in")
    func hiddenPaneKeepsText() throws {
        let (window, outer, file) = try nestedFile(lines: 4, length: 4)
        defer { window.close() }
        let viewport = try #require(file.textView.textLayoutManager?.textViewportLayoutController)
        @MainActor func laidOutLength() -> Int {
            guard let range = viewport.viewportRange else { return 0 }
            return viewport.textLayoutManager?.offset(from: range.location, to: range.endLocation) ?? 0
        }
        #expect(laidOutLength() == file.textView.string.utf16.count)

        // The slide shut hides the pane, then ends its live resize.
        file.textView.viewWillStartLiveResize()
        outer.isHidden = true
        file.textView.viewDidEndLiveResize()
        file.textView.needsLayout = true
        window.layoutIfNeeded()
        #expect(file.textView.visibleRect.isEmpty)
        #expect(laidOutLength() == file.textView.string.utf16.count)

        // A diff that grows while hidden comes back whole too.
        let grown = try contextText(lines: 12, length: 4)
        file.setFrameSize(NSSize(width: file.frame.width, height: grown.height))
        file.show(grown, path: "A.swift", finder: DiffFindController())
        file.textView.needsLayout = true
        window.layoutIfNeeded()
        #expect(laidOutLength() == file.textView.string.utf16.count)
    }

    @Test("each line's glyphs are drawn centered in its fixed height, where the gutter's numbers sit")
    func centeredGlyphs() throws {
        let (window, _, file) = try nestedFile(lines: 5)
        defer { window.close() }
        let textView = file.textView
        let metrics = try #require(textView.diffText?.metrics)
        let layout = try #require(textView.textLayoutManager)
        layout.ensureLayout(for: layout.documentRange)
        var lines = 0
        var drawnBaselines: [CGFloat] = []
        layout.enumerateTextLayoutFragments(from: layout.documentRange.location, options: [.ensuresLayout]) { fragment in
            lines += 1
            guard let fragment = fragment as? DiffLayoutFragment,
                  let line = fragment.textLineFragments.first
            else { return true }
            #expect(fragment.layoutFragmentFrame.height == metrics.lineHeight)
            drawnBaselines.append(line.typographicBounds.minY + line.glyphOrigin.y - fragment.glyphLift)
            return true
        }
        #expect(lines == 5)
        #expect(drawnBaselines == Array(repeating: metrics.codeBaseline, count: 5))
        // Centered: the font's box leaves as much room above as below.
        let above = metrics.codeBaseline - metrics.codeFont.ascender
        let below = metrics.lineHeight - (metrics.codeBaseline - metrics.codeFont.descender)
        #expect(abs(above - below) <= 1)
    }

    @Test("Find opens the pane's find bar for the focused file")
    func findBar() throws {
        let (window, _, file) = try nestedFile(lines: 20)
        defer { window.close() }
        let finder = DiffFindController()
        file.textView.finder = finder
        #expect(window.makeFirstResponder(file.textView))
        let commandF = try #require(NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: .command,
            timestamp: 0,
            windowNumber: window.windowNumber,
            context: nil,
            characters: "f",
            charactersIgnoringModifiers: "f",
            isARepeat: false,
            keyCode: 3
        ))
        let handled = file.textView.performKeyEquivalent(with: commandF)
        #expect(handled)
        #expect(finder.isFindBarVisible)
        #expect(finder.findBarView != nil)
        let searched = finder.contentView() === file.textView
        #expect(searched)

        // SwiftUI puts the bar in the window after the finder shows it; its
        // field must still end up with the keyboard.
        let bar = try #require(finder.findBarView)
        let host = DiffFindBar.Host()
        host.controller = finder
        host.addSubview(bar)
        window.contentView?.addSubview(host)
        let typing = (window.firstResponder as? NSView)?.isDescendant(of: bar) ?? false
        #expect(typing)
    }

    @Test("a file leaving the window stops being searched, since the finder does not retain it")
    func findDetachesLeavingFile() throws {
        let (window, _, file) = try nestedFile(lines: 20)
        defer { window.close() }
        let finder = DiffFindController()
        file.textView.finder = finder
        finder.perform(.showFindInterface, in: file.textView)
        #expect(finder.isSearching(file.textView))

        file.removeFromSuperview()
        #expect(!finder.isSearching(file.textView))
        #expect(finder.contentView() == nil)
        #expect(finder.isFindBarVisible)
    }

    @Test("a new snapshot keeps the text, and so the selection, of files it did not change")
    func unchangedFilesKeepText() throws {
        let store = DiffHighlightStore()
        let kept = try file()
        var edited = kept
        edited.path = "Sources/Other.swift"
        let keptText = store.text(for: kept, typography: .builtIn)
        let editedText = store.text(for: edited, typography: .builtIn)

        let scrollView = DiffFileScrollView()
        scrollView.show(keptText, path: kept.path, finder: DiffFindController())
        scrollView.textView.setSelectedRange(NSRange(location: 3, length: 4))

        edited.additions += 1
        store.retain([kept, edited])
        let keptAgain = store.text(for: kept, typography: .builtIn)
        #expect(keptAgain === keptText)
        #expect(store.text(for: edited, typography: .builtIn) !== editedText)
        scrollView.show(keptAgain, path: kept.path, finder: DiffFindController())
        #expect(scrollView.textView.selectedRange() == NSRange(location: 3, length: 4))

        store.retain([edited])
        #expect(store.text(for: kept, typography: .builtIn) !== keptText)
    }

    @Test("a file makes room below its text only for a legacy scroller it needs")
    func scrollerReserve() throws {
        let text = DiffFileText(file: try file(), typography: .builtIn)
        let fitting = text.metrics.gutterWidth + text.paddedWidth
        func height(_ style: NSScroller.Style, width: CGFloat) -> CGFloat {
            let view = NSHostingView(rootView: DiffFileTextView(
                text: text,
                path: "A",
                finder: DiffFindController(),
                scrollerStyle: style
            ).frame(width: width))
            return view.fittingSize.height
        }
        let scroller = NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)
        #expect(height(.overlay, width: fitting - 10) == text.height)
        #expect(height(.legacy, width: fitting - 10) == text.height + scroller)
        #expect(height(.legacy, width: fitting) == text.height)
    }

    @Test("a line of wide glyphs is measured, so its scroller gets room before layout finds it")
    func wideGlyphs() throws {
        var file = try file()
        file.hunks[0].lines[0].content = String(repeating: "漢1", count: 40)
        let text = DiffFileText(file: file, typography: .builtIn)
        #expect(text.estimatedWidth >= text.string.attributedSubstring(from: text.lines[1].range).size().width)
        #expect(text.estimatedWidth > 80 * text.metrics.characterWidth)
    }

    @Test("a comment cites its lines' place and text, and its bar finds them again")
    func citation() throws {
        let text = DiffFileText(file: try file(), typography: .builtIn)
        // A removed and an added line, across the gap to the next hunk.
        let mixed = try #require(text.citation(of: 2...6, in: "A.swift"))
        #expect(mixed.location == .init(path: "A.swift", lines: 4...11, side: .new))
        #expect(mixed.snippet == "-let b = 2\n+let b = 3\n+let c = 4\n…\n \treturn a")
        // Only removed lines count in the old file.
        let removed = try #require(text.citation(of: 2...2, in: "A.swift"))
        #expect(removed.location == .init(path: "A.swift", lines: 4...4, side: .old))
        // Gaps at either end are left out; a gap alone is nothing to comment on.
        #expect(text.citation(of: 5...6, in: "A.swift")?.snippet == " \treturn a")
        #expect(text.citation(of: 5...5, in: "A.swift") == nil)

        func comment(_ citation: (location: QuoteReply.DiffLocation, snippet: String)) -> QuoteReply.Comment {
            .init(quote: citation.snippet, comment: "why?", location: citation.location)
        }
        #expect(text.lineIndices(of: comment(mixed)) == 2...6)
        #expect(text.lineIndices(of: comment(removed)) == 2...2)
        let moved = QuoteReply.Comment(quote: "+gone", comment: "why?", location: mixed.location)
        #expect(text.lineIndices(of: moved) == nil)
        // The line it began on now reads like a later one it quoted.
        let shifted = QuoteReply.Comment(quote: "+gone\n+let b = 3", comment: "why?", location: mixed.location)
        #expect(text.lineIndices(of: shifted) == nil)
    }

    private func mouse(_ type: NSEvent.EventType, line: Int, in file: DiffFileScrollView) throws -> NSEvent {
        let lineHeight = try #require(file.textView.diffText?.metrics.lineHeight)
        let point = file.textView.convert(NSPoint(x: 0, y: (CGFloat(line) + 0.5) * lineHeight), to: nil)
        return try #require(NSEvent.mouseEvent(
            with: type, location: point, modifierFlags: [], timestamp: 0,
            windowNumber: file.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1
        ))
    }

    @Test("a drag over line numbers marks them and opens the note popover; closing it unmarks them")
    func gutterDrag() throws {
        let (window, _, file) = try nestedFile(lines: 10)
        defer { window.close() }
        let gutter = try #require(file.verticalRulerView as? DiffGutterView)

        // Without a composer to send to, the numbers take no clicks.
        gutter.mouseDown(with: try mouse(.leftMouseDown, line: 1, in: file))
        #expect(file.textView.markedLines == nil)

        file.onComment = { _ in }
        gutter.mouseDown(with: try mouse(.leftMouseDown, line: 4, in: file))
        gutter.mouseDragged(with: try mouse(.leftMouseDragged, line: 2, in: file))
        #expect(file.textView.markedLines == 2...4)
        gutter.mouseUp(with: try mouse(.leftMouseUp, line: 2, in: file))
        #expect(file.isCommenting)
        #expect(file.textView.markedLines == 2...4)
        file.closeCommentPopover()
        #expect(!file.isCommenting)
        #expect(file.textView.markedLines == nil)

        // A refresh that shortens the file mid-drag ends the drag.
        gutter.mouseDown(with: try mouse(.leftMouseDown, line: 9, in: file))
        file.show(DiffFileText(file: try self.file(), typography: .builtIn), path: "A.swift", finder: DiffFindController())
        gutter.mouseUp(with: try mouse(.leftMouseUp, line: 2, in: file))
        #expect(!file.isCommenting)
    }

    @Test("a selection's lines take a comment from the menu item's action")
    func selectionComment() throws {
        let (window, _, file) = try nestedFile(lines: 10)
        defer { window.close() }
        file.onComment = { _ in }
        let text = try #require(file.textView.diffText)
        let item = NSMenuItem(title: "", action: #selector(DiffTextView.commentOnLines(_:)), keyEquivalent: "")
        #expect(!file.textView.validateUserInterfaceItem(item))
        // Up to the newline that ends line 3, so line 4 is not in it.
        let start = text.lines[1].range.location + 5
        file.textView.setSelectedRange(NSRange(location: start, length: text.lines[4].range.location - start))
        #expect(file.textView.validateUserInterfaceItem(item))
        file.textView.commentOnLines(nil)
        #expect(file.textView.markedLines == 1...3)
        file.closeCommentPopover()
    }

    @Test("a conversation's staged comments put bars beside their lines until they are removed")
    func stagedBars() throws {
        let (window, _, file) = try nestedFile(lines: 10)
        defer { window.close() }
        let chat = ChatWorkspaceModel(transcriptCache: ConversationTranscriptCache(policy: .init()))
        let stage = DiffCommentStage(chat: chat, conversationID: ConversationID("a"))
        let gutter = try #require(file.verticalRulerView as? DiffGutterView)
        let citation = try #require(file.textView.diffText?.citation(of: 2...4, in: "A.swift"))
        let comment = QuoteReply.Comment(quote: citation.snippet, comment: "why?", location: citation.location)
        stage.add(comment)
        #expect(chat.stagedComments(in: ConversationID("b")).isEmpty)
        #expect(stage.comments(on: "B.swift").isEmpty)

        file.showComments(stage.comments(on: "A.swift"))
        #expect(gutter.commentedLines == [2...4])
        #expect(gutter.accessibilityValue() as? String == "Comments on lines 3 to 5")
        chat.draft(for: ConversationID("a")).comments.removeAll()
        file.showComments(stage.comments(on: "A.swift"))
        #expect(gutter.commentedLines.isEmpty)

        // A comment on a commit names it, and shows only while that commit does.
        let sha = "3f0f8ad1c2b3d4e5f60718293a4b5c6d7e8f9012"
        let commit = stage.reviewing(ReviewTarget(shown: .commit(sha: sha, subject: "Fix")))
        commit.add(comment)
        #expect(commit.comments(on: "A.swift").map(\.location?.commit) == [sha])
        #expect(stage.comments(on: "A.swift").isEmpty)
        #expect(commit.reviewing(.uncommitted).comments(on: "A.swift").isEmpty)
    }

    @Test("a file header's button reads the path, status and line counts it shows")
    func headerAccessibilityLabel() throws {
        let json = """
        {"path": "Sources/New.swift", "oldPath": "Sources/Old.swift", "status": "renamed",
         "additions": 1, "deletions": 3, "hunks": []}
        """
        let file = try JSONDecoder().decode(CoreDiffFile.self, from: Data(json.utf8))
        #expect(FileSectionHeader.accessibilityLabel(for: file)
            == "Sources/New.swift, Renamed, from Sources/Old.swift, 1 addition, 3 deletions")
    }
}

/// Stands in for the Review list: counts the wheel events a file hands on.
private final class FlippedDocument: NSView {
    private(set) var wheelEvents = 0
    override var isFlipped: Bool { true }
    override func scrollWheel(with event: NSEvent) { wheelEvents += 1 }
}
