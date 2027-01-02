import OttamBackendClient
import OttamWorkspaceLogic
import SwiftUI

/// Placeholder: what needs the user first, then what is running, then the rest.
struct ActivityView: View {
    let activity: SampleActivity
    @Binding var selection: ConversationID?

    var body: some View {
        List(selection: $selection) {
            section("Needs You", activity.items.filter(\.needsAttention))
            section("Working", activity.items.filter { $0.isRunning && !$0.needsAttention })
            section("Recent", activity.items.filter { !$0.isRunning && !$0.needsAttention })
        }
        .navigationTitle("Activity")
        .navigationSubtitle("Sample data")
        #if DEBUG
        .toolbar {
            NavigationLink("Transcript Lab") { TranscriptLab() }
        }
        #endif
    }

    @ViewBuilder
    private func section(_ title: LocalizedStringKey, _ items: [SidebarConversationItem]) -> some View {
        if !items.isEmpty {
            Section(title) {
                ForEach(items) { item in
                    ActivityRow(item: item, detail: activity.attention.entries[item.id]?.detail)
                }
            }
        }
    }
}

private struct ActivityRow: View {
    let item: SidebarConversationItem
    let detail: String?
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // Beside the title, the time and status leave it no room at the
        // accessibility text sizes.
        let heading = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
            : AnyLayout(HStackLayout())
        VStack(alignment: .leading, spacing: 2) {
            heading {
                Text(item.summary.title)
                    .font(.headline)
                    .frame(maxWidth: .infinity, alignment: .leading)
                HStack {
                    if let updated = item.summary.updatedDate {
                        Text(updated, format: .relative(presentation: .numeric, unitsStyle: .narrow))
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                    status
                }
            }
            Text(detail ?? item.summary.workingRoot.displayName)
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .lineLimit(typeSize.isAccessibilitySize ? nil : 2)
        }
        // Otherwise the list can cut a wrapped title to one line at the
        // largest sizes, though the row is tall enough for it.
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .combine)
    }

    /// The Mac sidebar's marks: waiting on you, working, finished unseen.
    @ViewBuilder
    private var status: some View {
        if item.needsAttention {
            Image(systemName: "exclamationmark.circle.fill")
                .foregroundStyle(.orange)
                .accessibilityLabel("Needs you")
        } else if item.isRunning {
            ProgressView()
                .controlSize(.small)
                .accessibilityLabel("Working")
        } else if item.isUnseen {
            Image(systemName: "circle.fill")
                .imageScale(.small)
                .foregroundStyle(.tint)
                .accessibilityLabel("Finished, not seen yet")
        }
    }
}

private extension ConversationSummary {
    var updatedDate: Date? {
        try? Date(updatedAt, strategy: Date.ISO8601FormatStyle(includingFractionalSeconds: true))
    }
}
