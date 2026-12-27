import OttamBackendClient
import SwiftUI

struct RootView: View {
    let activity: SampleActivity
    @State private var selection: ConversationID?

    var body: some View {
        NavigationSplitView {
            ActivityView(activity: activity, selection: $selection)
        } detail: {
            if let item = activity.items.first(where: { $0.id == selection }) {
                ConversationView(
                    conversation: item.summary,
                    transcript: activity.transcripts[item.id] ?? []
                )
            } else {
                ContentUnavailableView("Select a conversation", systemImage: "bubble.left.and.bubble.right")
            }
        }
    }
}
