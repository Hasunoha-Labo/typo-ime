import Foundation
import Testing
@testable import KeyboardCore

private let data = testsDir.appending(path: "../../data").standardizedFileURL
private let dictionary = data.appending(path: "lexicon/mozc.tlex").path
private let english = (
    words: data.appending(path: "english/words.tew").path,
    letters: data.appending(path: "english/letters-within.tng").path
)

/// The keys of every Japanese page by what they put in the composition, each pressed at the
/// center of its cap, as the keyboard sends them.
@MainActor
private func pageTaps() throws -> [String: Tap] {
    let url = testsDir.deletingLastPathComponent().appending(path: "Keyboard/layout.json")
    let layout = try JSONDecoder().decode(KeyboardLayout.self, from: Data(contentsOf: url))
    var taps: [String: Tap] = [:]
    for layer in ["ja-symbols", "ja-numbers", "ja"] {
        for key in layout.layers[layer]! where key.kind == .char {
            let id = try #require(Literal.typed(key.id, language: "ja", onLetters: layer == "ja"), "\(key.id)")
            taps[id] = Tap(key: id, x: key.cap.x + key.cap.w / 2, y: key.cap.y + key.cap.h / 2)
        }
    }
    return taps
}

@MainActor
private func composer() -> Composer {
    Composer(client: LocalDecoder(path: dictionary, english: english), table: bundledTable)
}

/// Types `keys`, a character per key, waiting for each decode; a key not on the letter page is
/// pressed on the number or symbol page.
@MainActor
private func type(_ keys: String, into composer: Composer) async throws {
    let taps = try pageTaps()
    for key in keys {
        composer.type(try #require(taps[String(key)], "\(key)")) { _ in Issue.record("unexpected commit") }
        try await settle(composer)
    }
}

@MainActor
private func settle(_ composer: Composer) async throws {
    let deadline = ContinuousClock.now + .seconds(2)
    while composer.current == nil && composer.error == nil && .now < deadline {
        try await Task.sleep(for: .microseconds(100))
    }
    _ = try #require(composer.current)
}

@Test func theNumberPagesHyphenAndPunctuationGoInAsTheBuiltInKeyboardTypesThem() {
    #expect(Literal.composed("-") == "\u{2010}")
    #expect(Literal.composed("?") == "？")
    #expect(Literal.composed("!") == "！")
    #expect(Literal.composed("1") == "1")
    #expect(Literal.composed("、") == "、")
    #expect(bundledTable.compose("ra\u{2010}men", final: true).display == "ら-めん")
    #expect(bundledTable.compose("ra-men", final: true).display == "らーめん")
}

/// Typo English types every key into the text as before; only the Japanese keyboard composes.
@Test func onlyTheJapaneseKeyboardComposesItsKeys() {
    #expect(Literal.typed("1", language: "ja", onLetters: false) == "1")
    #expect(Literal.typed("-", language: "ja", onLetters: false) == "\u{2010}")
    #expect(Literal.typed("-", language: "ja", onLetters: true) == "-")
    #expect(Literal.typed("1", language: "en", onLetters: false) == nil)
    #expect(Literal.typed("a", language: "en", onLetters: true) == nil)
}

/// The owner's two sentences, typed with the digits and the comma from the number page, stay one
/// composition, and its first candidate, what Space chooses first and Enter commits, is the
/// sentence.
@MainActor
@Test(arguments: [
    ("ohiruha12jihann", "お昼は12時半"),
    ("goukeide5tenn、6500enndesu", "合計で5点、6500円です"),
])
func digitsInASentenceConvertWithIt(keys: String, sentence: String) async throws {
    let typed = composer()
    try await type(keys, into: typed)
    #expect(typed.isComposing)
    #expect(typed.choices.first?.text == sentence)
    typed.nextCandidate()
    #expect(typed.markedText == sentence)
    #expect(await typed.commit() == sentence)

    let entered = composer()
    try await type(keys, into: entered)
    #expect(await entered.commit() == sentence)
}

@MainActor
@Test func digitsAloneOfferTheTypedWidthFirstAndSpaceWalksTheForms() async throws {
    let typed = composer()
    try await type("1230", into: typed)
    #expect(Array(typed.choices.prefix(4).map(\.text)) == ["1230", "１２３０", "1,230", "１，２３０"])
    typed.nextCandidate()
    #expect(typed.markedText == "1230")
    typed.nextCandidate()
    #expect(typed.markedText == "１２３０")
    #expect(await typed.commit() == "１２３０")
}

@MainActor
@Test func aSymbolAloneOffersItsOtherForms() async throws {
    for (key, forms) in [("！", ["！", "!"]), ("、", ["、", "，"]), ("\u{2010}", ["-", "－", "ー"]), ("@", ["@", "＠"])] {
        let typed = composer()
        try await type(key, into: typed)
        #expect(typed.markedText == String(Literal.text(Character(key))), "\(key)")
        #expect(Array(typed.choices.prefix(forms.count).map(\.text)) == forms, "\(key)")
        #expect(!typed.choices.contains { $0.text.contains(Literal.hyphen) }, "\(key)")
    }
}

/// Backspace inside a composition removes a digit as it does a kana, one at a time.
@MainActor
@Test func backspaceErasesADigitInsideAComposition() async throws {
    let typed = composer()
    try await type("goukeide5tenn", into: typed)
    var shown: [String] = []
    for _ in 0..<3 {
        typed.backspace()
        try await settle(typed)
        shown.append(typed.markedText)
    }
    #expect(shown == ["ごうけいで5て", "ごうけいで5", "ごうけいで"])
    try await type("6", into: typed)
    #expect(typed.choices.first?.text == "合計で6")
}

/// No completion follows a digit, and none shown before one stays: a completion ends a word of
/// kana, and the keys then hold more than kana. A symbol typed after the letters keeps their
/// completion, with the symbol after it. Kana typed after either key offer none.
@MainActor
@Test func noCompletionStaysOrComesAfterADigitOrAnInnerSymbol() async throws {
    for key in ["1", "、", "！"] {
        let typed = composer()
        try await type("shinb", into: typed)
        #expect(typed.choices.contains { $0.text == "新聞" && $0.source == .completion })
        try await type(key, into: typed)
        if key == "1" {
            #expect(!typed.choices.contains { [.completion, .extraCompletion].contains($0.source) })
            #expect(typed.pinned == nil)
        } else {
            #expect(typed.choices.contains { $0.text == "新聞" + key && $0.source == .completion }, "\(key)")
        }
        try await type("shinb", into: typed)
        #expect(!typed.choices.contains { [.completion, .extraCompletion].contains($0.source) }, "\(key)")
        #expect(typed.pinned == nil, "\(key)")
    }
}

/// The Arabic digits of a text, full width read as half width.
private func arabic(_ text: String) -> String {
    String(text.compactMap { c -> Character? in
        guard let scalar = c.unicodeScalars.first, c.unicodeScalars.count == 1 else { return nil }
        switch scalar.value {
        case 0x30...0x39: return c
        case 0xFF10...0xFF19: return Character(UnicodeScalar(scalar.value - 0xFF10 + 0x30)!)
        default: return nil
        }
    })
}

/// Through the keyboard's own composer, the strip, each candidate Space reaches and what Enter
/// commits show the typed digits and no other: nii2 does not commit 2位2. A form in kanji shows
/// none.
@MainActor
@Test(arguments: [("nii2", "2"), ("ohiruha12jihanngo", "12"), ("5、sanndekki", "5")])
func noChoiceShowsADigitTheKeysDidNotType(keys: String, digits: String) async throws {
    let typed = composer()
    try await type(keys, into: typed)
    #expect(!typed.choices.isEmpty)
    for choice in typed.choices {
        #expect([digits, ""].contains(arabic(choice.text)), "\(keys): \(choice.text)")
    }
    for _ in typed.choices {
        typed.nextCandidate()
        #expect([digits, ""].contains(arabic(typed.markedText)), "\(keys): \(typed.markedText)")
    }
    let entered = composer()
    try await type(keys, into: entered)
    let committed = await entered.commit()
    #expect(arabic(committed) == digits, "\(keys): \(committed)")
}

/// Symbols typed after letters follow every choice the letters offer, completions among them in
/// the same slots, the front parts keep their keys, Space walks the same choices in the same
/// order, and Enter commits what it commits for the letters, each with the symbols after it.
/// shinbu keeps 新聞 from shinb, which shinbu alone does not offer. Typed before any decode
/// returns, the letters and the symbols show the completions the letters so typed show.
@MainActor
@Test(arguments: ["sugoi", "kyouhaamegafurunode", "watashihagakuseidesu", "sumimase", "shinbu"])
func symbolsAfterLettersFollowEveryChoiceOfTheLetters(letters: String) async throws {
    for symbols in ["。", "！？"] {
        let alone = composer()
        try await type(letters, into: alone)
        let ended = composer()
        try await type(letters + symbols, into: ended)
        let shown = { (typed: Composer) in
            typed.choices.filter { $0.source != .local }
        }
        #expect(shown(ended).map(\.source) == shown(alone).map(\.source), "\(letters)\(symbols)")
        let fast = (composer(), composer())
        for (typed, keys) in [(fast.0, letters), (fast.1, letters + symbols)] {
            for key in keys { typed.type(try pageTaps()[String(key)]!) { _ in } }
            try await settle(typed)
        }
        let completions = { (typed: Composer) in
            typed.choices.filter { [.completion, .extraCompletion].contains($0.source) }
        }
        #expect(completions(fast.1).map(\.text) == completions(fast.0).map { $0.text + symbols }, "\(letters)\(symbols)")
        #expect(
            shown(ended).map(\.text)
                == shown(alone).map { if case .front = $0.source { $0.text } else { $0.text + symbols } },
            "\(letters)\(symbols)"
        )
        for _ in 0..<4 {
            ended.nextCandidate()
            alone.nextCandidate()
            #expect(ended.markedText == alone.markedText + symbols, "\(letters)\(symbols)")
        }
        let enter = (composer(), composer())
        try await type(letters, into: enter.0)
        try await type(letters + symbols, into: enter.1)
        #expect(await enter.1.commit() == (await enter.0.commit()) + symbols, "\(letters)\(symbols)")
    }
}


/// With a consonant waiting, a symbol after the letters ends the input, so the letters decode as
/// Enter takes them and their choices are not those shown before the symbol; their completions
/// still show, each with the symbol after it, unless the letters already offer the word. Typed
/// before any decode returns, the keys show no other completion.
@MainActor
@Test(arguments: ["kaisy", "shinb", "konny"])
func aWaitingConsonantsCompletionsStayBeforeTheSymbol(letters: String) async throws {
    let alone = composer()
    try await type(letters, into: alone)
    let completions = alone.choices.filter { [.completion, .extraCompletion].contains($0.source) }
    #expect(!completions.isEmpty)
    for symbols in ["。", "！？"] {
        let ended = composer()
        try await type(letters + symbols, into: ended)
        for completion in completions {
            #expect(ended.choices.contains { $0.text == completion.text + symbols }, "\(letters)\(symbols)")
        }
        let fast = composer()
        for key in letters + symbols { fast.type(try pageTaps()[String(key)]!) { _ in } }
        try await settle(fast)
        for shown in fast.choices where [.completion, .extraCompletion].contains(shown.source) {
            #expect(completions.contains { $0.text + symbols == shown.text }, "\(letters)\(symbols): \(shown.text)")
        }
    }
}




/// The keyboard's decoder, which records the word each decode came after and each lesson, and with
/// `correctsSecond` takes its second candidate as a correction of the keys.
private struct Watched: Decoding {
    let decoder = LocalDecoder(path: dictionary, english: english)
    var correctsSecond = false
    let after = StubDecoder.Log()
    let lessons = StubDecoder.Log()

    func decode(_ keys: [Tap], after: DecodeResult.Word?, rest: Bool, final: Bool, commit: Bool) async throws -> DecodeResult {
        self.after.add(after?.surface ?? "none")
        let r = try await decoder.decode(keys, after: after, rest: rest, final: final, commit: commit)
        let candidates = r.candidates.enumerated().map { index, c in
            DecodeResult.Candidate(surface: c.surface, reading: c.reading, corrected: c.corrected || (correctsSecond && index == 1),
                                   learn: c.learn, lastWord: c.lastWord, english: c.english, pending: c.pending)
        }
        return DecodeResult(
            preedit: r.preedit, pending: r.pending, baseline: r.baseline, candidates: candidates, autoApply: r.autoApply,
            commit: r.commit, commitLearn: r.commitLearn, commitLastWord: r.commitLastWord, textGap: r.textGap,
            front: r.front, completion: r.completion, extraCompletion: r.extraCompletion
        )
    }

    func more(_ keys: [Tap], after: DecodeResult.Word?, final: Bool, limit: Int) async throws -> [DecodeResult.Candidate] {
        try await decoder.more(keys, after: after, final: final, limit: limit)
    }

    func learn(_ token: String, picked: Bool) { lessons.add("\(picked) \(token)") }
    func learn(reading: String, surface: String, gap: Int64) { lessons.add("\(reading) as \(surface)") }
    func learn(sentence tokens: [String], keys: [Tap], after: DecodeResult.Word?) { lessons.add("\(tokens)") }
}

/// A completion pinned after the corrections ahead of it stays after them when a symbol follows
/// the letters, though every correction then shows the symbol, and whether it was pinned before
/// the symbol or with it.
@MainActor
@Test func aCompletionStaysAfterTheCorrectionsBeforeASymbol() async throws {
    for first in ["sumimase", "sumimase。"] {
        let typed = Composer(client: Watched(correctsSecond: true), table: bundledTable)
        for key in first { typed.type(try pageTaps()[String(key)]!) { _ in } }
        try await settle(typed)
        #expect(typed.choices.firstIndex { $0.source == .completion } == 2, "\(first)")
        try await type("！", into: typed)
        #expect(typed.choices.firstIndex { $0.source == .completion } == 2, "\(first)！")
    }
}

/// A completion chosen with symbols after it teaches what it teaches chosen without them, and the
/// keys typed next convert after the last symbol. shinbu keeps 新聞 from shinb, which it does not
/// offer itself.
@MainActor
@Test func aCompletionChosenWithSymbolsTeachesWhatItDoesAlone() async throws {
    var lessons: [String: [String]] = [:]
    for symbols in ["", "、", "！？"] {
        let decoder = Watched()
        let field = StubDecoder.Log()
        let typed = Composer(client: decoder, table: bundledTable) { field.all.joined() }
        try await type("shinbu" + symbols, into: typed)
        let at = try #require(typed.choices.firstIndex { $0.source == .completion }, "\(symbols)")
        field.add(try #require(typed.choose(at)))
        #expect(field.all == ["新聞" + symbols])
        lessons[symbols] = decoder.lessons.all
        try await type("a", into: typed)
        #expect(decoder.after.all.last == (symbols.last.map(String.init) ?? "新聞"), "\(symbols)")
    }
    #expect(lessons["、"] == lessons[""])
    #expect(lessons["！？"] == lessons[""])
}

/// What a composition shows and does: its marked text, its choices, the completion pinned, the
/// text each press of Space selects, and what a pick of each completion or of the second
/// candidate teaches.
@MainActor
private func observed(_ typed: Composer, _ decoder: Watched) -> [String] {
    var seen = [typed.markedText, "\(typed.choices)", "\(String(describing: typed.pinned?.candidate))",
                "\(String(describing: typed.pinned?.firstIndex))"]
    for _ in 0..<4 {
        typed.nextCandidate()
        seen.append(typed.markedText)
    }
    typed.backspace()
    let picked = typed.choices.firstIndex { [.completion, .extraCompletion].contains($0.source) } ?? 1
    seen.append(typed.choose(picked) ?? "nil")
    return seen + decoder.lessons.all
}

/// Backspace after a digit or a symbol leaves the composition the keys left show typed: the n a
/// symbol read as ん waits again, and the candidates, the completion and its place come back.
/// Replaced by another symbol, it shows what that symbol typed at first shows.
@MainActor
@Test(arguments: ["kon", "kikan", "sumimasen", "konban", "shibn", "sumimase", "shinb", "kitt"])
func deletingADigitOrSymbolLeavesTheKeysAsTyped(letters: String) async throws {
    let alone = (Watched(), Watched())
    let typed = Composer(client: alone.0, table: bundledTable)
    try await type(letters, into: typed)
    let expected = observed(typed, alone.0)
    for key in ["。", "！", "1"] {
        let decoder = Watched()
        let edited = Composer(client: decoder, table: bundledTable)
        try await type(letters + key, into: edited)
        edited.backspace()
        try await settle(edited)
        #expect(observed(edited, decoder) == expected, "\(letters)\(key)")
    }
    let direct = Composer(client: alone.1, table: bundledTable)
    try await type(letters + "。", into: direct)
    let decoder = Watched()
    let replaced = Composer(client: decoder, table: bundledTable)
    try await type(letters + "！", into: replaced)
    replaced.backspace()
    try await type("。", into: replaced)
    #expect(observed(replaced, decoder) == observed(direct, alone.1), "\(letters)！<。")
}
