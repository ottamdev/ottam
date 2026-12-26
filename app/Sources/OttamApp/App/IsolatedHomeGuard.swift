import AppKit
import Darwin
import OttamBackendClient
import OttamLocalCore
import OSLog

/// A `run-app.sh` isolated instance gets its home from the bundle's
/// LSEnvironment and from `open --env`. Started any other way (a bundle built
/// before LSEnvironment, or a copied one), it would fall back to the real
/// `~/.ottam`, so it quits before anything writes there.
@MainActor
enum IsolatedHomeGuard {
    private static let logger = Logger(
        subsystem: Bundle.main.bundleIdentifier ?? "dev.ottam.Ottam",
        category: "AppLifecycle"
    )

    static func refuseLaunchWithoutHome() {
        guard OttamPaths.isolatedHomeIsMissing(bundleIdentifier: Bundle.main.bundleIdentifier) else {
            return
        }
        logger.error("isolated dev instance launched without OTTAM_HOME; refusing to use ~/.ottam")
        let alert = NSAlert()
        alert.alertStyle = .critical
        alert.messageText = "This development build has no isolated home"
        alert.informativeText = """
            It would otherwise use your real ~/.ottam. Launch it with \
            scripts/run-app.sh from its worktree.
            """
        NSApplication.shared.activate()
        alert.runModal()
        ExitDiagnostics.exitDeliberately(EX_CONFIG)
    }
}
