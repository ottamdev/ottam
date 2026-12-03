public enum MarkdownFence {
    /// Fences code with a delimiter longer than any backtick run inside it,
    /// so the result parses back to the same block.
    public static func fenced(_ code: String, hint: String?) -> String {
        let delimiter = String(repeating: "`", count: max(3, longestBacktickRun(in: code) + 1))
        return "\(delimiter)\(hint ?? "")\n\(code)\n\(delimiter)"
    }

    /// The same for code inside a line.
    public static func span(_ code: String) -> String {
        let delimiter = String(repeating: "`", count: longestBacktickRun(in: code) + 1)
        // Markdown drops one space from each end, which keeps a backtick there
        // apart from the delimiter.
        let padding = code.hasPrefix("`") || code.hasSuffix("`") ? " " : ""
        return delimiter + padding + code + padding + delimiter
    }

    private static func longestBacktickRun(in code: String) -> Int {
        var longestRun = 0
        var run = 0
        for character in code {
            run = character == "`" ? run + 1 : 0
            longestRun = max(longestRun, run)
        }
        return longestRun
    }
}
