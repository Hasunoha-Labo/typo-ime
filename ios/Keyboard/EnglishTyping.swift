import Foundation

/// The keyboard's shift key: off, on for the next letter, or locked as Caps Lock.
struct ShiftKey {
    enum State {
        case off, on, locked
    }

    /// Two taps closer than this lock it, as on the built-in keyboard.
    static let doubleTap: TimeInterval = 0.35

    private(set) var state = State.off
    private var lastTap: TimeInterval?
    /// A tap is the user's choice, which automatic capitalization leaves alone until a letter.
    private var chosen = false

    mutating func tap(at time: TimeInterval) {
        if state == .locked {
            state = .off
        } else if let lastTap, time - lastTap < Self.doubleTap {
            state = .locked
        } else {
            state = state == .off ? .on : .off
        }
        lastTap = state == .locked ? nil : time
        chosen = true
    }

    mutating func typed(letter: Bool) {
        guard letter else { return }
        if state == .on { state = .off }
        chosen = false
    }

    mutating func tapJapanese(at time: TimeInterval) {
        if state != .on { separatedTap() }
        tap(at: time)
    }

    mutating func separatedTap() {
        lastTap = nil
    }

    mutating func japaneseEdit() {
        typed(letter: true)
        separatedTap()
    }

    mutating func japaneseLetter(_ key: String) -> String {
        guard key.utf8.count == 1, let byte = key.utf8.first, (97...122).contains(byte) else { return key }
        let text = state == .off ? key : key.uppercased()
        typed(letter: true)
        separatedTap()
        return text
    }

    mutating func japaneseKey(_ key: String, onLetters: Bool, committingSelection: Bool) -> String {
        let text = onLetters ? japaneseLetter(key) : key
        if committingSelection { japaneseEdit() }
        return text
    }

    mutating func follow(capitalize: Bool) {
        guard state != .locked, !chosen else { return }
        state = capitalize ? .on : .off
    }

    /// The text around the cursor changed under the keyboard, so a tap no longer applies.
    mutating func forgetChoice() {
        chosen = false
    }
}

enum EnglishText {
    /// Whether the next letter starts in capitals. `type` is UITextAutocapitalizationType's raw
    /// value: none, words, sentences, all characters. `before` is nil when the host gives no
    /// context, which in a field with text says nothing about where the cursor is.
    static func capitalizesNext(type: Int, before: String?, hasText: Bool) -> Bool {
        guard let before = before ?? (hasText ? nil : "") else { return type == 3 }
        switch type {
        case 0: return false
        case 1: return before.last?.isWhitespace ?? true
        case 3: return true
        default:
            guard let last = before.last else { return true }
            if last.isNewline { return true }
            guard last == " " else { return false }
            guard let end = before.last(where: { $0 != " " }) else { return true }
            return ".!?".contains(end) || end.isNewline
        }
    }

    /// The built-in "." shortcut: a second space right after a word ends the sentence.
    static func periodReplacesSpace(before: String) -> Bool {
        guard before.hasSuffix(" "), let last = before.dropLast().last else { return false }
        return last.isLetter || last.isNumber
    }
}
