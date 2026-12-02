#if DEBUG
import Foundation

/// Turns computer use on at launch with `OTTAM_DEV_COMPUTER_USE=1`, until core
/// persists the switch and Settings shows it. UI-test runs never start a daemon.
@MainActor
enum DevComputerUse {
    nonisolated static func isRequested(environment: [String: String]) -> Bool {
        environment["OTTAM_DEV_COMPUTER_USE"] == "1" && environment["OTTAM_UI_TEST_MODE"] != "1"
    }

    static func startIfRequested(
        _ daemon: ComputerUseDaemon,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) {
        guard isRequested(environment: environment) else { return }
        Task { await daemon.setEnabled(true) }
    }
}
#endif
