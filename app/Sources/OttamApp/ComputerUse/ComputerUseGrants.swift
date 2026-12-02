import ApplicationServices
import CoreGraphics
import OttamBackendClient

/// Ottam's two macOS grants for computer use. The daemon runs on them because
/// the app spawns it (`docs/architecture/README.md`, Privacy Permissions), so
/// the app checks and asks for them itself; the driver never prompts.
protocol ComputerUseGrantChecking {
    /// Never prompts.
    func check() -> ComputerUseGrants
    /// Shows the system prompt for each grant `current` lacks. macOS shows the
    /// Screen Recording one only once; after that only System Settings grants it.
    func requestMissing(_ current: ComputerUseGrants)
}

struct SystemComputerUseGrants: ComputerUseGrantChecking {
    func check() -> ComputerUseGrants {
        ComputerUseGrants(
            accessibility: AXIsProcessTrusted() ? .granted : .notGranted,
            screenRecording: CGPreflightScreenCaptureAccess() ? .granted : .notGranted
        )
    }

    func requestMissing(_ current: ComputerUseGrants) {
        if current.accessibility != .granted {
            // `kAXTrustedCheckOptionPrompt`'s value; the global is not
            // concurrency-safe to read.
            _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
        }
        if current.screenRecording != .granted {
            _ = CGRequestScreenCaptureAccess()
        }
    }
}

extension ComputerUseGrants {
    var allGranted: Bool { accessibility == .granted && screenRecording == .granted }
}
