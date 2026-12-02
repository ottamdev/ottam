import Darwin
import Foundation

/// Where the computer-use daemon's socket lives for a home: beside it when the
/// path fits in `sun_path`, otherwise under a private `/tmp/ottam-<uid>`
/// directory keyed by the canonical home, so a deep home (a linked worktree's
/// isolated instance) still gets one. Mirrors core's `core.sock` rule in
/// `backend/crates/ottam-core/src/server/attach.rs`, test vector included.
enum ComputerUseSocketPath {
    static let fileName = "computer-use.sock"
    /// macOS caps `sun_path` at 104 bytes including the terminator.
    static let maxBytes = 103

    static func path(home: URL, uid: uid_t = getuid()) -> String {
        let direct = home.appendingPathComponent(fileName).path
        if direct.utf8.count <= maxBytes { return direct }
        return shortPath(canonicalHome: canonical(home.path), uid: uid)
    }

    static func shortPath(canonicalHome: String, uid: uid_t) -> String {
        // FNV-1a over the path's bytes, as core spells it out.
        var hash: UInt64 = 0xcbf2_9ce4_8422_2325
        for byte in canonicalHome.utf8 {
            hash = (hash ^ UInt64(byte)) &* 0x0000_0100_0000_01b3
        }
        return "\(shortDirectory(uid: uid))/\(String(format: "%016llx", hash))-\(fileName)"
    }

    static func shortDirectory(uid: uid_t) -> String { "/tmp/ottam-\(uid)" }

    /// Whether `socketPath` has the fallback's shape, not merely a `/tmp`
    /// prefix: a home the user chose there keeps its own permissions.
    static func isShortPath(_ socketPath: String, uid: uid_t = getuid()) -> Bool {
        let path = socketPath as NSString
        let name = path.lastPathComponent
        return path.deletingLastPathComponent == shortDirectory(uid: uid)
            && name != fileName && name.hasSuffix("-\(fileName)")
    }

    /// Creates the short path's directory, or refuses one this user does not
    /// own exclusively: `/tmp` is shared.
    static func prepareDirectory(for socketPath: String) throws {
        guard isShortPath(socketPath) else { return }
        let directory = (socketPath as NSString).deletingLastPathComponent
        if mkdir(directory, 0o700) != 0, errno != EEXIST {
            throw ComputerUseDaemonError.endpoint("cannot create \(directory): \(String(cString: strerror(errno)))")
        }
        var info = stat()
        guard lstat(directory, &info) == 0,
              info.st_mode & S_IFMT == S_IFDIR,
              info.st_uid == getuid(),
              info.st_mode & 0o077 == 0
        else {
            throw ComputerUseDaemonError.endpoint("\(directory) is not a private directory owned by this user")
        }
    }

    /// `realpath`, as Rust's `canonicalize` does: `/tmp` becomes
    /// `/private/tmp`, which `resolvingSymlinksInPath` would undo.
    private static func canonical(_ path: String) -> String {
        guard let resolved = realpath(path, nil) else { return path }
        defer { free(resolved) }
        return String(cString: resolved)
    }
}
