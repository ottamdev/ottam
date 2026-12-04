import ApplicationServices
import CoreGraphics
import OttamBackendClient
import ScreenCaptureKit

/// Ottam's two macOS grants for computer use. The daemon runs on them because
/// the app spawns it (`docs/architecture/README.md`, Privacy Permissions), so
/// the app checks and asks for them itself; the driver never prompts.
protocol ComputerUseGrantChecking {
    /// Never prompts.
    func check() -> ComputerUseGrants
    /// Shows the system prompt for one grant. macOS drops a request made while
    /// another's prompt is up, without listing the app in System Settings, so
    /// ask for the next only once the first is granted. It shows the Screen
    /// Recording prompt only once; after that only System Settings grants it.
    func request(_ grant: ComputerUseGrantRequest)
}

enum ComputerUseGrantRequest {
    case accessibility
    case screenRecording
}

struct SystemComputerUseGrants: ComputerUseGrantChecking {
    func check() -> ComputerUseGrants {
        ComputerUseGrants(
            accessibility: AXIsProcessTrusted() ? .granted : .notGranted,
            screenRecording: CGPreflightScreenCaptureAccess() ? .granted : .notGranted
        )
    }

    func request(_ grant: ComputerUseGrantRequest) {
        switch grant {
        case .accessibility:
            // `kAXTrustedCheckOptionPrompt`'s value; the global is not
            // concurrency-safe to read.
            _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
        case .screenRecording:
            _ = CGRequestScreenCaptureAccess()
            // On macOS 26 an app is listed under Screen & System Audio
            // Recording only after a real ScreenCaptureKit attempt; the
            // request above alone leaves nothing to turn on.
            Task.detached {
                _ = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
            }
        }
    }
}
