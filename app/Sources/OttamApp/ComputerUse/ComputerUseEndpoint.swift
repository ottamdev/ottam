import Darwin
import Foundation

/// What the daemon answers to `{"method":"metadata"}` on its socket.
struct ComputerUseDaemonMetadata: Decodable, Equatable {
    var driverVersion: String
    var pid: Int32
    var embedded: Bool
    var hostBundleID: String?

    enum CodingKeys: String, CodingKey {
        case driverVersion = "driver_version"
        case pid
        case embedded
        case hostBundleID = "host_bundle_id"
    }
}

/// The daemon's socket path. An embedded daemon never unlinks a stale socket,
/// because the host owns the path, so the app prepares it the way upstream's
/// own embedded host does (`prepare_endpoint` in `cua-driver-sdk`).
enum ComputerUseEndpoint {
    /// Removes a dead socket; refuses a live one or anything that is not a socket.
    static func prepare(_ path: String) throws {
        try ComputerUseSocketPath.prepareDirectory(for: path)
        var info = stat()
        guard lstat(path, &info) == 0 else {
            if errno == ENOENT { return }
            throw ComputerUseDaemonError.endpoint("cannot inspect \(path): \(String(cString: strerror(errno)))")
        }
        guard info.st_mode & S_IFMT == S_IFSOCK else {
            throw ComputerUseDaemonError.endpoint("refusing to replace \(path): it is not a socket")
        }
        switch probe(path) {
        case .accepting:
            throw ComputerUseDaemonError.endpoint("another daemon is accepting connections at \(path)")
        case .unknown(let reason):
            throw ComputerUseDaemonError.endpoint("cannot tell whether \(path) is live: \(reason)")
        case .refused:
            break
        }
        guard unlink(path) == 0 || errno == ENOENT else {
            throw ComputerUseDaemonError.endpoint("cannot remove stale socket \(path): \(String(cString: strerror(errno)))")
        }
    }

    /// After the daemon exits: removes its socket only when connecting to it
    /// is refused outright.
    static func removeIfDead(_ path: String) {
        var info = stat()
        guard lstat(path, &info) == 0, info.st_mode & S_IFMT == S_IFSOCK, probe(path) == .refused else { return }
        unlink(path)
    }

    static func socketExists(_ path: String) -> Bool {
        var info = stat()
        return lstat(path, &info) == 0 && info.st_mode & S_IFMT == S_IFSOCK
    }

    enum Probe: Equatable {
        case accepting
        /// Nothing listens: the socket is safe to remove.
        case refused
        /// Any other failure, such as running out of descriptors, proves nothing.
        case unknown(String)
    }

    static func probe(_ path: String) -> Probe {
        do {
            let fd = try connect(path, timeout: .milliseconds(500))
            close(fd)
            return .accepting
        } catch let error as ConnectError {
            return error.isRefused ? .refused : .unknown(error.description)
        } catch {
            return .unknown(String(describing: error))
        }
    }

    static func requestMetadata(_ path: String, timeout: TimeInterval = 2) throws -> ComputerUseDaemonMetadata {
        try requestMetadata(path, deadline: .now + .seconds(timeout))
    }

    static func requestMetadata(_ path: String, deadline: ContinuousClock.Instant) throws -> ComputerUseDaemonMetadata {
        struct Reply: Decodable {
            var ok: Bool
            var result: ComputerUseDaemonMetadata?
            var error: String?
        }
        let reply = try JSONDecoder().decode(Reply.self, from: exchange(path, #"{"method":"metadata"}"#, deadline: deadline))
        guard reply.ok, let metadata = reply.result else {
            throw ComputerUseDaemonError.notReady(reply.error ?? "metadata refused")
        }
        return metadata
    }

    /// The daemon's own reading of Ottam's Screen Recording grant. It stays
    /// current while the daemon runs, where the app's in-process answer goes
    /// stale.
    static func requestScreenRecordingGrant(_ path: String, deadline: ContinuousClock.Instant) throws -> Bool {
        struct Reply: Decodable {
            struct Result: Decodable {
                struct Permissions: Decodable {
                    var screenRecording: Bool
                    enum CodingKeys: String, CodingKey { case screenRecording = "screen_recording" }
                }
                var structuredContent: Permissions
            }
            var ok: Bool
            var result: Result?
            var error: String?
        }
        let request = #"{"method":"call","name":"check_permissions","args":{}}"#
        let reply = try JSONDecoder().decode(Reply.self, from: exchange(path, request, deadline: deadline))
        guard reply.ok, let result = reply.result else {
            throw ComputerUseDaemonError.endpoint(reply.error ?? "check_permissions refused")
        }
        return result.structuredContent.screenRecording
    }

    /// One line out, one line back, all before `deadline`. A refused connect
    /// is `notReady`: the daemon creates its socket a moment before it listens.
    private static func exchange(_ path: String, _ requestLine: String, deadline: ContinuousClock.Instant) throws -> Data {
        // Socket timeouts restart with every call, and a reply may come in
        // chunks, so each step gets only what is left of the one deadline.
        func remaining() throws -> Duration {
            let left = deadline - .now
            guard left > .zero else { throw ComputerUseDaemonError.notReady("metadata exchange timed out") }
            return left
        }
        let fd: Int32
        do {
            fd = try connect(path, timeout: remaining())
        } catch let error as ConnectError {
            throw error.isRefused
                ? ComputerUseDaemonError.notReady(error.description)
                : ComputerUseDaemonError.endpoint(error.description)
        }
        defer { close(fd) }
        setTimeout(fd, SO_SNDTIMEO, try remaining())
        let request = Array(requestLine.utf8) + [0x0A]
        let written = request.withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
        guard written == request.count else {
            throw ComputerUseDaemonError.notReady("daemon request write failed")
        }
        var line = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while !line.contains(0x0A) {
            setTimeout(fd, SO_RCVTIMEO, try remaining())
            let count = read(fd, &buffer, buffer.count)
            guard count > 0 else { throw ComputerUseDaemonError.notReady("daemon reply read failed") }
            line.append(contentsOf: buffer[0..<count])
            guard line.count < 1 << 20 else { throw ComputerUseDaemonError.notReady("daemon reply too long") }
        }
        return Data(line.prefix { $0 != 0x0A })
    }

    /// A failed connect, keeping its errno so callers can tell a refusal from
    /// anything else.
    struct ConnectError: Error, CustomStringConvertible {
        var path: String
        var code: Int32
        var description: String { "connect to \(path): \(String(cString: strerror(code)))" }
        /// Nothing listening, or the path is already gone.
        var isRefused: Bool { code == ECONNREFUSED || code == ENOENT }
    }

    private static func setTimeout(_ fd: Int32, _ option: Int32, _ duration: Duration) {
        var interval = socketTimeout(duration)
        setsockopt(fd, SOL_SOCKET, option, &interval, socklen_t(MemoryLayout<timeval>.size))
    }

    /// A zero `timeval` means no timeout at all, so a positive duration under
    /// a microsecond rounds up to one instead of truncating to zero.
    static func socketTimeout(_ duration: Duration) -> timeval {
        let (seconds, attoseconds) = duration.components
        let micros = Int32(attoseconds / 1_000_000_000_000)
        if seconds == 0, micros == 0, duration > .zero { return timeval(tv_sec: 0, tv_usec: 1) }
        return timeval(tv_sec: Int(seconds), tv_usec: micros)
    }

    private static func connect(_ path: String, timeout: Duration) throws -> Int32 {
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        let capacity = MemoryLayout.size(ofValue: address.sun_path)
        guard bytes.count < capacity else { throw ComputerUseDaemonError.endpoint("socket path too long: \(path)") }
        withUnsafeMutableBytes(of: &address.sun_path) { raw in
            raw.copyBytes(from: bytes)
            raw[bytes.count] = 0
        }
        address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw ConnectError(path: path, code: errno) }
        var nosigpipe: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &nosigpipe, socklen_t(MemoryLayout<Int32>.size))
        setTimeout(fd, SO_RCVTIMEO, timeout)
        setTimeout(fd, SO_SNDTIMEO, timeout)
        let result = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard result == 0 else {
            let code = errno
            close(fd)
            throw ConnectError(path: path, code: code)
        }
        return fd
    }
}
