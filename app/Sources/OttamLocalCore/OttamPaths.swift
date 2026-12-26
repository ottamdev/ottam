import Foundation

/// Where Ottam keeps state and logs: `OTTAM_HOME` (default
/// `~/.ottam`) and `OTTAM_LOG_DIR` (default `<home>/logs`), the same
/// resolution core uses.
public enum OttamPaths {
    public static func home(environment: [String: String] = ProcessInfo.processInfo.environment) -> URL {
        if let configured = nonEmpty(environment["OTTAM_HOME"]) {
            return URL(fileURLWithPath: configured).standardizedFileURL
        }
        return FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".ottam")
            .standardizedFileURL
    }

    public static func logsDirectory(environment: [String: String] = ProcessInfo.processInfo.environment) -> URL {
        if let configured = nonEmpty(environment["OTTAM_LOG_DIR"]) {
            return URL(fileURLWithPath: configured).standardizedFileURL
        }
        return home(environment: environment).appendingPathComponent("logs").standardizedFileURL
    }

    /// Bundle identifier prefix of `scripts/run-app.sh` isolated instances.
    public static let isolatedDevBundlePrefix = "dev.ottam.Ottam.dev."

    /// True when an isolated dev instance started without its own home, so
    /// `home()` would fall back to the real `~/.ottam`. That instance must
    /// refuse to run rather than adopt it.
    public static func isolatedHomeIsMissing(
        bundleIdentifier: String?,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> Bool {
        guard let bundleIdentifier, bundleIdentifier.hasPrefix(isolatedDevBundlePrefix) else {
            return false
        }
        return nonEmpty(environment["OTTAM_HOME"]) == nil
    }

    private static func nonEmpty(_ value: String?) -> String? {
        guard let trimmed = value?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty else {
            return nil
        }
        return trimmed
    }
}
