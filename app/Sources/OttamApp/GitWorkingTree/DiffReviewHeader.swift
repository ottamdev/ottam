import OttamAccessibility
import SwiftUI

/// Review's header: the branch, the target menu, the totals and Refresh. It
/// stays up in every state, so a target that fails to load can be changed.
struct DiffReviewHeader: View {
    let model: DiffReviewModel
    let selectTarget: (ReviewTarget) -> Void

    var body: some View {
        HStack(spacing: 10) {
            if let branch = model.headerBranch {
                Text(branch)
                    .appFont(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(branch)
            }

            ReviewTargetButton(model: model, title: model.targetTitle, selectTarget: selectTarget)
                .layoutPriority(1)

            Spacer(minLength: 0)

            if let error = model.refreshError {
                Label("Refresh failed", systemImage: "exclamationmark.triangle")
                    .appFont(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize()
                    .help(error)
            }

            if model.hasSnapshot {
                DiffCountBadge(additions: model.additions, deletions: model.deletions)
                    .fixedSize()
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("\(model.additions) additions, \(model.deletions) deletions")
            }

            Button("Refresh", systemImage: "arrow.clockwise") { model.refresh() }
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .help("Refresh")
                // A new target's diff replaces the old one when it lands.
                .opacity(model.isSwitchingTarget ? 0 : 1)
                .overlay {
                    if model.isSwitchingTarget {
                        ProgressView().controlSize(.mini)
                    }
                }
                .accessibilityIdentifier(AccessibilityID.conversationToolsReviewRefresh)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .overlay(alignment: .bottom) { Divider() }
    }
}
