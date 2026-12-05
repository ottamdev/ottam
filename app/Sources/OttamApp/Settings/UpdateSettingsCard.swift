import SwiftUI

/// Picks the feed updates come from.
struct UpdateSettingsCard: View {
    let channel: UpdateChannel
    /// The channel this build was published to.
    let bundleChannel: UpdateChannel?
    /// An update from the previous channel still waits for an answer.
    let checkWaits: Bool
    let onSelect: (UpdateChannel) -> Void

    var body: some View {
        SettingsCard {
            SettingsCardRow("Update Channel", subtitle: subtitle) {
                Picker("Update Channel", selection: Binding(get: { channel }, set: onSelect)) {
                    ForEach(UpdateChannel.allCases) { channel in
                        Text(channel.title).tag(channel)
                    }
                }
                .labelsHidden()
                .fixedSize()
                .accessibilityIdentifier("settings.updateChannel")
            }
        }
    }

    private var subtitle: String {
        if checkWaits { return "Takes effect after you install or dismiss the waiting update." }
        return switch (channel, bundleChannel) {
        case (.edge, _): "A new build after every change to Ottam. It may be less stable."
        case (.stable, .edge): "This edge build stays until a newer stable release is out."
        case (.stable, _): "Releases only."
        }
    }
}
