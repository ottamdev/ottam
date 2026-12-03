import AppKit
import OttamBackendClient
import OttamPresentationLogic
import SwiftUI

/// Settings › Computer Use: core's switch, the daemon's status and Ottam's two
/// macOS grants (`docs/architecture/README.md`, Privacy Permissions). The
/// state comes from `ComputerUseController`, which already follows core.
struct ComputerUseSettingsSection: View {
    let controller: ComputerUseController
    @State private var saving = false
    @State private var error: String?

    var body: some View {
        Form {
            if let state = controller.state {
                statusSection(state)
                if state.enabled {
                    permissionsSection(state.grants)
                }
                cursorSection(state)
            } else if controller.readFailed {
                LabeledContent("Couldn't read Computer Use settings from Ottam's core.") {
                    Button("Try Again") { controller.reread() }
                }
            } else {
                HStack {
                    Text("Loading…")
                    Spacer()
                    ProgressView()
                        .controlSize(.small)
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("Computer Use")
    }

    private func statusSection(_ state: ComputerUseState) -> some View {
        let status = ComputerUseStatusPresentation(state: state)
        return Section {
            Toggle("Let agents control apps", isOn: binding(state.enabled) { ComputerUseSetParams(enabled: $0) })
                .disabled(saving)
            LabeledContent("Status") {
                McpServerStatusLabel(text: status.text, tone: status.tone)
            }
            if let detail = status.detail {
                Text(detail)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if status.canRetry {
                HStack {
                    Spacer()
                    Button("Try Again") { controller.retry() }
                }
            }
            if let version = state.driverVersion {
                LabeledContent("Driver", value: "cua-driver \(version)")
            }
        } footer: {
            VStack(alignment: .leading, spacing: 4) {
                Text("Agents in new chats can see and use other apps in the background, with a cursor of their own. Your pointer, keyboard and frontmost app stay yours.")
                if let error {
                    Text(error)
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                }
            }
        }
    }

    private func permissionsSection(_ grants: ComputerUseGrants) -> some View {
        Section {
            GrantRow(
                title: "Accessibility",
                purpose: "Read and operate other apps' controls.",
                grant: grants.accessibility,
                settingsURL: Self.accessibilitySettings
            )
            GrantRow(
                title: "Screen Recording",
                purpose: "See other apps' windows.",
                grant: grants.screenRecording,
                settingsURL: Self.screenRecordingSettings
            )
        } header: {
            Text("Permissions")
        } footer: {
            Text("Granted to Ottam in Privacy & Security. Ottam picks up a change when you come back to it.")
        }
    }

    private func cursorSection(_ state: ComputerUseState) -> some View {
        Section {
            Toggle(isOn: binding(state.showAgentCursor) { ComputerUseSetParams(showAgentCursor: $0) }) {
                Text("Show agent cursor")
                Text("Shows where the agent points and clicks. Changing it restarts the driver.")
            }
            .disabled(saving)
        }
    }

    private func binding(_ value: Bool, params: @escaping (Bool) -> ComputerUseSetParams) -> Binding<Bool> {
        Binding(
            get: { value },
            set: { newValue in
                guard !saving else { return }
                saving = true
                error = nil
                Task {
                    defer { saving = false }
                    do {
                        try await controller.set(params(newValue))
                    } catch {
                        self.error = error.localizedDescription
                    }
                }
            }
        )
    }

    static let accessibilitySettings = URL(
        string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
    )!
    static let screenRecordingSettings = URL(
        string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
    )!
}

private struct GrantRow: View {
    let title: String
    let purpose: String
    let grant: ComputerUseGrant
    let settingsURL: URL

    var body: some View {
        LabeledContent {
            HStack(spacing: 10) {
                Text(grant.displayText)
                    .foregroundStyle(.secondary)
                if grant == .notGranted {
                    Button("Open System Settings") {
                        NSWorkspace.shared.open(settingsURL)
                    }
                }
            }
        } label: {
            Text(title)
            Text(purpose)
        }
    }
}
