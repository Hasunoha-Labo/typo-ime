import AppKit
import Foundation
import Synchronization
import Testing
@testable import KeyboardCore

private let data = URL(filePath: #filePath)
    .deletingLastPathComponent()
    .appending(path: "../../data")
    .standardizedFileURL

/// The dictionary `just lexicon` builds, which the Japanese keyboard bundles.
private let dictionary = data.appending(path: "lexicon/mozc.tlex").path

/// The English tables `just english` builds, which the Japanese keyboard also bundles.
private let english = (
    words: data.appending(path: "english/words.tew").path,
    letters: data.appending(path: "english/letters-within.tng").path
)

/// The character n-gram `just ngram` builds, which the Japanese keyboard also bundles.
private let ngram = data.appending(path: "ngram/tatoeba.tng").path

private func taps(_ keys: String) -> [Tap] {
    keys.map { Tap(key: String($0), x: .nan, y: .nan) }
}

@Test func decodesWithTheBundledDictionary() async throws {
    let decoder = LocalDecoder(path: dictionary)
    let result = try await decoder.decode(taps("kanji"), final: true, commit: false)
    #expect(result.preedit == "かんじ")
    #expect(result.candidates.map(\.surface).contains("漢字"))
}

@Test func correctsATypoAndSaysWhatACommitInserts() async throws {
    let decoder = LocalDecoder(path: dictionary)
    let result = try await decoder.decode(taps("arigatpu"), final: false, commit: true)
    #expect(result.candidates.first?.reading == "ありがとう")
    #expect(result.commit != nil)
}

@Test func offersEnglishWordsWithTheBundledTables() async throws {
    let decoder = LocalDecoder(path: dictionary, english: english)
    let github = try await decoder.decode(taps("github"), final: false, commit: false)
    #expect(github.candidates.contains { $0.surface == "GitHub" && $0.english })
    let after = try await decoder.decode(taps("github"), after: .init(reading: "を", surface: "を"), final: false, commit: true)
    #expect(after.candidates.contains { $0.surface == "GitHub" && $0.english })
    let kanji = try await decoder.decode(taps("kanji"), final: true, commit: false)
    #expect(kanji.candidates.map(\.surface).contains("漢字"))
}

@Test func aMissingNgramLeavesTheOrderAsItWas() async throws {
    let keys = taps("kyouhateijidekaerimasu")
    let plain = try await LocalDecoder(path: dictionary).decode(keys, final: false, commit: true)
    let missing = try await LocalDecoder(path: dictionary, ngram: "/nonexistent/x.tng").decode(keys, final: false, commit: true)
    #expect(missing.candidates.map(\.surface) == plain.candidates.map(\.surface))
}

@Test func anAttachedNgramLeavesTheOrderAsItWas() async throws {
    // The decoder goes on without a table it cannot read, so without this the test would
    // pass on a checkout where the table was never built, attaching nothing.
    #expect(FileManager.default.fileExists(atPath: ngram), "tatoeba.tng is not built; run just ngram")
    let keys = taps("kyouhateijidekaerimasu")
    let plain = try await LocalDecoder(path: dictionary).decode(keys, final: false, commit: true)
    let attached = try await LocalDecoder(path: dictionary, ngram: ngram).decode(keys, final: false, commit: true)
    #expect(attached.candidates.map(\.surface) == plain.candidates.map(\.surface))
    #expect(attached.commit == plain.commit)
}

@Test func derivesTheAppGroupSuiteFromAnExtensionBundleID() {
    #expect(LocalDecoder.appGroupSuiteName(bundleIdentifier: "local.ime-poc.typoime.ja") == "group.local.ime-poc.typoime")
    #expect(LocalDecoder.appGroupSuiteName(bundleIdentifier: "local.ime-poc.typoime.en") == "group.local.ime-poc.typoime")
}

@Test func rerankFollowsTheInjectedDefaults() async throws {
    #expect(FileManager.default.fileExists(atPath: ngram), "tatoeba.tng is not built; run just ngram")
    let suite = "typo-rerank-\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let absent = LocalDecoder(path: dictionary, ngram: ngram, defaults: defaults)
    #expect(try await absent.decode(taps("kuma"), final: false, commit: false).candidates.first?.surface == "くま")
    defaults.set(true, forKey: "rerank")
    let on = LocalDecoder(path: dictionary, ngram: ngram, defaults: defaults)
    #expect(try await on.decode(taps("kuma"), final: false, commit: false).candidates.first?.surface == "クマ")
}

@Test func rerankFollowsTheSwitchOnOneDecoder() async throws {
    #expect(FileManager.default.fileExists(atPath: ngram), "tatoeba.tng is not built; run just ngram")
    let suite = "typo-rerank-toggle-\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let decoder = LocalDecoder(path: dictionary, ngram: ngram, defaults: defaults)
    #expect(try await decoder.decode(taps("kuma"), final: false, commit: false).candidates.first?.surface == "くま")
    defaults.set(true, forKey: "rerank")
    #expect(try await decoder.decode(taps("kuma"), final: false, commit: false).candidates.first?.surface == "クマ")
    defaults.set(false, forKey: "rerank")
    #expect(try await decoder.decode(taps("kuma"), final: false, commit: false).candidates.first?.surface == "くま")
}

@Test func aMissingDictionaryIsAnError() async {
    let decoder = LocalDecoder(path: "/nonexistent/mozc.tlex")
    await #expect(throws: DecoderError.self) {
        try await decoder.decode(taps("ka"), final: true, commit: false)
    }
}

@Test func aChosenCandidateComesFirstAfterTheKeyboardReopens() async throws {
    let directory = URL.temporaryDirectory.appending(path: "typo-learning-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: directory) }
    let decoder = LocalDecoder(path: dictionary, learning: directory)
    let shown = try await decoder.decode(taps("kanji"), final: false, commit: false)
    let pick = try #require(shown.candidates.dropFirst().first { !$0.corrected })
    decoder.learn(try #require(pick.learn), picked: true)
    decoder.saveLearning()
    // The decoder takes requests in order, so this one also waits for the save.
    #expect(try await decoder.decode(taps("kanji"), final: false, commit: false).candidates.first?.surface == pick.surface)
    let reopened = LocalDecoder(path: dictionary, learning: directory)
    #expect(try await reopened.decode(taps("kanji"), final: false, commit: false).candidates.first?.surface == pick.surface)
}

@Test func keysTypedAfterACommittedWordConvertAfterIt() async throws {
    let decoder = LocalDecoder(path: dictionary)
    let kasa = try await decoder.decode(taps("kasawo"), final: false, commit: true)
    let word = try #require(kasa.commitLastWord)
    #expect(word == .init(reading: "を", surface: "を"))
    let alone = try await decoder.decode(taps("kashitekurenai"), final: false, commit: true)
    #expect(alone.commit == "化してくれない")
    let after = try await decoder.decode(taps("kashitekurenai"), after: word, final: false, commit: true)
    #expect(after.candidates.first?.surface == "貸してくれない")
    #expect(after.commit == "貸してくれない")
}

private final class Steps: Sendable {
    private let steps = Mutex<[LocalDecoder.OpenStep]>([])
    var all: [LocalDecoder.OpenStep] { steps.withLock { $0 } }
    func add(_ step: LocalDecoder.OpenStep) { steps.withLock { $0.append(step) } }
}

@Test func theDecoderReportsEachTableAsItOpensForTheFirstRequest() async throws {
    let decoder = LocalDecoder(path: dictionary, english: english)
    let steps = Steps()
    #expect(!decoder.isReady)
    decoder.reportOpening { steps.add($0) }
    _ = try await decoder.decode([], final: false, commit: false)
    #expect(decoder.isReady)
    let result = try await decoder.decode(taps("kanji"), final: true, commit: false)
    #expect(steps.all == [.start, .dictionary, .ngram, .learning, .english, .ready])
    #expect(result.candidates.map(\.surface).contains("漢字"))
}

@Test func offersTheFrontOfALongInputAndLearnsTheSentenceItIsFixedInto() async throws {
    let decoder = LocalDecoder(path: dictionary, english: english)
    let sentence = taps("kyouhaamegafurunodekasawomotteiku")
    let whole = try await decoder.decode(sentence, final: false, commit: true)
    #expect(whole.front.first == .init(
        surface: "今日は", keys: 6, learn: whole.front[0].learn, picked: false, lastWord: .init(reading: "は", surface: "は")
    ))
    let hata = taps("hatawofurunode")
    let before = try await decoder.decode(hata, final: false, commit: true).candidates.first?.surface
    #expect(before == "旗を振るので")
    var keys = sentence
    var after: DecodeResult.Word?
    var tokens: [String] = []
    for surface in ["今日は", "雨が", "降るので"] {
        let shown = try await decoder.decode(keys, after: after, final: false, commit: true)
        let part = try #require(shown.front.first { $0.surface == surface })
        tokens.append(part.learn)
        keys.removeFirst(part.keys)
        after = part.lastWord
    }
    let rest = try await decoder.decode(keys, after: after, final: false, commit: true)
    #expect(rest.candidates.first?.surface == "傘を持っていく")
    decoder.learn(sentence: tokens + [try #require(rest.candidates.first?.learn)], keys: sentence, after: nil)
    let again = try await decoder.decode(sentence, final: false, commit: true)
    #expect(again.candidates.first?.surface == "今日は雨が降るので傘を持っていく")
    #expect(try await decoder.decode(hata, final: false, commit: true).candidates.first?.surface == before)
    #expect(try await decoder.decode(sentence, final: true, commit: false).front.isEmpty)
}

@Test func theListAddsTheOtherSpellingsOfTheReading() async throws {
    let decoder = LocalDecoder(path: dictionary)
    let keys = taps("hashi")
    let strip = try await decoder.decode(keys, final: false, commit: true)
    let more = try await decoder.more(keys, after: nil, final: false, limit: 40)
    let surfaces = more.map(\.surface)
    #expect(surfaces.contains("觜") && surfaces.contains("土師"))
    #expect(Set(surfaces).isDisjoint(with: strip.candidates.map(\.surface)))
    #expect(more.allSatisfy { $0.learn != nil && $0.lastWord != nil })
}

@MainActor
@Test(arguments: [
    ("kaishi", "kais", "開始"),
    ("kaisi", "kais", "開始"),
    ("yoroshiku", "yoros", "よろしく"),
    ("yorosiku", "yoros", "よろしく"),
    ("arigatou", "arigat", "ありがとう"),
    ("gakkou", "gak", "学校")
])
func aCompletionStaysVisibleAlongAnAlternateSpelling(full: String, first: String, word: String) async throws {
    let layoutURL = testsDir.deletingLastPathComponent().appending(path: "Keyboard/layout.json")
    let layout = try JSONDecoder().decode(KeyboardLayout.self, from: Data(contentsOf: layoutURL))
    let center = Dictionary(uniqueKeysWithValues: layout.layers["ja"]!.filter { $0.kind == .char }.map {
        ($0.id, CGPoint(x: $0.cap.x + $0.cap.w / 2, y: $0.cap.y + $0.cap.h / 2))
    })
    let decoder = LocalDecoder(path: dictionary, english: english)
    let composer = Composer(client: decoder, table: bundledTable)
    var typed = ""
    for key in full {
        typed.append(key)
        let point = try #require(center[String(key)])
        composer.type(Tap(key: String(key), x: point.x, y: point.y)) { _ in Issue.record("unexpected commit") }
        try await waitForReviewDecode(composer)
        guard typed.count >= first.count else { continue }
        let at = try #require(composer.choices.firstIndex { $0.text == word }, "\(typed)")
        if typed == first && first != full { #expect(composer.choices[at].source == .completion) }
        for width: CGFloat in [320, 390] {
            let font = NSFont.systemFont(ofSize: width * 0.046)
            let widths = composer.choices.map {
                ($0.text as NSString).size(withAttributes: [.font: font]).width + 2 * CandidateList.titleInset
            }
            let frames = CandidateList.stripFrames(widths: widths, height: 40)
            #expect(frames[at].minX + CandidateList.titleInset < width - 60, "\(typed), \(width) pt")
        }
    }
}

@MainActor
private func reviewComposer() throws -> (Composer, [String: Tap]) {
    let url = testsDir.deletingLastPathComponent().appending(path: "Keyboard/layout.json")
    let layout = try JSONDecoder().decode(KeyboardLayout.self, from: Data(contentsOf: url))
    let taps = Dictionary(uniqueKeysWithValues: layout.layers["ja"]!.filter { $0.kind == .char }.map {
        ($0.id, Tap(key: $0.id, x: $0.cap.x + $0.cap.w / 2, y: $0.cap.y + $0.cap.h / 2))
    })
    return (Composer(client: LocalDecoder(path: dictionary, english: english), table: bundledTable), taps)
}

@MainActor
private func typeForReview(_ keys: String, into composer: Composer, taps: [String: Tap]) async throws {
    for key in keys {
        composer.type(try #require(taps[String(key)])) { _ in Issue.record("unexpected commit") }
        try await waitForReviewDecode(composer)
    }
}

// Woken by the composer's `onChange`. A composer that stops calling it after a reply makes every
// wait last the full deadline; the tests still pass, only slower.
@MainActor
func waitForReviewDecode(_ composer: Composer) async throws {
    if composer.current == nil && composer.error == nil {
        let deadline = ContinuousClock.now + .seconds(2)
        let (changes, signal) = AsyncStream<Void>.makeStream()
        let previous = composer.onChange
        composer.onChange = {
            previous()
            if composer.current != nil || composer.error != nil { signal.finish() }
        }
        let timeout = Task {
            try await Task.sleep(until: deadline, clock: .continuous)
            signal.finish()
        }
        defer {
            timeout.cancel()
            composer.onChange = previous
        }
        var change = changes.makeAsyncIterator()
        _ = await change.next()
    }
    _ = try #require(composer.current)
}

@MainActor
@Test(arguments: [false, true])
func settledEnterMatchesKeyboardEnterWithTheLocalDecoder(live: Bool) async throws {
    struct Display: Equatable {
        let field: String
        let strip: [Composer.Choice]
    }

    let (_, centers) = try reviewComposer()
    func run(_ segments: [String], probe: Bool) async throws -> ([Display], [String]) {
        let client = LocalDecoder(path: dictionary, ngram: ngram, english: english,
                                  settings: .init(rerank: false, liveConversion: live))
        var before = ""
        var commits: [String] = []
        let composer = Composer(client: client, table: bundledTable, liveConversion: { live }, textBefore: { before })
        let input = CompositionInput(showShift: { _ in }, willType: {}, didType: { _ in }, didInsert: { _, text in
            before += text
            commits.append(text)
        }, didFinish: {})
        var displays: [Display] = []
        for segment in segments {
            var preview: String?
            for key in segment {
                input.typeJapanese(try #require(centers[String(key)]), onLetters: true, into: composer)
                try await waitForReviewDecode(composer)
                if probe { preview = await composer.settledEnter().text }
                displays.append(Display(field: before + composer.markedText, strip: composer.choices))
            }
            input.commit(composer, japanese: true)
            let deadline = ContinuousClock.now + .seconds(2)
            while input.committing, .now < deadline { try await Task.sleep(for: .microseconds(100)) }
            try #require(!input.committing)
            if let preview { #expect(commits.last == preview) }
        }
        return (displays, commits)
    }

    for segments in [["n", "na"], ["kan", "kak"], ["zoom", "desu"]] {
        let (controlDisplays, controlCommits) = try await run(segments, probe: false)
        let (displays, commits) = try await run(segments, probe: true)
        #expect(displays == controlDisplays)
        #expect(commits == controlCommits)
    }
}

@MainActor
@Test func listOnlyFrontFlagReachesComposerFromTheDecoder() async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview("kyouhaarigatouwoiimashita", into: composer, taps: taps)
    let today = try #require(composer.choices.firstIndex { $0.text == "今日は" && $0.isFront })
    #expect(composer.choose(today) == "今日は")
    try await waitForReviewDecode(composer)

    let result = try #require(composer.current)
    let cut = try #require(result.front.first { $0.surface == "ありが" })
    #expect(cut.listOnly == true)
    #expect(!composer.choices.contains { $0.text == cut.surface })
    composer.setListOpen(true)
    #expect(composer.choices.contains { $0.text == cut.surface && $0.isFront && $0.enabled })
}

@MainActor
@Test(arguments: [("shinb", "u", "新聞"), ("gak", "k", "学校"), ("ko-h", "i-", "コーヒー")])
func reviewCompletionDoesNotMoveBehindNewCorrections(prefix: String, rest: String, word: String) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(prefix, into: composer, taps: taps)
    let first = try #require(composer.choices.firstIndex { $0.text == word && $0.source == .completion })
    let oldCorrections = Set(try #require(composer.current).candidates.dropFirst().prefix { $0.corrected }.map(\.surface))
    for key in rest {
        try await typeForReview(String(key), into: composer, taps: taps)
        let index = try #require(composer.choices.firstIndex { $0.text == word })
        #expect(index <= first)
        let decoded = try #require(composer.current).candidates
        for choice in composer.choices.dropFirst().prefix(max(0, index - 1)) {
            if case .decoded(let rank) = choice.source, decoded[rank].corrected {
                #expect(oldCorrections.contains(decoded[rank].surface))
            }
        }
        let converted = composer.choices.compactMap { choice -> Int? in
            if case .decoded(let rank) = choice.source { return rank }
            return nil
        }
        #expect(converted == converted.sorted())
    }
}

@MainActor
@Test(arguments: [
    ("kek", "ケケケ"), ("dene", "でネット"), ("itad", "虎杖"), ("arig", "有賀"), ("natsuy", "夏夜"),
    ("yasun", "安んず"), ("utsuku", "うつくし"), ("utsukush", "うつくし"), ("omosh", "重し"), ("semas", "狭し"),
    ("okin", "沖の"), ("uen", "上の"), ("akem", "明美"), ("sund", "既"),
])
func reviewOnlyEverydayWordsArePinned(keys: String, rejected: String) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(keys, into: composer, taps: taps)
    #expect(composer.pinned?.candidate.surface != rejected)
    if keys == "kek" {
        let words = Set(["結婚", "結構", "結果"])
        #expect(composer.choices.contains { words.contains($0.text) && $0.source == .completion })
        try await typeForReview("k", into: composer, taps: taps)
        #expect(composer.choices.contains { words.contains($0.text) && $0.source == .completion })
    }
}

@MainActor
@Test func reviewFullReadingCanItselfLeadWithAnUnusualWord() async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview("utat", into: composer, taps: taps)
    let pin = try #require(composer.pinned)
    let decoder = LocalDecoder(path: dictionary, english: english)
    let fullKeys = try "utate".map { try #require(taps[String($0)]) }
    let converted = try await decoder.decode(fullKeys, final: true, commit: true)
    #expect(converted.preedit == "うたて")
    #expect(converted.commit == "転")
    #expect(pin.candidate.surface == converted.commit)
}

@MainActor
@Test(arguments: [("shinbu", "m", "新聞"), ("yoroshi", "j", "よろしく")])
func reviewBackspaceRestoresThePreviouslyShownStrip(keys: String, wrong: String, word: String) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(keys, into: composer, taps: taps)
    let original = composer.choices
    #expect(original.contains { $0.text == word && $0.source == .completion })
    try await typeForReview(wrong, into: composer, taps: taps)
    #expect(!composer.choices.contains { $0.text == word && $0.source == .completion })
    composer.backspace()
    #expect(composer.keys.map(\.key).joined() == keys)
    #expect(composer.choices == original)
}

@MainActor
@Test(arguments: [
    ("arigat", "arigatou", "ありがとう"), ("ohay", "ohayou", "おはよう"),
    ("yoros", "yoroshiku", "よろしく"), ("kaim", "kaimono", "買い物"),
    ("tomod", "tomodachi", "友達"), ("shuum", "shuumatsu", "週末"),
    ("shas", "shashin", "写真"), ("gak", "gakkou", "学校"), ("kik", "kikan", "期間"),
    ("den", "denwa", "電話"), ("shinb", "shinbun", "新聞"), ("kais", "kaishi", "開始"),
    ("nih", "nihon", "日本"), ("okinaw", "okinawa", "沖縄"), ("kudas", "kudasai", "ください"),
])
func reviewPinnedWordsMatchEnterOnTheFullReading(prefix: String, full: String, word: String) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(prefix, into: composer, taps: taps)
    let pin = try #require(composer.pinned)
    let decoder = LocalDecoder(path: dictionary, english: english)
    let fullKeys = try full.map { try #require(taps[String($0)]) }
    let converted = try await decoder.decode(fullKeys, final: true, commit: true)
    #expect(pin.candidate.surface == word)
    #expect(converted.preedit == pin.candidate.reading)
    #expect(converted.commit == pin.candidate.surface)
}

@MainActor
@Test func additionalCompletionStaysInOrderAndReturnsWithBackspace() async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview("shas", into: composer, taps: taps)
    let before = composer.choices.map(\.text)
    let first = try #require(before.firstIndex(of: "写真"))
    let second = try #require(before.firstIndex(of: "車種"))
    #expect(first < second)
    try await typeForReview("h", into: composer, taps: taps)
    let farther = composer.choices.map(\.text)
    let firstAfter = try #require(farther.firstIndex(of: "写真"))
    let secondAfter = try #require(farther.firstIndex(of: "車種"))
    #expect(firstAfter <= first)
    #expect(secondAfter <= second)
    #expect(firstAfter < secondAfter)
    composer.backspace()
    #expect(composer.keys.map(\.key).joined() == "shas")
    #expect(composer.choices.map(\.text) == before)
}

@MainActor
@Test func additionalCompletionLeavesTheLeadCorrectionAndSpaceSequenceAlone() async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview("arigat", into: composer, taps: taps)
    let shown = composer.choices.map(\.text)
    #expect(Array(shown.prefix(5)) == ["ありがt", "あるがt", "ありがとう", "ありがたい", "有りがt"])
    var cycled: [String] = []
    for _ in 0..<4 {
        composer.nextCandidate()
        cycled.append(composer.markedText)
    }
    #expect(cycled == ["ありがt", "あるがt", "ありがとう", "有りがt"])
    composer.backspace()
    #expect(await composer.commit() == "ありがとう")
}

@MainActor
@Test func theOpenListForComposedKanaLeavesTheAdditionalCompletionInTheStrip() async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview("yoroshi", into: composer, taps: taps)
    let shown = composer.choices.map(\.text)
    #expect(shown.contains("宜しく"))
    composer.setListOpen(true)
    #expect(composer.choices.map(\.text) == shown.filter { $0 != "宜しく" })
    composer.setListOpen(false)
    #expect(composer.choices.map(\.text) == shown)
}

@MainActor
@Test func aNewAdditionalCompletionWaitsForUncomposedKeys() async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview("jagai", into: composer, taps: taps)
    #expect(composer.pinned?.candidate.surface == "じゃがいも")
    #expect(!composer.choices.contains { $0.text == "ジャガイモ" })
    try await typeForReview("m", into: composer, taps: taps)
    #expect(composer.choices.contains { $0.text == "ジャガイモ" })
}

@MainActor
@Test(arguments: [("och", "オチ"), ("sam", "サメ"), ("shashin", "出身"), ("konban", "困難")])
func reviewAdditionalCompletionIsCheckedLikeTheFirst(keys: String, unchecked: String) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(keys, into: composer, taps: taps)
    #expect(composer.additionalPin?.candidate.surface != unchecked)
    // shashin and konban end on a waiting n, so the strip is their reading in full, whose
    // corrections 出身 and 困難 are; they must not come as a completion. The composer drops a
    // completion the strip already holds, so the decoder's own answer is looked at too.
    #expect(composer.current?.extraCompletion?.surface != unchecked)
    #expect(!composer.choices.contains { $0.text == unchecked && [.completion, .extraCompletion].contains($0.source) })
}

@MainActor
@Test(arguments: [
    ("oyasu", ["小安", "おやつ", "お安い"]), ("jite", ["じて", "きて", "時点"]), ("suko", ["すこ", "好き", "少し"]),
])
func reviewAdditionalCompletionAloneStaysBehindTheLeadCorrection(keys: String, lead: [String]) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(keys, into: composer, taps: taps)
    #expect(composer.pinned == nil)
    #expect(Array(composer.choices.prefix(3).map(\.text)) == lead)
}

@MainActor
@Test func reviewAChosenAdditionalCompletionIsForgotten() async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview("a", into: composer, taps: taps)
    let fresh = composer.choices.map(\.text)
    composer.backspace()
    try await typeForReview("arigat", into: composer, taps: taps)
    let index = try #require(composer.choices.firstIndex { $0.text == "ありがたい" })
    #expect(composer.choose(index) == "ありがたい")
    try await typeForReview("a", into: composer, taps: taps)
    #expect(composer.additionalPin == nil)
    #expect(composer.choices.map(\.text) == fresh)
}

@MainActor
@Test func reviewAChosenAdditionalCompletionDoesNotReturnWithBackspace() async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview("jite", into: composer, taps: taps)
    let index = try #require(composer.choices.firstIndex { $0.text == "時点" })
    #expect(composer.choose(index) == "時点")
    for key in "jiteq" {
        composer.type(try #require(taps[String(key)])) { _ in Issue.record("unexpected commit") }
    }
    composer.backspace()
    #expect(composer.additionalPin == nil)
    #expect(!composer.choices.contains { $0.text == "時点" })
}

@MainActor
@Test(arguments: ["yoishokuseika", "yoishokuseikat", "yoishokuseikats"])
func reviewFrontPartsKeepTheirPlacesFromASecondCompletion(keys: String) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(keys, into: composer, taps: taps)
    let shown = composer.choices
    #expect(composer.additionalPin == nil)
    #expect(!shown.contains { $0.text == "よい食生活" })
    #expect(shown.firstIndex { $0.isFront } == 4)
    #expect(shown.filter(\.isFront).prefix(5).map(\.text) == ["良い", "よいしょ", "よい", "より", "よう"])
}

@MainActor
@Test(arguments: [("kikan", "期間"), ("ra-men", "ラーメン"), ("kan", "感")])
func spaceAfterAWaitingNChoosesWhatEnterCommits(keys: String, word: String) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(keys, into: composer, taps: taps)
    let current = try #require(composer.current)
    #expect(current.pending == "n")
    #expect(composer.markedText == bundledTable.compose(keys, final: false).display)
    composer.nextCandidate()
    #expect(composer.markedText == word)
    composer.showMore()
    let deadline = ContinuousClock.now + .seconds(2)
    while !composer.choices.contains(where: { if case .added = $0.source { true } else { false } }), .now < deadline {
        try await Task.sleep(for: .milliseconds(1))
    }
    var added = 0
    for choice in composer.choices {
        switch choice.source {
        case .decoded(let rank): #expect(choice.text == current.candidates[rank].surface, "\(keys)")
        case .added:
            added += 1
            #expect(!choice.text.hasSuffix("n"), "\(keys): \(choice.text)")
        default: break
        }
    }
    #expect(added > 0)
    #expect(await composer.commit() == word)

    let (enter, _) = try reviewComposer()
    try await typeForReview(keys, into: enter, taps: taps)
    #expect(await enter.commit() == word)
}

@MainActor
@Test(arguments: [("kana", "かな"), ("kani", "かに"), ("kanna", "かんあ"), ("kannna", "かんな")])
func keysAfterAWaitingNStillReadAsTyped(keys: String, shown: String) async throws {
    let (composer, taps) = try reviewComposer()
    try await typeForReview(keys, into: composer, taps: taps)
    #expect(composer.markedText == shown)
    #expect(composer.current?.pending == "")
}

private func liveTap(_ key: Character, centers: [String: Tap]) -> Tap {
    centers[String(key)] ?? Tap(key: String(key), x: 0, y: 0)
}

@MainActor
@Test(arguments: ["kikan", "ashitahaame", "gakkouniikimasu", "arigatpu", "goukeide5ten、6500enn。"])
func liveConversionShowsTheRealStripAtEveryPrefix(_ keys: String) async throws {
    let decoder = LocalDecoder(path: dictionary, english: english)
    let (_, centers) = try reviewComposer()
    for end in 1...keys.count {
        let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true })
        composer.setListOpen(end.isMultiple(of: 2))
        for tap in keys.prefix(end).map({ liveTap($0, centers: centers) }) {
            composer.type(tap) { _ in Issue.record("unexpected commit") }
        }
        try await waitForReviewDecode(composer)
        let result = try #require(composer.current)
        let rawLead = result.candidates.first
        let expected = rawLead?.text(pending: result.pending) ?? result.preedit
        let marked = composer.markedText
        #expect(marked == composer.choices.first?.text, "\(keys.prefix(end))")
        if end <= 2 {
            #expect(await composer.commit() == marked, "\(keys.prefix(end))")
            continue
        }
        #expect(marked == expected, "\(keys.prefix(end))")
        let baseline = result.pending == "n" ? result.stripBaseline : result.baseline
        if let rawLead, rawLead.corrected, let baseline, rawLead.surface != baseline.surface {
            #expect(composer.choices.dropFirst().first?.text == baseline.text(pending: result.pending))
        }
        let entered = await composer.commit()
        let keeps = !result.pending.isEmpty && result.pending != "n" && result.finalReading?.tailCompletion == true
            && (result.finalReading?.rivalGap ?? .min) < 3_000
        #expect(entered == (keeps ? expected : result.commit), "\(keys.prefix(end))")
    }
}

@MainActor
@Test func liveConversionKeepsBothAsTypedChoicesTappable() async throws {
    let keys = "kinouhatanoshikattanw"
    let decoder = LocalDecoder(path: dictionary, english: english)
    let (_, centers) = try reviewComposer()
    let input = keys.map { liveTap($0, centers: centers) }
    let final = try await decoder.decode(input, final: true, commit: false)
    #expect(final.candidates.first?.corrected == true)
    for kana in [false, true] {
        let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true })
        for tap in input { composer.type(tap) { _ in Issue.record("unexpected commit") } }
        try await waitForReviewDecode(composer)
        let result = try #require(composer.current)
        let baseline = try #require(result.baseline?.text(pending: result.pending))
        let hiragana = bundledTable.compose(keys, final: true).display
        #expect(hiragana != baseline)
        let expected = kana ? hiragana : baseline
        #expect(composer.markedText == composer.choices.first?.text)
        let choice = try #require(composer.choices.firstIndex { $0.text == expected && $0.enabled && !$0.isFront })
        #expect(composer.choose(choice) == expected)
        #expect(!composer.isComposing)
    }
}

@MainActor
@Test func liveConversionDevLatency() async throws {
    guard ProcessInfo.processInfo.environment["LIVE_CONVERSION_DEV_LATENCY"] == "1" else { return }
    let sampleFile = data.deletingLastPathComponent().appending(path: "eval/data/synthetic.jsonl")
    let lines = try String(contentsOf: sampleFile, encoding: .utf8).split(separator: "\n")
    let rows = try lines.compactMap { line -> [Tap]? in
        let row = try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any]
        guard row?["split"] as? String == "dev" else { return nil }
        let keys = try #require(row?["keys"] as? [[Any]])
        return try keys.map { tuple in
            Tap(key: try #require(tuple[0] as? String),
                x: try #require(tuple[1] as? Double), y: try #require(tuple[2] as? Double))
        }
    }
    let input = rows.enumerated().filter { $0.offset.isMultiple(of: 73) }.map(\.element)
    let off = LocalDecoder(path: dictionary, ngram: ngram, english: english)
    let on = LocalDecoder(path: dictionary, ngram: ngram, english: english)
    for decoder in [off, on] { _ = try await decoder.decode([], final: false, commit: false) }

    for round in 0..<6 {
        var times: [[Double]] = [[], []]
        for (index, sentence) in input.enumerated() {
            for enabled in (round + index).isMultiple(of: 2) ? [false, true] : [true, false] {
                let composer = Composer(client: enabled ? on : off, table: bundledTable, liveConversion: { enabled })
                for key in sentence {
                    let start = ContinuousClock.now
                    let (text, ms) = await withCheckedContinuation { continuation in
                        composer.onChange = {
                            let text = composer.markedText
                            if composer.current != nil || composer.error != nil {
                                composer.onChange = {}
                                continuation.resume(returning: (text, (ContinuousClock.now - start) / .milliseconds(1)))
                            }
                        }
                        composer.type(key) { _ in Issue.record("unexpected commit") }
                    }
                    times[enabled ? 1 : 0].append(ms)
                    if enabled { #expect(text == composer.choices.first?.text) }
                }
            }
        }
        for (mode, batch) in times.enumerated() {
            let sorted = batch.sorted()
            let mean = batch.reduce(0, +) / Double(batch.count)
            let p95 = sorted[Int((0.95 * Double(sorted.count)).rounded(.up)) - 1]
            print("LIVE_LATENCY round=\(round + 1) enabled=\(mode == 1) count=\(batch.count) mean_ms=\(mean) p95_ms=\(p95)")
        }
    }
}

@MainActor
@Test(arguments: [false, true])
func japaneseCapitalProtectsTheLatinRunThroughTheRealDecoder(live: Bool) async throws {
    let decoder = LocalDecoder(path: dictionary, english: english)
    let (_, centers) = try reviewComposer()
    func input(_ keys: String) -> [Tap] {
        keys.map { ch in
            let center = centers[String(ch).lowercased()]
            return Tap(key: String(ch), x: center?.x ?? 0, y: center?.y ?? 0)
        }
    }
    let cases = [
        ("Wi-Fi", "Wi-Fi", "Wi-Fi"),
        ("Amazon", "Amazon", "Amazon"),
        ("neApple。kana", "Apple", "ねApple。かな"),
        ("kaWi‐Fi、ne", "Wi-Fi", "かWi-Fi、ね")
    ]
    for (keys, run, preedit) in cases {
        let composer = Composer(client: decoder, table: bundledTable, liveConversion: { live })
        let strokes = input(keys)
        for tap in strokes {
            composer.type(tap) { _ in Issue.record("unexpected commit") }
            let expected = bundledTable.compose(composer.keys.map(\.key).joined(), final: false).display
            if !live { #expect(composer.markedText == expected) }
            try await waitForReviewDecode(composer)
        }
        let result = try #require(composer.current)
        let text = try #require(result.commit)
        #expect(text.contains(run))
        #expect(result.preedit == preedit)
        if preedit == run {
            #expect(text == run)
            #expect(composer.choices.first?.text == run)
        }
        #expect(result.front.isEmpty)
        #expect(result.commitLearn == nil)
        #expect(result.candidates.allSatisfy { $0.surface.contains(run) && $0.learn == nil })
        #expect(try await decoder.more(strokes, after: nil, final: false, limit: 20).allSatisfy { $0.surface.contains(run) })
        if live {
            #expect(composer.markedText == composer.choices.first?.text)
            #expect(composer.markedText.contains(run))
        }
        #expect(await composer.commit() == text)

        // A Backspace within an explicit run removes one literal key, including lowercase.
        let base = input("ka" + run)
        for tap in base { composer.type(tap) { _ in Issue.record("unexpected commit") } }
        try await waitForReviewDecode(composer)
        composer.backspace()
        #expect(composer.keys == Array(base.dropLast()))
        if !live { #expect(composer.markedText == "か" + run.dropLast()) }
    }
}

@MainActor
@Test func japaneseCapitalKeepsThePendingLiveSuffixLiteral() async throws {
    let fake = FakeDecoder()
    fake.dropsCancelled = true
    let composer = Composer(client: fake, table: bundledTable, liveConversion: { true })
    composer.type(Tap(key: "A", x: 0, y: 0)) { _ in Issue.record("unexpected commit") }
    await fake.sent(1)
    fake.release()
    try await waitForReviewDecode(composer)
    let prefix = try #require(composer.choices.first?.text)
    // The real answer has not come yet. A kana conversion of "a" here would flash "あ".
    composer.type(Tap(key: "a", x: 0, y: 0)) { _ in Issue.record("unexpected commit") }
    #expect(composer.current == nil)
    #expect(composer.markedText == prefix + "a")
    await fake.sent(2)
    fake.release()
    try await waitForReviewDecode(composer)
}

@MainActor
@Test func shortLiveConversionKeepsJAtOffCentreTaps() async throws {
    let decoder = LocalDecoder(path: dictionary, english: english)
    // N5b's sampled j taps, in Japanese layout units.
    let samples = [
        (6.748, 3.756), (6.568, 3.011), (6.433, 3.151), (6.478, 3.110),
        (6.998, 3.733), (6.718, 3.514), (6.844, 2.910), (6.712, 3.636),
        (6.310, 3.301), (6.885, 3.088), (6.806, 2.922), (6.499, 2.910),
        (6.490, 3.604), (6.091, 3.093), (6.933, 3.011), (6.433, 3.492)
    ]
    for (x, y) in samples {
        let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true })
        composer.type(Tap(key: "j", x: x, y: y)) { _ in Issue.record("unexpected commit") }
        try await waitForReviewDecode(composer)
        #expect(composer.markedText == "j", "tap \(x), \(y)")
        let entered = await composer.commit()
        #expect(entered == "j", "tap \(x), \(y)")
    }
}

/// Runs the real decoder after the given word without first typing it on every trial.
private struct ShortContextDecoder: Decoding {
    let decoder: LocalDecoder
    let word: DecodeResult.Word?
    let lessons = StubDecoder.Log()
    var closesTrailingSymbols: Bool { decoder.closesTrailingSymbols }

    func decode(_ keys: [Tap], after: DecodeResult.Word?, rest: Bool, final: Bool, commit: Bool) async throws -> DecodeResult {
        try await decoder.decode(keys, after: after ?? word, rest: rest, final: final, commit: commit)
    }

    func more(_ keys: [Tap], after: DecodeResult.Word?, final: Bool, limit: Int) async throws -> [DecodeResult.Candidate] {
        try await decoder.more(keys, after: after ?? word, final: final, limit: limit)
    }

    func learn(_ token: String, picked: Bool) {
        lessons.add("\(picked) \(token)")
        decoder.learn(token, picked: picked)
    }
    func learn(reading: String, surface: String, gap: Int64) {
        lessons.add("\(reading) \(surface) \(gap)")
        decoder.learn(reading: reading, surface: surface, gap: gap)
    }
    func learn(sentence tokens: [String], keys: [Tap], after: DecodeResult.Word?) {
        lessons.add(tokens.joined(separator: " "))
        decoder.learn(sentence: tokens, keys: keys, after: after ?? word)
    }
}

@MainActor
@Test(arguments: [nil, DecodeResult.Word(reading: "きょう", surface: "今日"),
                  DecodeResult.Word(reading: "を", surface: "を")])
func shortLiveConversionUsesOnlyObservedLettersAfterAnyWord(_ word: DecodeResult.Word?) async throws {
    let url = testsDir.deletingLastPathComponent().appending(path: "Keyboard/layout.json")
    let layout = try JSONDecoder().decode(KeyboardLayout.self, from: Data(contentsOf: url))
    let keys = Dictionary(uniqueKeysWithValues: layout.layers["ja"]!.filter { $0.kind == .char }.map { ($0.id, $0) })
    let alphabet = Array("abcdefghijklmnopqrstuvwxyz").map(String.init)
    let sequences = alphabet + alphabet.flatMap { head in alphabet.map { head + $0 } }
    // Fractions of the hit rectangle: the centre and each corner just inside the boundary.
    let points = [(0.5, 0.5), (0.05, 0.05), (0.95, 0.05), (0.95, 0.95), (0.05, 0.95)]
    let client = ShortContextDecoder(decoder: LocalDecoder(path: dictionary, english: english), word: word)
    var checked = 0
    for (index, letters) in sequences.enumerated() {
        let romanized = bundledTable.compose(letters, final: true).display
        // In this alphabet, only an unfinished geminate begins with っ in two keys.
        let expected = romanized.hasPrefix("っ") ? letters : romanized
        for sample in points.indices {
            let plan = letters.enumerated().map { offset, letter in
                let id = String(letter)
                let hit = keys[id]!.hit
                let point = points[(sample + (offset == 0 ? 0 : index)) % points.count]
                return Tap(key: id, x: hit.x + hit.w * point.0, y: hit.y + hit.h * point.1)
            }
            let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
            for tap in plan { composer.type(tap) { _ in Issue.record("unexpected commit") } }
            try await waitForReviewDecode(composer)

            let reply = try #require(composer.current)
            let lead = try #require(composer.choices.first)
            #expect(composer.markedText == lead.text, "\(letters), sample \(sample)")
            if case .decoded(let at) = lead.source {
                let candidate = reply.candidates[at]
                #expect(!candidate.corrected, "\(letters), sample \(sample)")
                let reading = candidate.english ? candidate.reading : candidate.reading + (candidate.pending ?? reply.pending)
                #expect(reading == (candidate.english ? letters : expected), "\(letters), sample \(sample)")
            } else {
                #expect(lead.text == expected, "\(letters), sample \(sample)")
            }
            if letters == expected {
                #expect(lead.text == letters, "\(letters), sample \(sample)")
            }
            if letters == "n" { #expect(lead.text == "ん") }
            let entered = await composer.commit()
            #expect(entered == lead.text, "\(letters), sample \(sample)")
            checked += 1
        }
    }
    #expect(checked == 3_510)
    print("SHORT context=\(word?.surface ?? "none") samples=\(checked)")
}

@MainActor
@Test func shortLiveConversionKeepsThePickedEnglishSpelling() async throws {
    let learning = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString, directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: learning, withIntermediateDirectories: true)
    defer { try? FileManager.default.trashItem(at: learning, resultingItemURL: nil) }
    let decoder = LocalDecoder(path: dictionary, learning: learning, english: english)
    let (_, centers) = try reviewComposer()
    let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true })
    try await typeForReview("ok", into: composer, taps: centers)
    let choice = try #require(composer.choices.firstIndex { $0.text == "OK" })
    #expect(composer.choose(choice) == "OK")
    try await typeForReview("ok", into: composer, taps: centers)
    #expect(composer.markedText == "OK")
    #expect(await composer.commit() == "OK")
}

@MainActor
@Test func shortLiveConversionKeepsExplicitShiftLetters() async throws {
    let decoder = LocalDecoder(path: dictionary, english: english)
    let (_, centers) = try reviewComposer()
    for capital in "ABCDEFGHIJKLMNOPQRSTUVWXYZ" {
        for keys in [String(capital), "\(capital)a", "k\(capital)", "n\(capital)"] {
            let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true })
            for key in keys { composer.type(liveTap(key, centers: centers)) { _ in Issue.record("unexpected commit") } }
            try await waitForReviewDecode(composer)
            let typed = bundledTable.compose(keys, final: true).display
            let originalLatin = String(keys.drop { $0 != capital })
            let field = composer.markedText
            #expect(field.hasSuffix(originalLatin))
            #expect(field == composer.choices.first?.text)
            if let lead = composer.choices.first, case .decoded(let index) = lead.source {
                let answer = try #require(composer.current)
                #expect(answer.candidates[index].reading == typed)
            } else {
                #expect(field == typed)
            }
            #expect(await composer.commit() == field)
        }
    }
}

@MainActor
@Test func shortLiveConversionHeadGesturesTeachTheSameLesson() async throws {
    let (_, centers) = try reviewComposer()
    let alphabet = Array("abcdefghijklmnopqrstuvwxyz").map(String.init)
    let inputs = alphabet + alphabet.flatMap { a in alphabet.map { a + $0 } }
    let clients = (0..<3).map { _ in
        ShortContextDecoder(decoder: LocalDecoder(path: dictionary, english: english), word: nil)
    }
    for keys in inputs {
        var commits: [String?] = []
        var lessons: [[String]] = []
        for (gesture, client) in clients.enumerated() {
            let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
            try await typeForReview(keys, into: composer, taps: centers)
            let prior = client.lessons.all.count
            if gesture == 1 { composer.nextCandidate() }
            let selection = gesture == 2 ? 0 : (composer.selected >= 0 ? composer.selected : nil)
            #expect(composer.recordedChoice(selection) == nil, "keys=\(keys), gesture=\(gesture)")
            if gesture == 2 {
                commits.append(composer.choose(0))
            } else {
                commits.append(await composer.commit())
            }
            lessons.append(Array(client.lessons.all.dropFirst(prior)))
        }
        #expect(commits.dropFirst().allSatisfy { $0 == commits[0] }, "keys=\(keys)")
        #expect(lessons.dropFirst().allSatisfy { $0 == lessons[0] }, "keys=\(keys)")
        for live in [true, false] {
            var next: [[String]] = []
            for client in clients {
                let composer = Composer(client: client, table: bundledTable, liveConversion: { live })
                try await typeForReview(keys, into: composer, taps: centers)
                let field = composer.markedText
                let choices = composer.choices.map(\.text)
                next.append([field, await composer.commit()] + choices)
            }
            #expect(next.dropFirst().allSatisfy { $0 == next[0] }, "keys=\(keys), live=\(live)")
        }
    }
    print("SHORT-GESTURES inputs=\(inputs.count) gestures=3 retryModes=2")
}

@MainActor
@Test func liveTypedFirstKeepsTheObservedJAndKaaThroughEnter() async throws {
    let suite = "typed-first-steps.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    defaults.set(true, forKey: "liveConversion")
    let decoder = LocalDecoder(path: dictionary, english: english, defaults: defaults)
    let (_, centers) = try reviewComposer()
    for (keys, text) in [("j", "j"), ("kaa", "かあ")] {
        for dy in [-0.4, 0, 0.4] {
            for dx in [-0.35, 0, 0.35] {
                let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true })
                for key in keys {
                    let center = try #require(centers[String(key)])
                    let tap = Tap(key: center.key, x: center.x + dx, y: center.y + dy)
                    composer.type(tap) { _ in Issue.record("unexpected commit") }
                }
                try await waitForReviewDecode(composer)
                #expect(composer.markedText == text)
                #expect(await composer.commit() == text)
            }
        }
    }
}

@MainActor
@Test func liveTypedFirstClosesTrailingSymbolsAsEnterWould() async throws {
    let suite = "typed-first-symbols.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    defaults.set(true, forKey: "liveConversion")
    let decoder = LocalDecoder(path: dictionary, english: english, defaults: defaults)
    let (_, centers) = try reviewComposer()
    let contexts: [DecodeResult.Word?] = [nil, .init(reading: "きょう", surface: "今日")]
    let endings = ["kaa", "kaaa", "nee", "kaar", "ohay", "kikann", "shimas"]
    let inputs = endings + ["sou", "ima", "doko"].flatMap { prefix in endings.prefix(3).map { prefix + $0 } }
        + ["j", "ks", "ky", "tt", "ka", "n", "nn", "ok", "du", "gyuunyu", "ohayougozaimas", "Amazon"]
    let marks = ["。", "、", "！", "？", ".", ",", "!", "?", "‐", "。！"]
    for word in contexts {
        let client = ShortContextDecoder(decoder: decoder, word: word)
        for keys in inputs {
            let base = Composer(client: client, table: bundledTable, liveConversion: { true })
            let taps = try keys.map { key in
                let center = try #require(centers[String(key).lowercased()])
                return Tap(key: String(key), x: center.x, y: center.y)
            }
            for tap in taps { base.type(tap) { _ in Issue.record("unexpected commit") } }
            try await waitForReviewDecode(base)
            let baseCommit = await base.commit()
            for mark in marks {
                let observed = taps + mark.map { Tap(key: String($0), x: 0, y: 0) }
                let expected = baseCommit + String(mark.map(Literal.text))
                let label = "\(keys)\(mark) after \(word?.surface ?? "BOS")"

                let marked = Composer(client: client, table: bundledTable, liveConversion: { true })
                for tap in observed { marked.type(tap) { _ in Issue.record("unexpected commit") } }
                try await waitForReviewDecode(marked)
                #expect(marked.markedText == expected, "\(label)")
                #expect(marked.choices.first?.text == expected, "\(label)")
                #expect(await marked.commit() == expected, "\(label)")
                if keys == "j", mark == "。" { #expect(expected == "j。") }
                if keys == "kaa", mark == "。" { #expect(expected == "かあ。") }
                if keys == "soukaa", mark == "！" { #expect(expected == "そうかあ！") }

                if mark == "。" {
                    let quick = Composer(client: client, table: bundledTable, liveConversion: { true })
                    for tap in observed { quick.type(tap) { _ in Issue.record("unexpected commit") } }
                    #expect(await quick.commit() == expected, "\(label) before replies")
                }
            }
        }
    }
}

@MainActor
@Test func typingAfterATrailingSymbolCommitsTheClosedReading() async throws {
    let suite = "typed-first-3d.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    defaults.set(true, forKey: "liveConversion")
    let decoder = LocalDecoder(path: dictionary, english: english, defaults: defaults)
    let (_, centers) = try reviewComposer()
    var inserted = ""
    let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true },
                            textBefore: { inserted })
    try await typeForReview("kaa", into: composer, taps: centers)
    composer.type(Tap(key: "、", x: 0, y: 0)) { _ in Issue.record("premature commit") }
    try await waitForReviewDecode(composer)
    let next = try #require(centers["s"])
    if let text = await composer.commitBeforeTyping(next) { inserted += text }
    composer.type(next) { inserted += $0 }
    composer.backspace()
    #expect(!composer.isComposing)
    #expect(inserted == "かあ、")
    try await typeForReview("sou", into: composer, taps: centers)
    #expect(inserted == "かあ、")
    #expect(composer.keys.map(\.key).joined() == "sou")
    #expect(composer.current?.candidates.first?.reading == "そう")
    for _ in 0..<3 { composer.backspace() }
    #expect(composer.keys.isEmpty)
    #expect(!composer.isComposing)
    #expect(inserted == "かあ、")
}

@MainActor
@Test func leadingSymbolsDoNotUseTheShortReadingBudget() async throws {
    let suite = "typed-first-leading.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    defaults.set(true, forKey: "liveConversion")
    let client = LocalDecoder(path: dictionary, english: english, defaults: defaults)
    let (_, centers) = try reviewComposer()
    for opener in ["「", "（"] {
        for (keys, expected) in [("j", "j"), ("tt", "tt"), ("kaa", "かあ"), ("soukaa", "そうかあ")] {
            for closer in ["", "。", "」"] {
                let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
                composer.type(Tap(key: opener, x: 0, y: 0)) { _ in Issue.record("unexpected commit") }
                try await typeForReview(keys, into: composer, taps: centers)
                if !closer.isEmpty {
                    composer.type(Tap(key: closer, x: 0, y: 0)) { _ in Issue.record("unexpected commit") }
                    try await waitForReviewDecode(composer)
                }
                let text = opener + expected + closer
                #expect(composer.markedText == text)
                #expect(composer.choices.first?.text == text)
                #expect(await composer.commit() == text)
            }
        }
    }
}

@MainActor
@Test func symbolCommitKeepsTheShortN() async throws {
    let suite = "typed-first-short-n.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    defaults.set(true, forKey: "liveConversion")
    let client = LocalDecoder(path: dictionary, english: english, defaults: defaults)
    let (_, centers) = try reviewComposer()
    var inserted = ""
    let composer = Composer(client: client, table: bundledTable, liveConversion: { true },
                            textBefore: { inserted })
    try await typeForReview("n", into: composer, taps: centers)
    composer.type(Tap(key: "、", x: 0, y: 0)) { _ in Issue.record("unexpected commit") }
    try await waitForReviewDecode(composer)
    composer.backspace()
    #expect(composer.keys.map(\.key).joined() == "n")
    #expect(composer.markedText == "ん")
    composer.type(Tap(key: "、", x: 0, y: 0)) { _ in Issue.record("unexpected commit") }
    let next = try #require(centers["a"])
    inserted = try #require(await composer.commitBeforeTyping(next))
    #expect(inserted == "ん、")
    composer.type(next) { _ in Issue.record("unexpected commit") }
    try await waitForReviewDecode(composer)
    #expect(composer.keys == [next])
}

@MainActor
@Test func symbolAndEnterGiveTheSameProbesAfterRealLearning() async throws {
    let suite = "typed-first-symbol-learning.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    defaults.set(true, forKey: "liveConversion")
    let (_, centers) = try reviewComposer()
    var variants: [[String]] = []
    for automatic in [false, true] {
        let decoder = LocalDecoder(path: dictionary, english: english, defaults: defaults)
        let seeded = ShortContextDecoder(decoder: decoder, word: .init(reading: "いえ", surface: "家"))
        let lesson = Composer(client: seeded, table: bundledTable, liveConversion: { true })
        try await typeForReview("kaa", into: lesson, taps: centers)
        let pick = try #require(lesson.choices.firstIndex { $0.text == "家あ" })
        #expect(lesson.choose(pick) == "家あ")

        var inserted = ""
        let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true },
                                textBefore: { inserted })
        try await typeForReview("kaa", into: composer, taps: centers)
        composer.type(Tap(key: "、", x: 0, y: 0)) { _ in Issue.record("premature commit") }
        try await waitForReviewDecode(composer)
        let next = try #require(centers["s"])
        if automatic {
            inserted += try #require(await composer.commitBeforeTyping(next))
        } else {
            inserted += await composer.commit()
        }
        #expect(inserted == "家あ、")
        try await typeForReview("sou", into: composer, taps: centers)
        inserted += await composer.commit()

        var snapshot = [inserted]
        for keys in ["kaa", "sou", "kikan"] {
            let taps = try keys.map { try #require(centers[String($0)]) }
            let result = try await decoder.decode(taps, final: false, commit: true)
            snapshot += result.candidates.map { "\($0.surface)|\($0.reading)|\($0.corrected)|\($0.learn ?? "")" }
        }
        variants.append(snapshot)
    }
    #expect(variants[0] == variants[1])
}


@MainActor
@Test func souFollowsTheCommaInBothCommitPaths() async throws {
    let suite = "typed-first-comma-context.\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    defaults.set(true, forKey: "liveConversion")
    let (_, centers) = try reviewComposer()
    for (autoCommitSymbols, automatic) in [(false, false), (true, false), (true, true)] {
        let client = LocalDecoder(path: dictionary, english: english, defaults: defaults)
        var inserted = ""
        let composer = Composer(client: client, table: bundledTable, liveConversion: { true },
                                autoCommitSymbols: { autoCommitSymbols }, textBefore: { inserted })
        try await typeForReview("kaa", into: composer, taps: centers)
        composer.type(Tap(key: "、", x: 0, y: 0)) { _ in Issue.record("premature commit") }
        try await waitForReviewDecode(composer)
        let next = try #require(centers["s"])
        inserted = try #require(automatic ? await composer.commitBeforeTyping(next) : await composer.commit())
        #expect(inserted == "かあ、")
        try await typeForReview("sou", into: composer, taps: centers)
        #expect(composer.markedText == "そう")
        #expect(composer.choices.first?.text == "そう")
        #expect(await composer.commit() == "そう")
    }
}

@Test func crossUnitTranspositionFollowsLiveConversionOnOneDecoder() async throws {
    let suite = "typo-cross-unit-\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let decoder = LocalDecoder(path: dictionary, english: english, defaults: defaults)
    let disabled = LocalDecoder(path: dictionary, english: english, defaults: defaults, typedFirstSteps: 15)
    let before = try await decoder.decode(taps("kraa"), final: false, commit: true)
    #expect(before.commit != "から")
    defaults.set(true, forKey: "liveConversion")
    let on = try await decoder.decode(taps("kraa"), final: false, commit: true)
    #expect(on.candidates.first?.surface == "から")
    #expect(on.commit == "から")
    #expect(on.finalReading?.tailCompletion == false)
    #expect(try await disabled.decode(taps("kraa"), final: false, commit: true).commit != "から")
    #expect(try await decoder.decode(taps("kaar"), final: false, commit: true).commit == "から")
    #expect(try await decoder.decode(taps("kaa"), final: false, commit: true).commit == "かあ")
    defaults.set(false, forKey: "liveConversion")
    let after = try await decoder.decode(taps("kraa"), final: false, commit: true)
    #expect(after.candidates.map(\.surface) == before.candidates.map(\.surface))
    #expect(after.commit == before.commit)
}

private let emoticons = data.appending(path: "mozc/emoticon.tsv")

private struct KaomojiReading {
    let reading: String
    let keys: String
    let faces: [String]
}

/// Use the source TSV and Swift's romaji table to make the expectations independently of Rust.
private func kaomojiReadings() throws -> [KaomojiReading] {
    let source = try String(contentsOf: emoticons, encoding: .utf8)
    let roman = try String(contentsOf: testsDir.deletingLastPathComponent().appending(path: "Keyboard/romaji.tsv"),
                           encoding: .utf8)
    var spellings: [String: [String]] = [:]
    for line in roman.split(separator: "\n") {
        let fields = line.split(separator: "\t", omittingEmptySubsequences: false)
        guard fields.count == 2, fields[0].allSatisfy({ $0 == "-" || ($0.isASCII && $0.isLowercase) }) else { continue }
        spellings[String(fields[1]), default: []].append(String(fields[0]))
    }
    let rules = spellings.sorted { $0.key.count == $1.key.count ? $0.key < $1.key : $0.key.count > $1.key.count }
    func spell(_ remaining: Substring, _ prefix: String, _ reading: String) -> String? {
        if remaining.isEmpty {
            return bundledTable.compose(prefix, final: true).display == reading ? prefix : nil
        }
        if let first = remaining.first, first.isPunctuation || first.isSymbol {
            return spell(remaining.dropFirst(), prefix + String(first), reading)
        }
        for (kana, options) in rules where remaining.hasPrefix(kana) {
            for option in options.sorted(by: { $0.count == $1.count ? $0 < $1 : $0.count < $1.count }) {
                if let result = spell(remaining.dropFirst(kana.count), prefix + option, reading) {
                    return result
                }
            }
        }
        return nil
    }
    var pairs: [String: [String]] = [:]
    for line in source.split(separator: "\n").dropFirst() {
        let fields = line.split(separator: "\t")
        for key in fields[1].split(separator: " ") {
            let reading = String(key)
            let face = String(fields[0])
            if !pairs[reading, default: []].contains(face) { pairs[reading, default: []].append(face) }
        }
    }
    return try pairs.keys.sorted().map { reading in
        KaomojiReading(reading: reading, keys: try #require(spell(reading[...], "", reading), "\(reading)"),
                        faces: pairs[reading]!)
    }
}

@Test func allKaomojiReadingsAreOfferedFromTheTable() async throws {
    let decoder = LocalDecoder(path: dictionary, kaomoji: emoticons.path)
    let readings = try kaomojiReadings()
    try #require(!readings.isEmpty)
    for (index, reading) in readings.enumerated() {
        _ = try await decoder.decode(taps(reading.keys), final: false, commit: false)
        let offered = try await decoder.more(taps(reading.keys), after: nil, final: false, limit: 40)
        let faces = offered.filter { $0.kaomoji == true }
        #expect(faces.map(\.surface) == reading.faces, "\(reading.keys)")
        #expect(faces.allSatisfy { $0.learn == nil && $0.lastWord == nil })
        guard index.isMultiple(of: 17) || reading.keys.contains(where: { !$0.isASCII }) else { continue }
        let after = DecodeResult.Word(reading: "を", surface: "を")
        let marked = try await decoder.more(taps(reading.keys + "！"), after: after, final: false, limit: 40)
        #expect(marked.filter { $0.kaomoji == true }.map(\.surface) == reading.faces.map { $0 + "！" })
        let pending = try await decoder.more(taps(reading.keys + "k"), after: after, final: false, limit: 40)
        #expect(!pending.contains { $0.kaomoji == true })
    }
}

@Test func kaomojiKeepUnmatchedTrailingMarks() async throws {
    let marked = try kaomojiReadings().compactMap { entry -> (KaomojiReading, String)? in
        let marks = String(entry.reading.reversed().prefix { $0.isPunctuation || $0.isSymbol }.reversed())
        return marks.isEmpty ? nil : (entry, marks)
    }
    try #require(!marked.isEmpty)

    let decoder = LocalDecoder(path: dictionary, kaomoji: emoticons.path)
    for (entry, registered) in marked {
        let different = try #require([("z-", "〜"), ("！", "！")].first { !registered.contains($0.1) })
        let prefixes = registered.indices.map { String(registered[..<$0]) }
        let variants = prefixes.map { ($0, $0) } + [different, (registered, "")]
        let body = entry.keys.dropLast(registered.count)
        for (typedKeys, keptMarks) in variants {
            let keys = String(body) + typedKeys
            _ = try await decoder.decode(taps(keys), final: false, commit: false)
            let choices = try await decoder.more(taps(keys), after: nil, final: false, limit: 40)
            let faces = choices.filter { $0.kaomoji == true }.map(\.surface)
            let expected = entry.faces.map { $0 + keptMarks }
            #expect(faces == expected, "\(entry.reading): \(keys)")
        }
    }
}

private func catalogFaces() throws -> [String] {
    let source = try String(contentsOf: emoticons, encoding: .utf8)
    var seen = Set<String>()
    return try source.split(separator: "\n").dropFirst().compactMap { row -> String? in
        let surface = String(try #require(row.split(separator: "\t").first))
        return seen.insert(surface).inserted ? surface : nil
    }
}

@Test func kaomojiCatalogReturnsEveryFaceInTableOrder() async throws {
    let catalog = try catalogFaces()
    try #require(catalog.count == 437)
    let decoder = LocalDecoder(path: dictionary, kaomoji: emoticons.path)
    _ = try await decoder.decode(taps("kaomoji"), final: false, commit: false)
    let word = DecodeResult.Word(reading: "は", surface: "は")
    for context in [nil, word] {
        for (keys, expected) in [("kaomoji", catalog), ("kaomoji！", catalog.map { $0 + "！" }),
                                 ("kaomjoi", []), ("kaomji", []), ("kaomojik", []),
                                 ("kao", []), ("warai", [])] {
            let choices = try await decoder.more(taps(keys), after: context, final: false, limit: 40)
            let faces = choices.filter { $0.kaomoji == true }
            #expect(faces.map(\.surface) == expected, "\(keys), \(String(describing: context))")
            #expect(faces.allSatisfy { $0.learn == nil && $0.lastWord == nil })
        }
    }
}

@MainActor
private func kaomojiComposer(
    _ client: LocalDecoder, live: Bool, keys: String, before: @escaping () -> String? = { nil }
) async throws -> Composer {
    let composer = Composer(client: client, table: bundledTable, liveConversion: { live }, textBefore: before)
    let url = testsDir.deletingLastPathComponent().appending(path: "Keyboard/layout.json")
    let layout = try JSONDecoder().decode(KeyboardLayout.self, from: Data(contentsOf: url))
    var centers: [String: Tap] = [:]
    for layer in ["ja", "ja-numbers", "ja-symbols"] {
        for key in layout.layers[layer] ?? [] where key.kind == .char {
            let text = layer == "ja" ? key.id : Literal.composed(key.id)
            centers[text] = Tap(key: text, x: key.cap.x + key.cap.w / 2, y: key.cap.y + key.cap.h / 2)
        }
    }
    for key in keys {
        composer.type(try #require(centers[String(key)])) { _ in Issue.record("unexpected commit") }
        try await waitForReviewDecode(composer)
    }
    return composer
}

@Test @MainActor func kaomojiOnlyAppendToTheOpenList() async throws {
    let readings = try kaomojiReadings()
    let spellings = readings.filter { $0.keys.allSatisfy(\.isASCII) }
    for live in [false, true] {
        let ordinary = LocalDecoder(path: dictionary, english: english,
                                    settings: .init(rerank: false, liveConversion: live))
        let faces = LocalDecoder(path: dictionary, english: english,
                                 settings: .init(rerank: false, liveConversion: live), kaomoji: emoticons.path)
        let inputs = ["kaomoji"] + stride(from: 0, to: spellings.count, by: 9).map { spellings[$0].keys }
        for keys in inputs {
            for suffix in ["", "k", "！"] {
                let original = try await kaomojiComposer(ordinary, live: live, keys: keys + suffix)
                let added = try await kaomojiComposer(faces, live: live, keys: keys + suffix)
                #expect(added.markedText == original.markedText, "\(keys + suffix)")
                let expectedEnter = await original.settledEnter()
                #expect(await added.settledEnter().text == expectedEnter.text, "\(keys + suffix)")
                #expect(added.choices == original.choices, "\(keys + suffix)")
                await original.settledList()
                await added.settledList()
                #expect(added.choices.starts(with: original.choices), "\(keys + suffix)")
                original.setListOpen(false)
                added.setListOpen(false)
                #expect(added.choices == original.choices, "\(keys + suffix)")
            }
        }
    }
}

@Test @MainActor func kaomojiTapAndSpaceCommitTheShownTextWithoutPromotion() async throws {
    let readings = try kaomojiReadings().filter { $0.keys.allSatisfy(\.isASCII) }
    let lastFace = try #require(catalogFaces().last)
    let catalogLast = KaomojiReading(reading: "かおもじ", keys: "kaomoji", faces: [lastFace])
    let samples = [catalogLast] + stride(from: 1, to: readings.count, by: 17).map { readings[$0] }
    for live in [false, true] {
        let client = LocalDecoder(path: dictionary, english: english,
                                  settings: .init(rerank: false, liveConversion: live), kaomoji: emoticons.path)
        for reading in samples {
            var committed = "前。"
            let before = { () -> String? in committed }
            let original = try await kaomojiComposer(client, live: live, keys: reading.keys, before: before)
            let field = original.markedText
            let enter = await original.settledEnter()
            let choices = original.choices
            let face = try #require(reading.faces.last)
            for space in [false, true, false, true] {
                let composer = try await kaomojiComposer(client, live: live, keys: reading.keys, before: before)
                #expect(composer.markedText == field, "\(reading.keys)")
                #expect(await composer.settledEnter().text == enter.text, "\(reading.keys)")
                #expect(composer.choices == choices, "\(reading.keys)")
                await composer.settledList()
                let at = try #require(composer.choices.lastIndex { $0.text == face }, "\(reading.keys)")
                let inserted: String?
                if space {
                    composer.setListOpen(false)
                    #expect(!composer.choices.contains { $0.text == face })
                    var visited = Set<Int>()
                    while composer.markedText != face, visited.insert(composer.selected).inserted {
                        composer.nextCandidate()
                    }
                    #expect(composer.markedText == face)
                    inserted = await composer.commit()
                } else {
                    inserted = composer.choose(at)
                }
                #expect(inserted == face, "\(reading.keys)")
                committed += inserted ?? ""
            }
            let again = try await kaomojiComposer(client, live: live, keys: reading.keys, before: before)
            #expect(again.markedText == field)
            #expect(await again.settledEnter().text == enter.text)
            #expect(again.choices == choices)
        }
    }
}

private func facesForGestures(_ keys: String) throws -> [String] {
    if keys == "kaomoji" { return try catalogFaces() }
    return try #require(kaomojiReadings().first { $0.keys == keys }).faces
}

@MainActor
@Test(arguments: ["age", "kaomoji"])
func kaomojiSpaceReachesTheFaceWithoutOpeningTheList(keys: String) async throws {
    let expected = try #require(facesForGestures(keys).first) + "！"
    for live in [false, true] {
        let client = LocalDecoder(path: dictionary, english: english,
                                  settings: .init(rerank: false, liveConversion: live), kaomoji: emoticons.path)
        let composer = try await kaomojiComposer(client, live: live, keys: keys + "！")
        var visited = Set<Int>()
        while composer.markedText != expected, visited.insert(composer.selected).inserted {
            composer.nextCandidate()
            await composer.settledMore()
        }
        try #require(composer.markedText == expected, "\(keys), live: \(live)")
        #expect(await composer.commit() == expected)
    }
}

@MainActor
@Test(arguments: ["age", "kaomoji"])
func kaomojiStaysOutOfTheClosedStripAfterALeadingSymbol(keys: String) async throws {
    let expected = try facesForGestures(keys).map { "！" + $0 }
    let settings = LocalDecoder.Settings(rerank: false, liveConversion: true)
    let plain = LocalDecoder(path: dictionary, english: english, settings: settings)
    let client = LocalDecoder(path: dictionary, english: english, settings: settings, kaomoji: emoticons.path)
    let original = try await kaomojiComposer(plain, live: true, keys: "！" + keys)
    let composer = try await kaomojiComposer(client, live: true, keys: "！" + keys)
    #expect(composer.choices == original.choices)
    await original.settledList()
    await composer.settledList()
    #expect(composer.choices.starts(with: original.choices))
    #expect(composer.choices.dropFirst(original.choices.count).map(\.text) == expected)
    original.setListOpen(false)
    composer.setListOpen(false)
    let restored = composer.choices == original.choices && composer.choiceReadings == original.choiceReadings
    #expect(restored, "\(keys): \(composer.choices.count) closed choices, expected \(original.choices.count)")
}

@Test func theWidestKaomojiFitTheOpenList() throws {
    let faces = Set(try kaomojiReadings().flatMap(\.faces))
    for screen: CGFloat in [320, 390, 430] {
        let font = NSFont.systemFont(ofSize: screen * 0.046)
        let widths = faces.map {
            ceil(($0 as NSString).size(withAttributes: [.font: font]).width) + 2 * CandidateList.titleInset + 4
        }.sorted(by: >)
        let width = screen - 16
        let firstRowWidth = screen - 44 - 8
        let frames = CandidateList.layout(
            widths: widths, width: width, firstRowWidth: firstRowWidth, rowHeight: 40,
            columns: max(Int(width / (font.pointSize * 2 + 24)), 1)
        ) { _, _ in 2 }
        print("kaomoji layout screen=\(screen) costliestCell=\(widths.first ?? 0) available=\(firstRowWidth)")
        for (index, frame) in frames.enumerated() {
            #expect(frame.width >= widths[index])
            #expect(frame.maxX <= (frame.minY == 0 ? firstRowWidth : width) + 0.5)
            #expect(!frames[..<index].contains { $0.intersects(frame) })
        }
    }
}
