import AppKit
import OttamBackendClient
import os
import QuickLookUI
import SwiftUI

/// Coordinate space the attachment cards report their frames in, so Quick Look
/// can zoom out of the card the user actually clicked rather than fading in.
let chatAttachmentRowSpace = "chat.attachmentRow"

/// One local image file for the panel. `id` identifies the thing that was
/// clicked, so clicking it again closes the panel and the zoom knows its origin.
struct QuickLookImage: Equatable {
    let id: String
    let url: URL
    let title: String
}

extension QuickLookImage {
    /// Attachments are already real files at canonical paths.
    init(_ attachment: ConversationAttachment) {
        id = attachment.attachmentID.rawValue
        url = URL(fileURLWithPath: attachment.path)
        title = switch attachment.sourceKind {
        case .pasted: "Pasted image"
        default: (attachment.originPath as NSString?)?.lastPathComponent ?? "Attached image"
        }
    }
}

/// Drives the shared system Quick Look panel for one set of images: a row of
/// attachments, or the transcript's inline Markdown images.
///
/// `QLPreviewPanel` is controlled through the responder chain, not by direct
/// ownership: the panel walks up from the key window's first responder looking
/// for something that answers `acceptsPreviewPanelControl`. So the owner plants
/// an invisible `QuickLookAnchorView` in the hierarchy (through `QuickLookAnchor`
/// in SwiftUI, `attach(_:)` in AppKit) and it becomes first responder on click;
/// this object holds the state that view vends.
@MainActor
@Observable
final class ChatAttachmentQuickLook {
    private static let logger = Logger(
        subsystem: Bundle.main.bundleIdentifier ?? "dev.ottam.Ottam",
        category: "QuickLook"
    )

    /// Card frames in `chatAttachmentRowSpace`, keyed by attachment ID. Written
    /// by each card as it lays out, read once when the panel opens.
    var cardFrames: [String: CGRect] = [:]

    fileprivate var items: [QuickLookPreviewItem] = []
    /// Zoom origin in window coordinates, asked for each time the panel
    /// zooms, from an AppKit caller with no SwiftUI coordinate space to
    /// report into. Nil from it means the image is no longer on screen, so
    /// the panel fades. Replaces `cardFrames` when set.
    @ObservationIgnored fileprivate var sourceFrame: ((String) -> NSRect?)?
    fileprivate var startIndex = 0
    private(set) weak var anchor: QuickLookAnchorView?

    /// Whether the shared panel is up, whoever controls it. Checked without
    /// creating the panel.
    static var isPanelVisible: Bool {
        QLPreviewPanel.sharedPreviewPanelExists() && QLPreviewPanel.shared()?.isVisible == true
    }

    func present(_ attachments: [ConversationAttachment], startingAt index: Int) {
        present(attachments.map(QuickLookImage.init), startingAt: index)
    }

    func present(
        _ images: [QuickLookImage],
        startingAt index: Int,
        sourceFrame: ((String) -> NSRect?)? = nil
    ) {
        guard !images.isEmpty else { return }
        // Hand the panel the whole set, not just the clicked image, so the arrow
        // keys move between a message's images the way they do in Finder.
        let boundedIndex = max(0, min(index, images.count - 1))
        let togglesCurrentItem = anchor?.isPresenting(itemID: images[boundedIndex].id) ?? false
        items = images.map(QuickLookPreviewItem.init)
        self.sourceFrame = sourceFrame
        startIndex = boundedIndex
        if anchor?.window == nil {
            // The panel can't find an anchor outside the key window, so it
            // opens empty or not at all. Logged so whatever left the anchor
            // here shows up in the app's logs.
            Self.logger.notice("Quick Look anchor is missing or has no window")
        }
        anchor?.present(toggleCurrentItem: togglesCurrentItem)
    }

    /// Installs an AppKit host's anchor. It must live in a view that outlasts
    /// the preview: a reused collection item would drop the panel mid-preview.
    ///
    /// SwiftUI can render the same row more than once: a hosted card's height
    /// measurer renders its own copy, anchor included, outside any window. An
    /// anchor with no window can't become first responder, so it never takes
    /// over from one that can; an anchor claims the controller again when it
    /// enters a window.
    func attach(_ view: QuickLookAnchorView) {
        view.controller = self
        if view.window != nil || anchor?.window == nil { anchor = view }
    }
}

/// One image, as Quick Look wants it: a file URL is all `QLPreviewItem` needs.
private final class QuickLookPreviewItem: NSObject, QLPreviewItem {
    let previewItemURL: URL?
    let previewItemTitle: String?
    /// Kept so the anchor can map an item back to its source for the zoom origin.
    let itemID: String

    init(_ image: QuickLookImage) {
        previewItemURL = image.url
        previewItemTitle = image.title
        itemID = image.id
    }
}

/// Zero-size view whose only job is to sit in the responder chain.
///
/// It is installed as the background of the card row, so its bounds share an
/// origin with `chatAttachmentRowSpace` and a card's SwiftUI frame converts
/// straight through `convert(_:to: nil)`.
struct QuickLookAnchor: NSViewRepresentable {
    let controller: ChatAttachmentQuickLook

    func makeNSView(context: Context) -> QuickLookAnchorView {
        let view = QuickLookAnchorView()
        controller.attach(view)
        return view
    }

    func updateNSView(_ view: QuickLookAnchorView, context: Context) {
        controller.attach(view)
    }
}

final class QuickLookAnchorView: NSView, QLPreviewPanelDataSource, QLPreviewPanelDelegate {
    weak var controller: ChatAttachmentQuickLook?
    /// Whatever had focus before the panel opened — usually the composer's text
    /// view. Taking first responder is unavoidable; keeping it isn't.
    private weak var previousResponder: NSResponder?

    /// Matches SwiftUI's top-left origin, so a card's reported frame needs no
    /// flipping before `convert(_:to:)`.
    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil { controller?.attach(self) }
    }

    func isPresenting(itemID: String) -> Bool {
        guard let panel = QLPreviewPanel.shared(),
              panel.isVisible,
              panel.dataSource as AnyObject? === self,
              let items = controller?.items,
              items.indices.contains(panel.currentPreviewItemIndex)
        else { return false }
        return items[panel.currentPreviewItemIndex].itemID == itemID
    }

    func present(toggleCurrentItem: Bool) {
        guard let panel = QLPreviewPanel.shared() else { return }
        // Clicking the card that's already open closes the panel, so the
        // thumbnail toggles the way the space bar does. Identity matters as well
        // as the index: another row's first card is also index 0, and that
        // should switch the preview rather than dismiss it.
        if toggleCurrentItem {
            panel.orderOut(nil)
            return
        }
        if window?.firstResponder !== self {
            // Taking over from another anchor (another row, or the
            // transcript's inline images) inherits what that one would have
            // restored, so focus never lands back on an invisible anchor.
            let current = window?.firstResponder
            previousResponder = (current as? QuickLookAnchorView)?.previousResponder ?? current
            window?.makeFirstResponder(self)
        }
        if panel.isVisible {
            // The key window did not change, so Quick Look does not
            // automatically walk the updated responder chain. Transfer control
            // explicitly before touching panel state.
            panel.updateController()
            guard panel.dataSource as AnyObject? === self else { return }
            loadItems(into: panel)
        } else {
            // Ordering matters. `makeKeyAndOrderFront` is what makes the panel
            // walk the responder chain and adopt us, and on the first call it is
            // also creating the panel — so its `dataSource` is still nil until
            // `beginPreviewPanelControl` lands. Loading here instead of on the
            // next line is the difference between the first click working and
            // silently opening an empty panel.
            panel.makeKeyAndOrderFront(nil)
        }
    }

    private func loadItems(into panel: QLPreviewPanel) {
        panel.reloadData()
        panel.currentPreviewItemIndex = controller?.startIndex ?? 0
    }

    /// The anchor stays first responder while it controls the panel, so after
    /// a click back in the window Esc arrives here rather than at the panel.
    override func cancelOperation(_ sender: Any?) {
        guard let panel = QLPreviewPanel.shared(),
              panel.isVisible,
              panel.dataSource as AnyObject? === self
        else {
            super.cancelOperation(sender)
            return
        }
        panel.orderOut(nil)
    }

    // MARK: - Responder-chain control

    override func acceptsPreviewPanelControl(_ panel: QLPreviewPanel!) -> Bool { true }

    override func beginPreviewPanelControl(_ panel: QLPreviewPanel!) {
        panel.dataSource = self
        panel.delegate = self
        loadItems(into: panel)
    }

    override func endPreviewPanelControl(_ panel: QLPreviewPanel!) {
        if panel.dataSource as AnyObject? === self { panel.dataSource = nil }
        if panel.delegate as AnyObject? === self { panel.delegate = nil }
        // Restore focus only while it is still ours. When another anchor is
        // taking over it already holds first responder, and restoring here
        // would pull focus out from under it and leave the panel ownerless.
        if let previousResponder, window?.firstResponder === self {
            window?.makeFirstResponder(previousResponder)
        }
        previousResponder = nil
    }

    // MARK: - Data source

    func numberOfPreviewItems(in panel: QLPreviewPanel!) -> Int {
        controller?.items.count ?? 0
    }

    func previewPanel(_ panel: QLPreviewPanel!, previewItemAt index: Int) -> (any QLPreviewItem)! {
        guard let items = controller?.items, items.indices.contains(index) else { return nil }
        return items[index]
    }

    // MARK: - Delegate

    /// The on-screen rect the panel zooms out of. Returning `.zero` is legal and
    /// degrades to a fade, so every step here is allowed to fail.
    func previewPanel(
        _ panel: QLPreviewPanel!,
        sourceFrameOnScreenFor item: (any QLPreviewItem)!
    ) -> NSRect {
        guard let item = item as? QuickLookPreviewItem, let controller, let window else { return .zero }
        if let sourceFrame = controller.sourceFrame {
            return sourceFrame(item.itemID).map(window.convertToScreen) ?? .zero
        }
        guard let frame = controller.cardFrames[item.itemID] else { return .zero }
        return window.convertToScreen(convert(frame, to: nil))
    }
}
