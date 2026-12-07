import AppKit
import OttamBackendClient
import OttamMarkdownEngine
import Testing
@testable import OttamApp

/// Quick Look adopts whichever anchor is first responder, so an attachment
/// row's controller has to point at the anchor that is on screen. One with no
/// window can't take first responder, and the panel opens with nothing to
/// show: "No items selected".
@Suite("Attachment Quick Look")
@MainActor
struct ChatAttachmentQuickLookTests {
    private func attachmentsCard(_ quickLook: ChatAttachmentQuickLook) -> HostedAttachmentsCard {
        HostedAttachmentsCard(
            payload: AttachmentsCardPayload(attachments: [TranscriptFixture.attachment("a")]),
            actions: .init(quickLook: quickLook),
            theme: MarkdownTheme.ottam(.builtIn),
            environment: HostedCardEnvironment(typography: .builtIn)
        )
    }

    private func window(width: CGFloat = 600) -> NSWindow {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: width, height: 500),
            styleMask: [.titled, .resizable], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        return window
    }

    /// The measuring host renders its own copy of the card body, anchor
    /// included, on the next run-loop pass after `sizeThatFits`.
    @Test("re-measuring an on-screen attachment card keeps its window anchor")
    func measurementKeepsWindowAnchor() {
        let quickLook = ChatAttachmentQuickLook()
        let card = attachmentsCard(quickLook)
        let window = window()
        defer { window.close() }
        _ = card.measuredHeight(forWidth: 600)
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))

        let hosted = card.makeHostedView()
        hosted.frame = window.contentView!.bounds
        window.contentView!.addSubview(hosted)
        hosted.layoutSubtreeIfNeeded()
        #expect(quickLook.anchor?.window === window)

        _ = card.measuredHeight(forWidth: 500)
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        #expect(quickLook.anchor?.window === window)
    }

    @Test("the transcript's attachment card keeps its anchor across scrolls and resizes")
    func transcriptKeepsAnchorOnScreen() {
        let quickLook = ChatAttachmentQuickLook()
        let card = attachmentsCard(quickLook)
        let window = window(width: 800)
        defer { window.close() }
        let controller = MacAgentTranscriptViewController()
        window.contentViewController = controller
        let plan = [TranscriptItem(id: "attachments", content: .card(.attachments([TranscriptFixture.attachment("a")])))]
            + (0..<80).map {
                TranscriptItem(id: "p\($0)", content: .markdown(
                    "Paragraph \($0) with enough text to wrap across the reading column.",
                    syntax: .full, container: nil
                ))
            }
        controller.apply(
            plan: plan, cards: ["attachments": card],
            conversationID: ConversationID("conversation"), theme: .ottam(.builtIn)
        )

        var failures: [String] = []
        func expectAnchorOnScreen(_ step: String) {
            controller.view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
            guard let hosted = card.hostedView, hosted.window != nil else { return }
            if quickLook.anchor.map({ !$0.isDescendant(of: hosted) }) ?? true { failures.append(step) }
        }
        controller.scrollToTop()
        expectAnchorOnScreen("first layout")
        for width: CGFloat in [700, 800, 640] {
            controller.scrollToBottom()
            controller.scrollToTop()
            expectAnchorOnScreen("scrolled back")
            window.setContentSize(NSSize(width: width, height: 500))
            expectAnchorOnScreen("resized to \(Int(width))")
        }
        #expect(failures.isEmpty, "anchor off screen after: \(failures)")
    }
}
