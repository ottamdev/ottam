import CoreGraphics
import Foundation
import Testing

@testable import OttamPresentationLogic

@Suite struct QuoteReplyTests {
    @Test func quotesASingleLineAboveTheComment() {
        #expect(QuoteReply.messageBody(quote: "close the M6 step", comment: "why first?")
            == "> close the M6 step\n\nwhy first?")
    }

    @Test func quotesEveryLineAndKeepsParagraphBreaksInsideTheQuote() {
        #expect(QuoteReply.messageBody(quote: "one\ntwo\n\nthree", comment: "ok")
            == "> one\n> two\n>\n> three\n\nok")
    }

    @Test func nestsAnExistingQuote() {
        #expect(QuoteReply.messageBody(quote: "> earlier", comment: "ok") == "> > earlier\n\nok")
    }

    @Test func trimsBothParts() {
        #expect(QuoteReply.messageBody(quote: "  hi \n", comment: "\n yes ") == "> hi\n\nyes")
    }

    @Test func needsAComment() {
        #expect(QuoteReply.messageBody(quote: "hi", comment: "  \n") == nil)
    }

    @Test func anEmptyQuoteSendsJustTheComment() {
        #expect(QuoteReply.messageBody(quote: " \n", comment: "yes") == "yes")
    }

    @Test func capsAndMarksALongQuote() {
        let long = String(repeating: "a", count: QuoteReply.maximumQuoteLength + 50)
        let body = QuoteReply.messageBody(quote: long, comment: "ok")
        #expect(body == "> \(String(repeating: "a", count: QuoteReply.maximumQuoteLength))…\n\nok")
    }

    @Test func aLineCommentCitesItsPlaceAndLines() {
        let comment = QuoteReply.Comment(
            quote: "-let b = 2\n+let b = 3",
            comment: " why 3? ",
            location: .init(path: "Sources/my_app.swift", lines: 12...14, side: .new)
        )
        #expect(QuoteReply.messageBody(for: comment)
            == "`Sources/my_app.swift:L12-14`\n```diff\n-let b = 2\n+let b = 3\n```\n\nwhy 3?")
        let reply = QuoteReply.Comment(quote: "one", comment: "ok")
        #expect(QuoteReply.messageBody(comments: [comment, reply], text: "thanks")
            == "`Sources/my_app.swift:L12-14`\n```diff\n-let b = 2\n+let b = 3\n```\n\nwhy 3?\n\n> one\n\nok\n\nthanks")
        #expect(comment.location?.fileLabel == "my_app.swift:L12-14")
        let silent = QuoteReply.Comment(quote: "+a", comment: " ", location: comment.location)
        #expect(QuoteReply.messageBody(for: silent) == nil)
    }

    @Test func aLineCommentNamesRemovedLinesAndItsCommit() {
        let comment = QuoteReply.Comment(
            quote: "-a ``` b",
            comment: "keep",
            location: .init(path: "a.md", lines: 3...3, side: .old, commit: "3f0f8ad1c2b3d4e5f60718293a4b5c6d7e8f9012")
        )
        #expect(QuoteReply.messageBody(for: comment)
            == "`a.md:L3` (removed lines) in commit `3f0f8ad1c2b3`\n````diff\n-a ``` b\n````\n\nkeep")
    }

    @Test func aPathWithBackticksStaysOneCodeSpan() {
        func place(_ path: String) -> String? {
            QuoteReply.messageBody(for: .init(
                quote: "+a", comment: "ok", location: .init(path: path, lines: 3...3, side: .new)
            ))?.components(separatedBy: "\n").first
        }
        #expect(place("a`b.md") == "``a`b.md:L3``")
        #expect(place("`a.md") == "`` `a.md:L3 ``")
    }

    @Test func theTranscriptShowsALineCommentWithoutItsDiff() throws {
        func comment(_ note: String, quote: String = "-a\n+b", commit: String? = nil) -> QuoteReply.Comment {
            .init(quote: quote, comment: note, location: .init(path: "a.md", lines: 3...4, side: .new, commit: commit))
        }
        let comments = [
            comment("why?\n\n```\nx\n```"),
            comment("ok", quote: "+``` x", commit: "3f0f8ad1c2b3"),
            QuoteReply.Comment(quote: "one", comment: "yes"),
        ]
        let sent = try #require(QuoteReply.messageBody(comments: comments, text: "thanks"))
        #expect(QuoteReply.transcriptBody(sent) == """
            > `a.md:L3-4`

            why?

            ```
            x
            ```

            > `a.md:L3-4` in commit `3f0f8ad1c2b3`

            ok

            > one

            yes

            thanks
            """)
        // A code span that opens a line is not a fence.
        let spans = try #require(QuoteReply.messageBody(comments: [comment("```x``` why?"), comment("ok")], text: ""))
        #expect(!QuoteReply.transcriptBody(spans).contains("diff"))
        // Other diffs, a comment quoted inside a longer fence, and a fence
        // that never closes all stay as sent.
        for body in [
            "look:\n```diff\n-a\n```\n\nok",
            "````\n`a.md:L3`\n```diff\n-a\n```\n\nok\n````",
            "~~~markdown\n`a.md:L3`\n```diff\n-a\n```\n\nok\n~~~",
            "~~~\n`a.md:L3`\n```diff\n-a\n```\n\nok",
            "`a.md:L3`\n```diff\n-a",
        ] {
            #expect(QuoteReply.transcriptBody(body) == body)
        }
    }

    @Test func aCommentSavedBeforeLineCommentsStillDecodes() throws {
        let json = #"{"id": "6F1B1F0A-6C0B-4B43-9B3C-0D8E6E1B7C11", "quote": "one", "comment": "ok"}"#
        let comment = try JSONDecoder().decode(QuoteReply.Comment.self, from: Data(json.utf8))
        #expect(comment.location == nil)
        #expect(QuoteReply.messageBody(for: comment) == "> one\n\nok")
    }

    @Test func stagedCommentsComeFirstThenTheComposerText() {
        let comments = [
            QuoteReply.Comment(quote: "one", comment: "why?"),
            QuoteReply.Comment(quote: "two\nlines", comment: "ok"),
        ]
        #expect(QuoteReply.messageBody(comments: comments, text: " thanks \n")
            == "> one\n\nwhy?\n\n> two\n> lines\n\nok\n\nthanks")
        #expect(QuoteReply.messageBody(comments: comments, text: "") == "> one\n\nwhy?\n\n> two\n> lines\n\nok")
        #expect(QuoteReply.messageBody(comments: [], text: "hi") == "hi")
        #expect(QuoteReply.messageBody(comments: [], text: " ") == nil)
    }

    @Test func headerJoinsLinesIntoOne() {
        #expect(QuoteReply.headerText(for: "one\n\n  two  \nthree") == "one two three")
    }

    // A 600×800 viewport under a 50pt titlebar and above a 100pt composer.
    private let band = CGRect(x: 0, y: 50, width: 600, height: 650)
    private let pill = CGSize(width: 120, height: 36)

    @Test func sitsBelowAVisibleSelection() {
        let placement = QuoteReply.placement(anchor: CGRect(x: 40, y: 200, width: 300, height: 18), band: band, size: pill)
        #expect(placement == .init(origin: CGPoint(x: 40, y: 224), pin: .none, side: .below))
    }

    @Test func startsAboveWhenTheBottomIsTooClose() {
        let card = CGSize(width: 360, height: 120)
        let placement = QuoteReply.placement(anchor: CGRect(x: 40, y: 600, width: 300, height: 18), band: band, size: card)
        #expect(placement == .init(origin: CGPoint(x: 40, y: 474), pin: .none, side: .above))
    }

    @Test func aKeptSideClampsInsteadOfFlipping() {
        let card = CGSize(width: 360, height: 120)
        let nearBottom = QuoteReply.placement(
            anchor: CGRect(x: 40, y: 600, width: 300, height: 18), band: band, size: card, side: .below
        )
        #expect(nearBottom == .init(origin: CGPoint(x: 40, y: 568), pin: .none, side: .below))
        let nearTop = QuoteReply.placement(
            anchor: CGRect(x: 40, y: 60, width: 300, height: 18), band: band, size: pill, side: .above
        )
        #expect(nearTop == .init(origin: CGPoint(x: 40, y: 62), pin: .none, side: .above))
    }

    @Test func pinsToTheTopOnceTheSelectionScrollsAboveTheBand() {
        let placement = QuoteReply.placement(anchor: CGRect(x: 40, y: -80, width: 300, height: 18), band: band, size: pill)
        #expect(placement == .init(origin: CGPoint(x: 40, y: 62), pin: .top, side: .below))
    }

    @Test func pinsToTheBottomOnceTheSelectionScrollsBelowTheBand() {
        let placement = QuoteReply.placement(anchor: CGRect(x: 40, y: 760, width: 300, height: 18), band: band, size: pill)
        #expect(placement == .init(origin: CGPoint(x: 40, y: 652), pin: .bottom, side: .above))
    }

    @Test func staysInsideTheBandHorizontally() {
        let card = CGSize(width: 360, height: 120)
        let placement = QuoteReply.placement(anchor: CGRect(x: 500, y: 200, width: 80, height: 18), band: band, size: card)
        #expect(placement.origin.x == 228)
        let narrow = QuoteReply.placement(
            anchor: CGRect(x: 500, y: 200, width: 80, height: 18),
            band: CGRect(x: 0, y: 50, width: 300, height: 650),
            size: card
        )
        #expect(narrow.origin.x == 12)
    }
}
