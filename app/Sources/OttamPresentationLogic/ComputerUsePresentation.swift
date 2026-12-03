import OttamBackendClient

/// Computer use's status as Settings shows it. A ready daemon reads Ready
/// only once both grants are in; until then calls would fail.
public struct ComputerUseStatusPresentation: Equatable, Sendable {
    public typealias Tone = McpServerStatePresentation.Tone

    public let text: String
    public let tone: Tone
    /// What went wrong, as the app reported it.
    public let detail: String?
    /// Whether a fresh round of daemon restarts can help.
    public let canRetry: Bool

    public init(state: ComputerUseState) {
        detail = state.daemon == .failed ? state.failure : nil
        canRetry = state.daemon == .failed
        (text, tone) = switch state.daemon {
        // The switch is on but no daemon has reported yet.
        case .off: state.enabled ? ("Not running", .idle) : ("Off", .idle)
        case .unavailable: ("Unavailable", .problem)
        case .starting: ("Starting", .busy)
        case .failed: ("Failed", .problem)
        case .ready:
            if state.grants.allGranted {
                ("Ready", .good)
            } else if state.grants.anyUnknown {
                ("Checking permissions", .busy)
            } else {
                ("Needs permissions", .problem)
            }
        }
    }
}

public extension ComputerUseGrants {
    var allGranted: Bool { accessibility == .granted && screenRecording == .granted }
    var anyUnknown: Bool { accessibility == .unknown || screenRecording == .unknown }
}

public extension ComputerUseGrant {
    var displayText: String {
        switch self {
        case .granted: "Granted"
        case .notGranted: "Not granted"
        case .unknown: "Checking…"
        }
    }
}
