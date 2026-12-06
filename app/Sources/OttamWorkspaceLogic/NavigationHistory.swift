/// Back and forward stacks over the places a user visits, as in Finder.
///
/// The current place is never stored: callers pass it in, so a place that
/// changes identity underneath (a draft that becomes a conversation on its
/// first send) leaves nothing stale behind. Places that are not valid right
/// now are skipped, not dropped: they cross to the other stack in order, so
/// one that becomes valid again (a conversation not yet listed) is still
/// reachable. Only `prune` removes places.
public struct NavigationHistory<Location: Hashable>: Equatable {
    public static var defaultLimit: Int { 50 }

    public private(set) var backStack: [Location] = []
    public private(set) var forwardStack: [Location] = []
    public let limit: Int

    public init(limit: Int = Self.defaultLimit) {
        self.limit = max(1, limit)
    }

    /// Records leaving `current` for `destination`. Re-visiting the current
    /// place records nothing and keeps the forward stack.
    public mutating func visit(from current: Location, to destination: Location) {
        guard current != destination else { return }
        Self.push(current, onto: &backStack, limit: limit)
        forwardStack.removeAll()
    }

    public func canGoBack(from current: Location, isValid: (Location) -> Bool) -> Bool {
        backStack.contains { $0 != current && isValid($0) }
    }

    public func canGoForward(from current: Location, isValid: (Location) -> Bool) -> Bool {
        forwardStack.contains { $0 != current && isValid($0) }
    }

    /// The nearest valid place behind `current`, which moves onto the forward
    /// stack; nil when there is none.
    public mutating func back(from current: Location, isValid: (Location) -> Bool) -> Location? {
        Self.step(from: &backStack, to: &forwardStack, current: current, isValid: isValid, limit: limit)
    }

    /// The nearest valid place ahead of `current`, which moves onto the back
    /// stack; nil when there is none.
    public mutating func forward(from current: Location, isValid: (Location) -> Bool) -> Location? {
        Self.step(from: &forwardStack, to: &backStack, current: current, isValid: isValid, limit: limit)
    }

    /// Drops matching places from both stacks, then collapses the neighbors
    /// their removal left side by side.
    public mutating func prune(where shouldRemove: (Location) -> Bool) {
        backStack = Self.collapsed(backStack.filter { !shouldRemove($0) })
        forwardStack = Self.collapsed(forwardStack.filter { !shouldRemove($0) })
    }

    public mutating func clear() {
        backStack.removeAll()
        forwardStack.removeAll()
    }

    private static func push(_ location: Location, onto stack: inout [Location], limit: Int) {
        guard stack.last != location else { return }
        stack.append(location)
        if stack.count > limit { stack.removeFirst(stack.count - limit) }
    }

    /// Takes the nearest valid place off `source`. `current` and the places
    /// skipped on the way move onto `destination`, nearest to the target on
    /// top, so traversing back returns through them in their original order.
    private static func step(
        from source: inout [Location],
        to destination: inout [Location],
        current: Location,
        isValid: (Location) -> Bool,
        limit: Int
    ) -> Location? {
        guard let index = source.lastIndex(where: { $0 != current && isValid($0) }) else { return nil }
        let target = source[index]
        let skipped = source[(index + 1)...].filter { $0 != current }
        source.removeSubrange(index...)
        push(current, onto: &destination, limit: limit)
        for location in skipped.reversed() { push(location, onto: &destination, limit: limit) }
        return target
    }

    private static func collapsed(_ stack: [Location]) -> [Location] {
        stack.reduce(into: []) { result, location in
            if result.last != location { result.append(location) }
        }
    }
}
