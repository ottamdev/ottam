import Darwin
import Foundation
import OttamBackendClient
import Testing
@testable import OttamApp

// MARK: - Socket path

@Suite("ComputerUse socket path")
struct ComputerUseSocketPathTests {
    @Test("a short home keeps the socket beside it")
    func shortHome() {
        let home = URL(fileURLWithPath: "/Users/someone/.ottam")
        #expect(ComputerUseSocketPath.path(home: home) == "/Users/someone/.ottam/computer-use.sock")
    }

    @Test("a long home uses core's short path, hash included")
    func longHome() {
        // Same vector as `long_homes_use_a_short_path` in core's attach.rs.
        #expect(
            ComputerUseSocketPath.shortPath(canonicalHome: "/a/deep/ottam/home", uid: 501)
                == "/tmp/ottam-501/792a758c0955099a-computer-use.sock"
        )
        let home = URL(fileURLWithPath: "/nonexistent/" + String(repeating: "d", count: 120))
        let path = ComputerUseSocketPath.path(home: home)
        #expect(path.utf8.count <= ComputerUseSocketPath.maxBytes)
        #expect(path != ComputerUseSocketPath.path(home: home.appendingPathComponent("other")))
        #expect(ComputerUseSocketPath.isShortPath(path))
    }

    @Test("a home the user chose under /tmp/ottam- keeps its permissions")
    func chosenTmpHome() throws {
        let home = "/tmp/ottam-cu-home-\(UUID().uuidString.prefix(8))"
        #expect(mkdir(home, 0o755) == 0)
        defer { rmdir(home) }
        let path = ComputerUseSocketPath.path(home: URL(fileURLWithPath: home))
        #expect(path == "\(home)/computer-use.sock")
        #expect(!ComputerUseSocketPath.isShortPath(path))
        try ComputerUseSocketPath.prepareDirectory(for: path)
        var info = stat()
        #expect(lstat(home, &info) == 0 && info.st_mode & 0o777 == 0o755)
    }
}

// MARK: - Launch

@Suite("ComputerUse launch")
struct ComputerUseLaunchTests {
    @Test("the daemon is embedded, tied to stdin, and named for this app")
    func arguments() {
        let launch = ComputerUseDaemonLaunch(
            executableURL: URL(fileURLWithPath: "/App.app/Contents/MacOS/cua-driver"),
            socketPath: "/tmp/cu.sock",
            hostBundleID: "dev.ottam.Ottam.dev.w1",
            environment: [:]
        )
        #expect(launch.arguments == [
            "serve", "--embedded", "--parent-liveness-stdio", "--no-permissions-gate",
            "--socket", "/tmp/cu.sock",
            "--host-bundle-id", "dev.ottam.Ottam.dev.w1",
            "--permission-mode", "standard",
        ])
        var hidden = launch
        hidden.showAgentCursor = false
        #expect(hidden.arguments == launch.arguments + ["--no-overlay"])
    }

    @Test("only the allowlisted environment reaches the driver")
    func environment() {
        let child = ComputerUseDaemonLaunch.childEnvironment(
            from: [
                "PATH": "/usr/bin", "HOME": "/Users/a", "LC_ALL": "en_US.UTF-8",
                "OTTAM_HOME": "/x", "OTTAM_DEV_COMPUTER_USE": "1", "SECRET_TOKEN": "t",
            ],
            hostBundleID: "dev.ottam.Ottam"
        )
        #expect(child == [
            "PATH": "/usr/bin", "HOME": "/Users/a", "LC_ALL": "en_US.UTF-8",
            "CUA_DRIVER_EMBEDDED": "1",
            "CUA_DRIVER_HOST_BUNDLE_ID": "dev.ottam.Ottam",
            "CUA_DRIVER_RS_UPDATE_CHECK": "false",
            "CUA_DRIVER_RS_TELEMETRY_ENABLED": "false",
        ])
    }

    @Test("the dev flag needs its exact value and no UI-test mode")
    func devFlag() {
        #expect(DevComputerUse.isRequested(environment: ["OTTAM_DEV_COMPUTER_USE": "1"]))
        #expect(!DevComputerUse.isRequested(environment: ["OTTAM_DEV_COMPUTER_USE": "true"]))
        #expect(!DevComputerUse.isRequested(environment: [
            "OTTAM_DEV_COMPUTER_USE": "1", "OTTAM_UI_TEST_MODE": "1",
        ]))
    }
}

// MARK: - Endpoint

@Suite("ComputerUse endpoint")
struct ComputerUseEndpointTests {
    @Test("a missing path is ready, a dead socket is removed")
    func deadSocket() throws {
        let path = Self.shortSocketPath()
        try ComputerUseEndpoint.prepare(path)
        let fd = try Self.listen(path)
        close(fd)  // the socket file outlives its listener
        #expect(ComputerUseEndpoint.socketExists(path))
        try ComputerUseEndpoint.prepare(path)
        #expect(!ComputerUseEndpoint.socketExists(path))
    }

    @Test("a live socket and a plain file are refused")
    func refusals() throws {
        let path = Self.shortSocketPath()
        let fd = try Self.listen(path)
        defer { close(fd); unlink(path) }
        #expect(throws: ComputerUseDaemonError.self) { try ComputerUseEndpoint.prepare(path) }
        let file = Self.shortSocketPath()
        FileManager.default.createFile(atPath: file, contents: Data())
        defer { unlink(file) }
        #expect(throws: ComputerUseDaemonError.self) { try ComputerUseEndpoint.prepare(file) }
    }

    @Test("metadata is one line out and one line back")
    func metadata() throws {
        let path = Self.shortSocketPath()
        let fd = try Self.listen(path)
        defer { close(fd); unlink(path) }
        let server = Thread {
            let client = accept(fd, nil, nil)
            guard client >= 0 else { return }
            defer { close(client) }
            var interval = timeval(tv_sec: 2, tv_usec: 0)
            setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &interval, socklen_t(MemoryLayout<timeval>.size))
            var request = [UInt8]()
            var byte: UInt8 = 0
            while request.last != 0x0A, request.count < 256, read(client, &byte, 1) == 1 {
                request.append(byte)
            }
            guard String(decoding: request, as: UTF8.self) == #"{"method":"metadata"}"# + "\n" else { return }
            let reply = #"{"ok":true,"result":{"driver_version":"0.70.7","pid":42,"embedded":true,"host_bundle_id":"dev.ottam.Ottam","contract_version":"0.9.0"}}"# + "\n"
            _ = reply.withCString { write(client, $0, strlen($0)) }
        }
        server.start()
        let metadata = try ComputerUseEndpoint.requestMetadata(path)
        #expect(metadata == ComputerUseDaemonMetadata(
            driverVersion: "0.70.7", pid: 42, embedded: true, hostBundleID: "dev.ottam.Ottam"
        ))
    }

    @Test("the daemon's Screen Recording reading comes from check_permissions' structured result")
    func screenRecordingProbe() throws {
        let path = Self.shortSocketPath()
        let fd = try Self.listen(path)
        defer { close(fd); unlink(path) }
        let server = Thread {
            let client = accept(fd, nil, nil)
            guard client >= 0 else { return }
            defer { close(client) }
            var interval = timeval(tv_sec: 2, tv_usec: 0)
            setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &interval, socklen_t(MemoryLayout<timeval>.size))
            var request = [UInt8]()
            var byte: UInt8 = 0
            while request.last != 0x0A, request.count < 256, read(client, &byte, 1) == 1 {
                request.append(byte)
            }
            let expected = #"{"method":"call","name":"check_permissions","args":{}}"# + "\n"
            guard String(decoding: request, as: UTF8.self) == expected else { return }
            let reply = #"{"ok":true,"result":{"content":[{"type":"text","text":"✅ Screen Recording: granted."}],"structuredContent":{"accessibility":false,"screen_recording":true,"source":{"embedded":true}}}}"# + "\n"
            _ = reply.withCString { write(client, $0, strlen($0)) }
        }
        server.start()
        #expect(try ComputerUseEndpoint.requestScreenRecordingGrant(path, deadline: .now + .seconds(2)))
    }

    @Test("a sliver of deadline never becomes the zero timeval that means forever")
    func socketTimeoutRounding() {
        let sliver = ComputerUseEndpoint.socketTimeout(.nanoseconds(500))
        #expect(sliver.tv_sec == 0 && sliver.tv_usec == 1)
        let plain = ComputerUseEndpoint.socketTimeout(.milliseconds(1500))
        #expect(plain.tv_sec == 1 && plain.tv_usec == 500_000)
    }

    @Test("a reply that trickles in never outlasts the one deadline")
    func slowChunks() throws {
        let path = Self.shortSocketPath()
        let fd = try Self.listen(path)
        defer { close(fd); unlink(path) }
        let server = Thread {
            let client = accept(fd, nil, nil)
            guard client >= 0 else { return }
            defer { close(client) }
            var nosigpipe: Int32 = 1
            setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &nosigpipe, socklen_t(MemoryLayout<Int32>.size))
            // Each byte lands well inside one read's timeout; no newline ever comes.
            for _ in 0..<40 {
                var byte: UInt8 = 0x20
                guard write(client, &byte, 1) == 1 else { return }
                usleep(100_000)
            }
        }
        server.start()
        let start = ContinuousClock.now
        #expect {
            try ComputerUseEndpoint.requestMetadata(path, timeout: 0.4)
        } throws: { error in
            guard case .notReady = error as? ComputerUseDaemonError else { return false }
            return true
        }
        #expect(ContinuousClock.now - start < .seconds(2))
    }

    @Test("a socket bound but not yet listening is not ready, not an error")
    func refusedIsNotReady() throws {
        let path = Self.shortSocketPath()
        let fd = try Self.listen(path, listening: false)
        defer { close(fd); unlink(path) }
        #expect(ComputerUseEndpoint.probe(path) == .refused)
        #expect {
            try ComputerUseEndpoint.requestMetadata(path)
        } throws: { error in
            guard case .notReady = error as? ComputerUseDaemonError else { return false }
            return true
        }
    }

    static func shortSocketPath() -> String {
        "/tmp/ottam-cu-test-\(UUID().uuidString.prefix(8)).sock"
    }

    static func listen(_ path: String, listening: Bool = true) throws -> Int32 {
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &address.sun_path) { raw in
            let bytes = Array(path.utf8)
            raw.copyBytes(from: bytes)
            raw[bytes.count] = 0
        }
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard bound == 0, !listening || Darwin.listen(fd, 4) == 0 else {
            close(fd)
            throw ComputerUseDaemonError.endpoint("bind failed")
        }
        return fd
    }
}

// MARK: - Liveness pipe

@Suite("ComputerUse liveness pipe")
struct ComputerUseLivenessTests {
    /// Exits only once stdin reaches EOF, as `--parent-liveness-stdio` does.
    @Test("the daemon outlives nothing but its stdin")
    func exitsOnStdinEOF() async throws {
        let directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("cu-liveness-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let script = directory.appendingPathComponent("fake-driver")
        let marker = directory.appendingPathComponent("eof")
        try "#!/bin/sh\ncat > /dev/null\necho EOF > \"$MARKER\"\n".write(to: script, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)

        let exits = ExitLog()
        let process = try LiveComputerUseDaemonProcess(
            launch: ComputerUseDaemonLaunch(
                executableURL: script,
                socketPath: "/tmp/unused.sock",
                hostBundleID: "dev.test",
                environment: ["MARKER": marker.path, "PATH": "/usr/bin:/bin"]
            ),
            stderr: nil,
            onExit: { status in exits.append(status) }
        )
        #expect(await !process.waitForExit(timeout: 0.3))
        process.closeLiveness()
        #expect(await process.waitForExit(timeout: 5))
        #expect(FileManager.default.fileExists(atPath: marker.path))
        try await eventually { exits.values == [.status(0)] }
        // Reaped: nothing is left for a SIGKILL to reach.
        process.forceKill()
    }
}

// MARK: - State machine

@MainActor
@Suite("ComputerUse daemon")
struct ComputerUseDaemonTests {
    @Test("turning it on reports the socket once the daemon is ready")
    func startsAndReports() async throws {
        let rig = Rig()
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state == .running(.init(socket: Rig.socket, pid: 1, driverVersion: "0.70.7")) }
        try await eventually { await rig.reports.values == [nil, Rig.socket] }
        #expect(await rig.reports.reports.last?.driverVersion == "0.70.7")
        #expect(rig.host.prepared == [Rig.socket])
    }

    @Test("a crash clears core, backs off, and comes back")
    func crashRestarts() async throws {
        let rig = Rig()
        await rig.daemon.setEnabled(true)
        try await eventually { await rig.reports.values == [nil, Rig.socket] }
        rig.host.processes[0].crash()
        try await eventually { rig.host.processes.count == 2 && rig.daemon.state.isRunning }
        #expect(rig.host.delays == [1])
        try await eventually { await rig.reports.values == [nil, Rig.socket, nil, Rig.socket] }
        try await eventually { rig.host.removed == [Rig.socket] }
    }

    @Test("core hears why the daemon gave up, and that it is starting again")
    func failureIsReported() async throws {
        let rig = Rig()
        rig.host.readyError = ComputerUseDaemonError.notReady("no socket")
        await rig.daemon.setEnabled(true)
        try await eventually({
            await rig.reports.reports.last?.failure == "the daemon did not become ready: no socket"
        }, describe: rig.describe)
        rig.host.readyError = nil
        await rig.daemon.setEnabled(true)
        try await eventually { await rig.reports.values.last == Rig.socket }
        let afterRetry = await rig.reports.reports.last(where: { $0.socket == nil })
        #expect(afterRetry?.failure == nil)
    }

    @Test("restarting gives a fresh daemon and keeps it on")
    func restarts() async throws {
        let rig = Rig()
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        await rig.daemon.restart()
        try await eventually { rig.host.processes.count == 2 && rig.daemon.state.isRunning }
        #expect(rig.host.processes[0].livenessClosed)
        #expect(rig.daemon.isEnabled)
        #expect(rig.host.delays.isEmpty)
    }

    @Test("restarting while off starts nothing")
    func restartWhileOff() async throws {
        let rig = Rig()
        await rig.daemon.restart()
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.host.processes.isEmpty)
        #expect(rig.daemon.state == .off)
    }

    @Test("hiding the agent cursor relaunches without the overlay")
    func cursorToggleRelaunches() async throws {
        let rig = Rig()
        await rig.daemon.setShowAgentCursor(false)
        #expect(rig.host.processes.isEmpty)
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        #expect(rig.host.launches[0].arguments.last == "--no-overlay")
        await rig.daemon.setShowAgentCursor(true)
        try await eventually { rig.host.processes.count == 2 && rig.daemon.state.isRunning }
        #expect(!rig.host.launches[1].arguments.contains("--no-overlay"))
    }

    @Test("running out of restarts fails until turned on again")
    func givesUp() async throws {
        let rig = Rig()
        rig.host.readyError = ComputerUseDaemonError.notReady("no socket")
        await rig.daemon.setEnabled(true)
        try await eventually({
            if case .failed = rig.daemon.state { return true }
            return false
        }, describe: rig.describe)
        #expect(rig.host.delays == ComputerUseDaemon.restartDelays)
        #expect(rig.host.processes.count == ComputerUseDaemon.restartDelays.count + 1)
        let allKilled = rig.host.processes.allSatisfy { $0.killed }
        #expect(allKilled)
        #expect(await !rig.reports.values.contains(Rig.socket))

        rig.host.readyError = nil
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        #expect(rig.host.processes.count == ComputerUseDaemon.restartDelays.count + 2)
        try await eventually { await rig.reports.values.last == Rig.socket }
    }

    @Test("a signal death says so")
    func signalReason() async throws {
        let rig = Rig()
        await rig.daemon.setEnabled(true)
        for index in 0...ComputerUseDaemon.restartDelays.count {
            try await eventually { rig.host.processes.count == index + 1 && rig.daemon.state.isRunning }
            rig.host.processes[index].crash(.signal(11))
        }
        try await eventually { rig.daemon.state == .failed("the daemon was killed by signal 11") }
    }

    @Test("turning it on while a stop waits leaves the new daemon's socket alone")
    func onDuringStop() async throws {
        let rig = Rig()
        rig.host.stubborn = true
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        let first = rig.host.processes[0]
        first.holdWaits()
        let stopping = Task { await rig.daemon.setEnabled(false) }
        try await eventually { first.livenessClosed }
        await rig.daemon.setEnabled(true)
        // The new launch waits for the old daemon to exit and its socket to go.
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.host.processes.count == 1)
        #expect(rig.daemon.state == .starting)
        first.releaseWaits()
        await stopping.value
        try await eventually { rig.host.processes.count == 2 && rig.daemon.state.isRunning }
        #expect(first.killed)
        #expect(rig.host.events == ["prepare", "remove", "prepare"])
    }

    @Test("a daemon that outlives SIGKILL's grace still holds back the next launch")
    func slowKillHoldsLaunch() async throws {
        let rig = Rig()
        rig.host.stubborn = true
        rig.host.slowKill = true
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        let first = rig.host.processes[0]
        let stopping = Task { await rig.daemon.setEnabled(false) }
        try await eventually { first.killed }
        await rig.daemon.setEnabled(true)
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.host.processes.count == 1)
        #expect(rig.host.events == ["prepare"])
        first.finishExit()
        await stopping.value
        try await eventually { rig.host.processes.count == 2 && rig.daemon.state.isRunning }
        #expect(rig.host.events == ["prepare", "remove", "prepare"])
    }

    @Test("quit kills a daemon whose stop is still waiting out its grace")
    func quitDuringStop() async throws {
        let rig = Rig()
        rig.host.stubborn = true
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        let first = rig.host.processes[0]
        first.holdWaits()
        let stopping = Task { await rig.daemon.setEnabled(false) }
        try await eventually { first.livenessClosed }
        rig.daemon.stopForQuit()
        #expect(first.killed)
        first.releaseWaits()
        await stopping.value
    }

    @Test("a daemon that ran a while starts the count over")
    func healthyRunResets() async throws {
        let rig = Rig()
        await rig.daemon.setEnabled(true)
        for index in 0..<5 {
            try await eventually { rig.host.processes.count == index + 1 && rig.daemon.state.isRunning }
            rig.clock.advance(by: .seconds(61))
            rig.host.processes[index].crash()
        }
        try await eventually { rig.host.processes.count == 6 && rig.daemon.state.isRunning }
        #expect(rig.host.delays == [1, 1, 1, 1, 1])
    }

    @Test("turning it off closes the pipe, clears core, and never restarts")
    func stops() async throws {
        let rig = Rig()
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        try await eventually { await rig.reports.values == [nil, Rig.socket] }
        await rig.daemon.setEnabled(false)
        #expect(rig.daemon.state == .off)
        let process = rig.host.processes[0]
        #expect(process.livenessClosed && !process.killed)
        try await eventually { await rig.reports.values == [nil, Rig.socket, nil] }
        try await Task.sleep(for: .milliseconds(50))
        #expect(rig.host.processes.count == 1)
        #expect(rig.host.removed == [Rig.socket])
    }

    @Test("a daemon that ignores its closed pipe is killed")
    func stubbornDaemonIsKilled() async throws {
        let rig = Rig()
        rig.host.stubborn = true
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        await rig.daemon.setEnabled(false)
        #expect(rig.host.processes[0].killed)
    }

    @Test("quit stops the daemon without telling core")
    func quit() async throws {
        let rig = Rig()
        await rig.daemon.setEnabled(true)
        try await eventually { rig.daemon.state.isRunning }
        try await eventually { await rig.reports.values == [nil, Rig.socket] }
        rig.daemon.stopForQuit()
        #expect(rig.daemon.state == .off)
        #expect(rig.host.processes[0].livenessClosed)
        try await Task.sleep(for: .milliseconds(50))
        #expect(await rig.reports.values == [nil, Rig.socket])
        #expect(rig.host.processes.count == 1)
    }

    @Test("a core that comes up again is told, and a failed report is retried")
    func reporterResends() async throws {
        let reports = ReportLog(failingFirst: 1)
        let reporter = ComputerUseDaemonReporter(retryDelay: .milliseconds(5)) { report in
            try await reports.record(report)
        }
        reporter.setDaemon(socket: "/tmp/a.sock", driverVersion: "0.70.7", failure: nil)
        try await eventually { await reports.values == ["/tmp/a.sock"] }
        reporter.coreBecameReady()
        try await eventually { await reports.values == ["/tmp/a.sock", "/tmp/a.sock"] }
        let grants = ComputerUseGrants(accessibility: .granted, screenRecording: .notGranted)
        reporter.setGrants(grants)
        try await eventually { await reports.reports.count == 3 }
        #expect(await reports.reports.last == ComputerUseDaemonChangedParams(
            socket: "/tmp/a.sock", driverVersion: "0.70.7", grants: grants
        ))
    }
}

// MARK: - Fakes

private extension ComputerUseDaemon.State {
    var isRunning: Bool {
        if case .running = self { return true }
        return false
    }
}

extension ComputerUseDaemonTests {
    @MainActor
    final class Rig {
        static let socket = "/tmp/ottam-test/computer-use.sock"
        let host = FakeHost()
        let reports = ReportLog()
        let clock = FakeClock()
        let daemon: ComputerUseDaemon

        init() {
            let reports = self.reports
            let clock = self.clock
            daemon = ComputerUseDaemon(
                host: host,
                makeLaunch: { showAgentCursor in
                    ComputerUseDaemonLaunch(
                        executableURL: URL(fileURLWithPath: "/fake/cua-driver"),
                        socketPath: Rig.socket,
                        hostBundleID: "dev.test",
                        environment: [:],
                        showAgentCursor: showAgentCursor
                    )
                },
                reporter: ComputerUseDaemonReporter(retryDelay: .milliseconds(5)) { report in
                    try await reports.record(report)
                },
                now: { clock.now }
            )
        }

        /// What a failed wait saw last.
        func describe() async -> String {
            let reports = await reports.reports.map { "\($0.socket ?? "nil")/\($0.failure ?? "-")" }
            return "state \(daemon.state), processes \(host.processes.count), delays \(host.delays), "
                + "events \(host.events), reports \(reports)"
        }
    }
}

final class FakeClock: @unchecked Sendable {
    private let lock = NSLock()
    private var instant = ContinuousClock.now
    var now: ContinuousClock.Instant { lock.withLock { instant } }
    func advance(by duration: Duration) { lock.withLock { instant += duration } }
}

actor ReportLog {
    private(set) var reports: [ComputerUseDaemonChangedParams] = []
    private var failNext: Int

    init(failingFirst: Int = 0) {
        failNext = failingFirst
    }

    /// The socket of each report core was sent.
    var values: [String?] { reports.map(\.socket) }

    func record(_ report: ComputerUseDaemonChangedParams) throws {
        if failNext > 0 {
            failNext -= 1
            throw ComputerUseDaemonError.endpoint("core is busy")
        }
        reports.append(report)
    }
}

final class ExitLog: @unchecked Sendable {
    private let lock = NSLock()
    private var exits: [ComputerUseDaemonExit] = []
    var values: [ComputerUseDaemonExit] { lock.withLock { exits } }
    func append(_ exit: ComputerUseDaemonExit) { lock.withLock { exits.append(exit) } }
}

final class FakeHost: ComputerUseDaemonHost, @unchecked Sendable {
    private let lock = NSLock()
    private var _prepared: [String] = []
    private var _removed: [String] = []
    private var _delays: [Double] = []
    private var _processes: [FakeProcess] = []
    private var _launches: [ComputerUseDaemonLaunch] = []
    private var _readyError: ComputerUseDaemonError?
    private var _screenRecording: Bool?
    private var _stubborn = false
    private var _slowKill = false
    var readyError: ComputerUseDaemonError? {
        get { lock.withLock { _readyError } }
        set { lock.withLock { _readyError = newValue } }
    }
    /// The daemon's Screen Recording reading; nil fails the check.
    var screenRecording: Bool? {
        get { lock.withLock { _screenRecording } }
        set { lock.withLock { _screenRecording = newValue } }
    }
    var stubborn: Bool {
        get { lock.withLock { _stubborn } }
        set { lock.withLock { _stubborn = newValue } }
    }
    /// SIGKILL marks the process killed but it exits only on `finishExit`.
    var slowKill: Bool {
        get { lock.withLock { _slowKill } }
        set { lock.withLock { _slowKill = newValue } }
    }

    private var _events: [String] = []
    var prepared: [String] { lock.withLock { _prepared } }
    var removed: [String] { lock.withLock { _removed } }
    /// Endpoint calls in order: "prepare" and "remove".
    var events: [String] { lock.withLock { _events } }
    var delays: [Double] { lock.withLock { _delays } }
    var processes: [FakeProcess] { lock.withLock { _processes } }
    var launches: [ComputerUseDaemonLaunch] { lock.withLock { _launches } }

    func prepareEndpoint(_ path: String) throws {
        lock.withLock {
            _prepared.append(path)
            _events.append("prepare")
        }
    }

    func screenRecordingGranted(socket: String) async throws -> Bool {
        guard let screenRecording else { throw ComputerUseDaemonError.endpoint("no reading") }
        return screenRecording
    }

    func spawn(
        _ launch: ComputerUseDaemonLaunch,
        onExit: @escaping @Sendable (ComputerUseDaemonExit) -> Void
    ) throws -> any ComputerUseDaemonProcess {
        lock.withLock {
            let process = FakeProcess(
                pid: Int32(_processes.count + 1), stubborn: _stubborn, slowKill: _slowKill, onExit: onExit
            )
            _processes.append(process)
            _launches.append(launch)
            return process
        }
    }

    func waitUntilReady(_ launch: ComputerUseDaemonLaunch, pid: Int32) async throws -> ComputerUseDaemonMetadata {
        if let readyError { throw readyError }
        return ComputerUseDaemonMetadata(driverVersion: "0.70.7", pid: pid, embedded: true, hostBundleID: launch.hostBundleID)
    }

    func removeEndpoint(_ path: String) {
        lock.withLock {
            _removed.append(path)
            _events.append("remove")
        }
    }

    func sleep(seconds: Double) async throws {
        lock.withLock { _delays.append(seconds) }
    }
}

final class FakeProcess: ComputerUseDaemonProcess, @unchecked Sendable {
    let pid: Int32
    private let stubborn: Bool
    private let slowKill: Bool
    private let onExit: @Sendable (ComputerUseDaemonExit) -> Void
    private let lock = NSLock()
    private var exited = false
    private var held = false
    private var _livenessClosed = false
    private var _killed = false

    var livenessClosed: Bool { lock.withLock { _livenessClosed } }
    var killed: Bool { lock.withLock { _killed } }

    init(
        pid: Int32, stubborn: Bool, slowKill: Bool = false,
        onExit: @escaping @Sendable (ComputerUseDaemonExit) -> Void
    ) {
        self.pid = pid
        self.stubborn = stubborn
        self.slowKill = slowKill
        self.onExit = onExit
    }

    func crash(_ how: ComputerUseDaemonExit = .status(1)) { exit(how) }

    /// `waitForExit` then blocks until `releaseWaits`, as a slow exit would.
    func holdWaits() { lock.withLock { held = true } }
    func releaseWaits() { lock.withLock { held = false } }

    func closeLiveness() {
        lock.withLock { _livenessClosed = true }
        if !stubborn { exit(.status(0)) }
    }

    func forceKill() {
        lock.withLock { _killed = true }
        if !slowKill { exit(.signal(9)) }
    }

    func finishExit() { exit(.signal(9)) }

    func waitForExit(timeout: Double) async -> Bool {
        while lock.withLock({ held && !exited }) {
            try? await Task.sleep(for: .milliseconds(5))
        }
        // A wait that times out takes a moment, so a retry loop never spins.
        if !lock.withLock({ exited }) { try? await Task.sleep(for: .milliseconds(5)) }
        return lock.withLock { exited }
    }

    func waitForExitBlocking(timeout: Double) -> Bool {
        lock.withLock { exited }
    }

    private func exit(_ how: ComputerUseDaemonExit) {
        let first = lock.withLock { () -> Bool in
            defer { exited = true }
            return !exited
        }
        if first { onExit(how) }
    }
}

/// Polls `condition` until it holds. The deadline is generous: under the full
/// parallel suite the main actor and the cooperative pool are both contended.
/// A failure says how often the condition ran and the longest wait for it or
/// between checks, telling a starved poll from state that never changed;
/// `describe` adds the state it saw last.
func eventually(
    _ condition: @escaping () async -> Bool,
    describe: (() async -> String)? = nil,
    sourceLocation: SourceLocation = #_sourceLocation
) async throws {
    let start = ContinuousClock.now
    let deadline = start + .seconds(20)
    var checks = 0
    var slowestCheck = Duration.zero
    var longestGap = Duration.zero
    var lastCheck = start
    while ContinuousClock.now < deadline {
        let before = ContinuousClock.now
        longestGap = max(longestGap, before - lastCheck)
        let held = await condition()
        lastCheck = ContinuousClock.now
        slowestCheck = max(slowestCheck, lastCheck - before)
        checks += 1
        if held { return }
        try await Task.sleep(for: .milliseconds(5))
    }
    let state = await describe?() ?? ""
    // Throws, so a caller that indexes what it waited for never traps.
    try #require(
        Bool(false),
        "condition never held: \(checks) checks, slowest \(slowestCheck), longest gap \(longestGap); \(state)",
        sourceLocation: sourceLocation
    )
}
