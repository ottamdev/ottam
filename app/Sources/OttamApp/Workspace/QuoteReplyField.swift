import OttamAccessibility
import SwiftUI

/// The field a reply is written in and the button that adds it to the
/// message: the transcript's reply card and Review's comment popover.
struct QuoteReplyField: View {
    let prompt: String
    @Binding var text: String
    let focused: FocusState<Bool>.Binding
    var fieldIdentifier = AccessibilityID.chatQuoteReplyField
    var addIdentifier = AccessibilityID.chatQuoteReplyAdd
    let onAdd: () -> Void
    let onCancel: () -> Void

    private static let addButtonSize: CGFloat = 24

    private var canAdd: Bool {
        !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        HStack(alignment: .bottom, spacing: 8) {
            TextField(prompt, text: $text, axis: .vertical)
                .textFieldStyle(.plain)
                .appFont(.body)
                .lineLimit(1...5)
                // The button's height, so one line centers on it; more
                // lines grow up and leave the button at the bottom.
                .frame(minHeight: Self.addButtonSize)
                .focused(focused)
                .onSubmit(onAdd)
                .onKeyPress(.escape) {
                    onCancel()
                    return .handled
                }
                .accessibilityIdentifier(fieldIdentifier)
            // The composer's send button, scaled to a one-line field. It adds
            // rather than sends: the composer sends.
            Button(action: onAdd) {
                ZStack {
                    Circle()
                        .fill(canAdd ? AnyShapeStyle(.primary) : AnyShapeStyle(.tertiary))
                        .frame(width: Self.addButtonSize, height: Self.addButtonSize)
                    Image(systemName: "plus")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(Color(nsColor: .windowBackgroundColor))
                }
            }
            .buttonStyle(.plain)
            .disabled(!canAdd)
            .help("Add to Message")
            .accessibilityLabel("Add to Message")
            .accessibilityIdentifier(addIdentifier)
        }
    }
}
