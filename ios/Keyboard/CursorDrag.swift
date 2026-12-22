import CoreGraphics

/// Turns the travel of a finger held on the space bar into steps of one character, as the
/// built-in keyboard's trackpad does along a line.
struct CursorDrag {
    /// Points of travel per character.
    static let pitch: CGFloat = 10
    private var anchor: CGFloat

    init(x: CGFloat) {
        anchor = x
    }

    /// The characters to move since the last call, negative to the left.
    mutating func steps(to x: CGFloat) -> Int {
        let steps = Int((x - anchor) / Self.pitch)
        anchor += CGFloat(steps) * Self.pitch
        return steps
    }
}

/// The text on either side of the cursor while it is dragged. The proxy's context lags behind
/// adjustTextPosition, so it is read once and then moved here along with the cursor.
struct CursorText {
    private var before: String
    private var after: String

    init(before: String?, after: String?) {
        self.before = before ?? ""
        self.after = after ?? ""
    }

    /// What adjustTextPosition takes to move over one character, -1 to the left: its length in
    /// UTF-16, so the cursor never lands inside an emoji. Nil once the known text runs out.
    mutating func offset(_ direction: Int) -> Int? {
        if direction < 0 {
            guard let character = before.popLast() else { return nil }
            after.insert(character, at: after.startIndex)
            return -character.utf16.count
        }
        guard let character = after.first else { return nil }
        after.removeFirst()
        before.append(character)
        return character.utf16.count
    }
}
