import Foundation
import OttamBackendClient
import OttamLocalCore

/// How the daemon process ended.
enum ComputerUseDaemonExit: Equatable, Sendable {
    case status(Int32)
    case signal(Int32)
}

enum ComputerUseDaemonError: Error, Equatable, CustomStringConvertible {
    case missingExecutable(String)
    case endpoint(String)
    case notReady(String)
    case exited(ComputerUseDaemonExit)

    var description: String {
        switch self {
        case .missingExecutable(let path): "cua-driver is not in this build (\(path))"
        case .endpoint(let reason): reason
        case .notReady(let reason): "the daemon did not become ready: \(reason)"
        case .exited(.status(let status)): "the daemon exited with status \(status)"
        case .exited(.signal(let signal)): "the daemon was killed by signal \(signal)"
        }
    }
}

/// How the app launches its embedded cua-driver daemon. Upstream's embedding
/// contract (`libs/cua-driver/rust/Skills/cua-driver/EMBEDDING.md`) needs the
/// app itself as the daemon's direct parent, so TCC charges Ottam's grants.
struct ComputerUseDaemonLaunch: Equatable {
    var executableURL: URL
    var socketPath: String
    var hostBundleID: String
    var environment: [String: String]
    var showAgentCursor = true

    /// `--parent-liveness-stdio` makes the daemon exit on stdin EOF, so it dies
    /// with the app even on `kill -9`. Ottam owns the grant prompts, so the
    /// driver's own permission gate stays off. Permission mode and the cursor
    /// overlay are fixed per launch.
    var arguments: [String] {
        [
            "serve", "--embedded", "--parent-liveness-stdio", "--no-permissions-gate",
            "--socket", socketPath,
            "--host-bundle-id", hostBundleID,
            "--permission-mode", "standard",
        ] + (showAgentCursor ? [] : ["--no-overlay"])
    }

    static func make(
        showAgentCursor: Bool,
        bundle: Bundle = .main,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> ComputerUseDaemonLaunch {
        let hostBundleID = bundle.bundleIdentifier ?? "dev.ottam.Ottam"
        let home = OttamPaths.home(environment: environment)
        return ComputerUseDaemonLaunch(
            executableURL: executableURL(bundle: bundle),
            socketPath: ComputerUseSocketPath.path(home: home),
            hostBundleID: hostBundleID,
            environment: childEnvironment(from: environment, hostBundleID: hostBundleID, home: home),
            showAgentCursor: showAgentCursor
        )
    }

    /// The bundled driver beside the app executable, like `ottam-core`.
    static func executableURL(bundle: Bundle) -> URL {
        bundle.url(forAuxiliaryExecutable: "cua-driver")
            ?? bundle.bundleURL.appendingPathComponent("Contents/MacOS/cua-driver")
    }

    /// Upstream's embedded host passes only an allowlist of the host's
    /// environment, then the embedded sentinels; nothing else of the app's
    /// (its `OTTAM_*` settings) reaches the driver. The driver's own update
    /// check and usage telemetry stay off: Ottam pins the driver, and the
    /// daemon runs as Ottam. The browser it launches for agents keeps its
    /// profile in Ottam's home (`docs/architecture/README.md`).
    static func childEnvironment(from environment: [String: String], hostBundleID: String, home: URL) -> [String: String] {
        let allowed: Set<String> = ["PATH", "HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "LANG"]
        var child = environment.filter { allowed.contains($0.key) || $0.key.hasPrefix("LC_") }
        child["CUA_DRIVER_EMBEDDED"] = "1"
        child["CUA_DRIVER_HOST_BUNDLE_ID"] = hostBundleID
        child["CUA_DRIVER_RS_UPDATE_CHECK"] = "false"
        child["CUA_DRIVER_RS_TELEMETRY_ENABLED"] = "false"
        child["CUA_DRIVER_BROWSER_PROFILE_ROOT"] = browserProfileRoot(home: home).path
        return child
    }

    /// Where the driver keeps the browser profile agents use.
    static func browserProfileRoot(home: URL) -> URL {
        home.appendingPathComponent("browser-profiles", isDirectory: true)
    }
}
