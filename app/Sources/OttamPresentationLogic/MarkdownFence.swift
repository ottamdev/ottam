public enum MarkdownFence {
    /// Fences code with a delimiter longer than any backtick run inside it,
    /// so the result parses back to the same block.
    public static func fenced(_ code: String, hint: String?) -> String {
        var longestRun = 0
        var run = 0
        for character in code {
            run = character == "`" ? run + 1 : 0
            longestRun = max(longestRun, run)
        }
        let delimiter = String(repeating: "`", count: max(3, longestRun + 1))
        return "\(delimiter)\(hint ?? "")\n\(code)\n\(delimiter)"
    }
}
