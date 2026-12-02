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
        if isAccepting(path) {
            throw ComputerUseDaemonError.endpoint("another daemon is accepting connections at \(path)")
        }
        guard unlink(path) == 0 || errno == ENOENT else {
            throw ComputerUseDaemonError.endpoint("cannot remove stale socket \(path): \(String(cString: strerror(errno)))")
        }
    }

    /// After the daemon exits: removes its socket unless something else now
    /// accepts there.
    static func removeIfDead(_ path: String) {
        var info = stat()
        guard lstat(path, &info) == 0, info.st_mode & S_IFMT == S_IFSOCK, !isAccepting(path) else { return }
        unlink(path)
    }

    static func socketExists(_ path: String) -> Bool {
        var info = stat()
        return lstat(path, &info) == 0 && info.st_mode & S_IFMT == S_IFSOCK
    }

    static func isAccepting(_ path: String) -> Bool {
        guard let fd = try? connect(path, timeout: 0.5) else { return false }
        close(fd)
        return true
    }

    /// One line out, one line back, within `timeout`.
    static func requestMetadata(_ path: String, timeout: TimeInterval = 2) throws -> ComputerUseDaemonMetadata {
        let fd = try connect(path, timeout: timeout)
        defer { close(fd) }
        let request = Array(#"{"method":"metadata"}"#.utf8) + [0x0A]
        let written = request.withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
        guard written == request.count else {
            throw ComputerUseDaemonError.notReady("metadata write failed")
        }
        var line = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while !line.contains(0x0A) {
            let count = read(fd, &buffer, buffer.count)
            guard count > 0 else { throw ComputerUseDaemonError.notReady("metadata read failed") }
            line.append(contentsOf: buffer[0..<count])
            guard line.count < 1 << 20 else { throw ComputerUseDaemonError.notReady("metadata reply too long") }
        }
        struct Reply: Decodable {
            var ok: Bool
            var result: ComputerUseDaemonMetadata?
            var error: String?
        }
        let reply = try JSONDecoder().decode(Reply.self, from: line.prefix { $0 != 0x0A })
        guard reply.ok, let metadata = reply.result else {
            throw ComputerUseDaemonError.notReady(reply.error ?? "metadata refused")
        }
        return metadata
    }

    private static func connect(_ path: String, timeout: TimeInterval) throws -> Int32 {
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
        guard fd >= 0 else { throw ComputerUseDaemonError.endpoint("socket() failed") }
        var nosigpipe: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &nosigpipe, socklen_t(MemoryLayout<Int32>.size))
        var interval = timeval(tv_sec: Int(timeout), tv_usec: Int32((timeout - floor(timeout)) * 1_000_000))
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &interval, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &interval, socklen_t(MemoryLayout<timeval>.size))
        let result = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard result == 0 else {
            let reason = String(cString: strerror(errno))
            close(fd)
            throw ComputerUseDaemonError.endpoint("connect to \(path): \(reason)")
        }
        return fd
    }
}
