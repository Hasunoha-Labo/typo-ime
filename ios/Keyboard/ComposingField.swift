/// The field around a composition the keyboard shows, to tell the keyboard's own edits from the
/// host's: iOS reports a text change either way, and the keyboard cannot read the marked text.
struct ComposingField {
    /// The text before the cursor when the composition first went into the field.
    let before: String
    /// The composition as the field shows it.
    let marked: String

    /// Whether the field, as the host now reports it, still holds the composition where the
    /// keyboard put it. Hosts differ on whether the text before the cursor includes the marked
    /// text and on how much of it they report, so both forms are accepted. Anything else means
    /// the user moved the cursor or the app changed the text.
    func isIntact(before now: String?, hasText: Bool) -> Bool {
        guard hasText else { return false }
        let now = now ?? ""
        if now == before { return true }
        guard now.hasSuffix(marked) else { return false }
        return before.hasSuffix(now.dropLast(marked.count))
    }
}
