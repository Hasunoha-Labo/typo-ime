import Testing
@testable import KeyboardCore

@Test(arguments: [
    (2, "", true),
    (2, "Hi", false),
    (2, "Hi ", false),
    (2, "Hi.", false),
    (2, "Hi. ", true),
    (2, "Why?  ", true),
    (2, "Hi\n", true),
    (2, "   ", true),
    (1, "Hi ", true),
    (1, "Hi", false),
    (1, "", true),
    (0, "", false),
    (3, "Hi", true),
])
func capitalizesAsTheFieldAsks(type: Int, before: String, capitalize: Bool) {
    #expect(EnglishText.capitalizesNext(type: type, before: before, hasText: !before.isEmpty) == capitalize)
}

@Test func withoutContextCapitalizesOnlyAnEmptyField() {
    #expect(EnglishText.capitalizesNext(type: 2, before: nil, hasText: false))
    #expect(!EnglishText.capitalizesNext(type: 2, before: nil, hasText: true))
    #expect(EnglishText.capitalizesNext(type: 3, before: nil, hasText: true))
}

@Test(arguments: [
    ("Hi ", true),
    ("in 2026 ", true),
    ("Hi. ", false),
    ("Hi  ", false),
    (" ", false),
    ("Hi", false),
])
func secondSpaceEndsTheSentenceOnlyAfterAWord(before: String, period: Bool) {
    #expect(EnglishText.periodReplacesSpace(before: before) == period)
}

@Test func doubleTapLocksShiftAndATapUnlocksIt() {
    var shift = ShiftKey()
    shift.tap(at: 0)
    #expect(shift.state == .on)
    shift.tap(at: 0.2)
    #expect(shift.state == .locked)
    shift.typed(letter: true)
    #expect(shift.state == .locked)
    shift.follow(capitalize: false)
    #expect(shift.state == .locked)
    shift.tap(at: 1)
    #expect(shift.state == .off)
}

@Test func slowTapsOnlyToggleShift() {
    var shift = ShiftKey()
    shift.tap(at: 0)
    shift.tap(at: 0.5)
    #expect(shift.state == .off)
}

@Test func doubleTapLocksFromAnAutomaticShift() {
    var shift = ShiftKey()
    shift.follow(capitalize: true)
    shift.tap(at: 0)
    #expect(shift.state == .off)
    shift.tap(at: 0.2)
    #expect(shift.state == .locked)
}

@Test func aTapHoldsUntilALetterThenCapitalizationFollowsTheField() {
    var shift = ShiftKey()
    shift.tap(at: 0)
    shift.follow(capitalize: false)
    #expect(shift.state == .on)
    shift.typed(letter: false)
    shift.follow(capitalize: false)
    #expect(shift.state == .on)
    shift.typed(letter: true)
    #expect(shift.state == .off)
    shift.follow(capitalize: true)
    #expect(shift.state == .on)
}

@Test func movingTheCursorDropsTheTappedShift() {
    var shift = ShiftKey()
    shift.tap(at: 0)
    shift.forgetChoice()
    shift.follow(capitalize: false)
    #expect(shift.state == .off)
}

@Test func japaneseShiftChangesOneLetterOrStaysLockedAcrossLetters() {
    let alphabet = Array("abcdefghijklmnopqrstuvwxyz").map(String.init)
    for letter in alphabet {
        var shift = ShiftKey()
        #expect(shift.japaneseLetter(letter) == letter)

        shift.tapJapanese(at: 1)
        #expect(shift.japaneseLetter("-") == "-")
        #expect(shift.state == .on)
        #expect(shift.japaneseLetter(letter) == letter.uppercased())
        #expect(shift.state == .off)
        #expect(shift.japaneseLetter(letter) == letter)

        // An intervening letter turns the next tap into another one-shot.
        shift.tapJapanese(at: 1.1)
        #expect(shift.state == .on)
        shift.tapJapanese(at: 1.2)
        #expect(shift.state == .locked)
        for other in alphabet {
            #expect(shift.japaneseLetter(other) == other.uppercased())
            #expect(shift.state == .locked)
        }
        shift.tapJapanese(at: 2)
        #expect(shift.state == .off)
        shift.tapJapanese(at: 2.1)
        #expect(shift.state == .on)
        shift.separatedTap()
        shift.tapJapanese(at: 2.2)
        #expect(shift.state == .off)
    }
}

@Test func japaneseEditsCancelOnlyOneShotShift() {
    for initial: ShiftKey.State in [.off, .on, .locked] {
        for key in "akz-、2" {
            for gaps in 0...3 {
                var shift = ShiftKey()
                if initial != .off { shift.tapJapanese(at: 1) }
                if initial == .locked { shift.tapJapanese(at: 1.1) }
                for _ in 0..<gaps {
                    // A space, symbol or a page switch separates Shift taps.
                    shift.separatedTap()
                    #expect(shift.state == initial)
                }

                shift.japaneseEdit()
                let expected: ShiftKey.State = initial == .locked ? .locked : .off
                #expect(shift.state == expected)
                let next = shift.japaneseLetter(String(key))
                #expect(next == (expected == .locked ? String(key).uppercased() : String(key)))
                #expect(shift.state == expected)

                shift.tapJapanese(at: 1.2)
                #expect(shift.state == (expected == .locked ? .off : .on))
            }
        }
    }
}

@Test(arguments: [false, true])
func japaneseKeyUsesArmedShiftBeforeClearingASelection(committingSelection: Bool) {
    for state: ShiftKey.State in [.off, .on, .locked] {
        for (key, onLetters, isLetter) in [
            ("a", true, true), ("z", true, true), ("-", true, false), ("、", false, false), ("2", false, false)
        ] {
            var shift = ShiftKey()
            if state != .off { shift.tapJapanese(at: 1) }
            if state == .locked { shift.tapJapanese(at: 1.1) }
            if committingSelection { shift.separatedTap() }

            let typed = shift.japaneseKey(key, onLetters: onLetters, committingSelection: committingSelection)
            #expect(typed == (state != .off && isLetter ? key.uppercased() : key))
            let clears = state == .on && (isLetter || committingSelection)
            #expect(shift.state == (clears ? .off : state))
        }
    }
}
