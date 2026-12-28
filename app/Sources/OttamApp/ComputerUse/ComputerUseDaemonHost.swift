import Darwin
import Foundation
import OttamBackendClient
import OttamLocalCore

/// The process side of `ComputerUseDaemon`, a seam so its state machine can be
/// tested without a driver. The blocking calls run off the main actor.
protocol ComputerUseDaemonHost: Sendable {
    func prepareEndpoint(_ path: String) throws
    func spawn(
        _ launch: ComputerUseDaemonLaunch,
        onExit: @escaping @Sendable (ComputerUseDaemonExit) -> Void
    ) throws -> any ComputerUseDaemonProcess
    func waitUntilReady(_ launch: ComputerUseDaemonLaunch, pid: Int32) async throws -> ComputerUseDaemonMetadata
    func screenRecordingGranted(socket: String) async throws -> Bool
    func removeEndpoint(_ path: String)
    func sleep(seconds: Double) async throws
}

protocol ComputerUseDaemonProcess: AnyObject, Sendable {
    var pid: Int32 { get }
    /// Closes the write end of the daemon's stdin; it exits on that EOF.
    func closeLiveness()
    func forceKill()
    func waitForExit(timeout: Double) async -> Bool
    func waitForExitBlocking(timeout: Double) -> Bool
}

struct ProcessComputerUseDaemonHost: ComputerUseDaemonHost {
    var readyTimeout: Double = 10

    func prepareEndpoint(_ path: String) throws {
        try ComputerUseEndpoint.prepare(path)
    }

    func spawn(
        _ launch: ComputerUseDaemonLaunch,
        onExit: @escaping @Sendable (ComputerUseDaemonExit) -> Void
    ) throws -> any ComputerUseDaemonProcess {
        try LiveComputerUseDaemonProcess(launch: launch, stderr: Self.stderrLog(), onExit: onExit)
    }

    /// Socket first, then the `metadata` handshake, which proves the endpoint
    /// is this daemon in embedded mode for this app.
    func waitUntilReady(_ launch: ComputerUseDaemonLaunch, pid: Int32) async throws -> ComputerUseDaemonMetadata {
        let deadline = ContinuousClock.now + .seconds(readyTimeout)
        var lastError = "no socket at \(launch.socketPath)"
        while ContinuousClock.now < deadline {
            try Task.checkCancellation()
            guard kill(pid, 0) == 0 else { throw ComputerUseDaemonError.notReady("it exited during startup") }
            if ComputerUseEndpoint.socketExists(launch.socketPath) {
                do {
                    let path = launch.socketPath
                    // Absolute, so the detached task's scheduling counts too.
                    let exchangeDeadline = min(deadline, .now + .seconds(2))
                    let metadata = try await Task.detached {
                        try ComputerUseEndpoint.requestMetadata(path, deadline: exchangeDeadline)
                    }.value
                    guard metadata.pid == pid else {
                        throw ComputerUseDaemonError.endpoint("socket answers for pid \(metadata.pid), not \(pid)")
                    }
                    guard metadata.embedded, metadata.hostBundleID == launch.hostBundleID else {
                        throw ComputerUseDaemonError.endpoint("daemon is not embedded for \(launch.hostBundleID)")
                    }
                    return metadata
                } catch let error as ComputerUseDaemonError {
                    if case .endpoint = error { throw error }
                    lastError = error.description
                }
            }
            try await Task.sleep(for: .milliseconds(50))
        }
        throw ComputerUseDaemonError.notReady(lastError)
    }

    func screenRecordingGranted(socket: String) async throws -> Bool {
        let deadline = ContinuousClock.now + .seconds(2)
        return try await Task.detached {
            try ComputerUseEndpoint.requestScreenRecordingGrant(socket, deadline: deadline)
        }.value
    }

    func removeEndpoint(_ path: String) {
        ComputerUseEndpoint.removeIfDead(path)
    }

    func sleep(seconds: Double) async throws {
        try await Task.sleep(for: .seconds(seconds))
    }

    /// One 0600 file beside core's logs, appended across launches and started
    /// afresh once it passes a few megabytes.
    private static func stderrLog() -> FileHandle? {
        let url = OttamPaths.logsDirectory().appendingPathComponent("cua-driver.stderr.log")
        try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let flags = O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC
        let fd = open(url.path, flags, 0o600)
        guard fd >= 0 else { return nil }
        var info = stat()
        if fstat(fd, &info) == 0, info.st_size > 4 << 20 { ftruncate(fd, 0) }
        return FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    }
}

final class LiveComputerUseDaemonProcess: ComputerUseDaemonProcess, @unchecked Sendable {
    let pid: Int32
    private let process: Process
    private let liveness: Pipe
    private let exit = ExitFlag()

    private final class ExitFlag: @unchecked Sendable {
        private let lock = NSLock()
        private var exited = false
        var value: Bool { lock.withLock { exited } }
        func set() { lock.withLock { exited = true } }
    }

    init(
        launch: ComputerUseDaemonLaunch,
        stderr: FileHandle?,
        onExit: @escaping @Sendable (ComputerUseDaemonExit) -> Void
    ) throws {
        guard FileManager.default.isExecutableFile(atPath: launch.executableURL.path) else {
            throw ComputerUseDaemonError.missingExecutable(launch.executableURL.path)
        }
        let process = Process()
        process.executableURL = launch.executableURL
        process.arguments = launch.arguments
        process.environment = launch.environment
        let liveness = Pipe()
        // A write end inherited by any other child would keep the daemon
        // alive after the app dies, so it never crosses an exec.
        _ = fcntl(liveness.fileHandleForWriting.fileDescriptor, F_SETFD, FD_CLOEXEC)
        process.standardInput = liveness
        process.standardOutput = FileHandle.nullDevice
        process.standardError = stderr ?? FileHandle.nullDevice
        self.process = process
        self.liveness = liveness
        let exit = self.exit
        process.terminationHandler = { finished in
            exit.set()
            let status = finished.terminationStatus
            onExit(finished.terminationReason == .uncaughtSignal ? .signal(status) : .status(status))
        }
        try process.run()
        pid = process.processIdentifier
    }

    func closeLiveness() {
        try? liveness.fileHandleForWriting.close()
    }

    /// A reaped daemon's pid may already belong to another process.
    func forceKill() {
        guard !hasExited, process.isRunning else { return }
        kill(pid, SIGKILL)
    }

    func waitForExit(timeout: Double) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(timeout)
        while ContinuousClock.now < deadline {
            if hasExited { return true }
            try? await Task.sleep(for: .milliseconds(20))
        }
        return hasExited
    }

    /// For quit, which holds the main actor: polls the pid, never a hop.
    func waitForExitBlocking(timeout: Double) -> Bool {
        let deadline = ContinuousClock.now + .seconds(timeout)
        while ContinuousClock.now < deadline {
            if hasExited { return true }
            var status: Int32 = 0
            let result = waitpid(pid, &status, WNOHANG)
            if result == pid || (result == -1 && errno == ECHILD) { return true }
            usleep(20_000)
        }
        return false
    }

    private var hasExited: Bool { exit.value }
}
