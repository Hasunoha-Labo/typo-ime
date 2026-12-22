import Foundation
import Testing
@testable import KeyboardCore

@Test func aCompletionKeepsMainStripPaddingAndSpacing() {
    let frames = CandidateList.stripFrames(widths: [60, 57, 50, 42], height: 50)
    #expect(frames.map(\.minX) == [0, 64, 125, 179])
    #expect(frames.map(\.width) == [60, 57, 50, 42])
    #expect(CandidateList.titleInset == 10)
}

@MainActor
private func composer(typing keys: String) -> Composer {
    let composer = Composer(client: nil, table: bundledTable)
    for key in keys {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
    return composer
}

@MainActor
@Test func showsKanaOnTheKeyPress() {
    #expect(composer(typing: "ka").markedText == "か")
    #expect(composer(typing: "shinbun").markedText == "しんぶn")
}

@MainActor
@Test func commitsKanaWithoutTheDecoder() async {
    #expect(await composer(typing: "shinbun").commit() == "しんぶん")
}

@MainActor
@Test(arguments: [
    ("ka", ""),
    ("kyak", "きゃ"),
    ("kya", ""),
    ("kan", "か"),
    ("kann", "か"),
    ("kitt", "きっ"),
    ("kitte", "きっ"),
    ("kanka", "かん"),
    ("qx", "q"),
    ("ra-", "ら"),
])
func backspaceRemovesOneKana(typed: String, left: String) {
    let composer = composer(typing: typed)
    composer.backspace()
    #expect(composer.markedText == left)
    #expect(composer.isComposing == !left.isEmpty)
}

@MainActor
@Test func backspaceRemovesEveryKeyOfTheKana() {
    let composer = composer(typing: "kakya")
    composer.backspace()
    #expect(composer.keys.map(\.key) == ["k", "a"])
}

@MainActor
@Test func backspaceFromAChosenCandidateGoesBackToTheReading() async {
    let composer = Composer(client: StubDecoder(candidates: ["感じ", "漢字"]), table: bundledTable)
    for key in "kanji" {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
    await readAll(composer)
    composer.nextCandidate()
    #expect(composer.markedText == "感じ")
    composer.backspace()
    #expect(composer.markedText == "かんじ")
    #expect(composer.keys.count == 5)
    composer.backspace()
    #expect(composer.markedText == "かん")
}

@MainActor
@Test func backspaceGoesOnThroughKanaTheKeysCannotShow() {
    let composer = composer(typing: "kyatte")
    for left in ["きゃっ", "きゃ", ""] {
        composer.backspace()
        #expect(composer.markedText == left)
    }
    #expect(!composer.isComposing)
}

@MainActor
@Test func enterCommitsTheKanaShownAfterABackspace() async {
    let composer = composer(typing: "kitte")
    composer.backspace()
    #expect(await composer.commit() == "きっ")
}

/// Waits until the decoder has answered for every typed key.
@MainActor
func readAll(_ composer: Composer, sourceLocation: SourceLocation = #_sourceLocation) async {
    await waitUntil(composer, sourceLocation: sourceLocation) {
        composer.current != nil || composer.error != nil
    }
    #expect(composer.error == nil)
}

@MainActor
@Test func offersTheReadingAndTheKeysWithoutTheDecoder() {
    let composer = composer(typing: "kanji")
    #expect(composer.choices == ["かんじ", "カンジ", "ｋａｎｊｉ", "kanji"].map { .init(text: $0, enabled: true) })
}

@MainActor
@Test func offersOnlyKanaForHeldKana() {
    let composer = composer(typing: "kitte")
    composer.backspace()
    #expect(composer.choices.map(\.text) == ["きっ", "キッ"])
}

@MainActor
@Test func spaceStepsThroughTheLocalCandidatesWithoutTheDecoder() {
    let composer = composer(typing: "ka")
    composer.nextCandidate()
    composer.nextCandidate()
    #expect(composer.markedText == "カ")
}

@MainActor
@Test func choosingALocalCandidateEndsTheComposition() {
    let composer = composer(typing: "ka")
    #expect(composer.choose(2) == "ｋａ")
    #expect(!composer.isComposing)
}

@MainActor
private func composer(with decoder: StubDecoder, reading keys: String) async -> Composer {
    let composer = Composer(client: decoder, table: bundledTable)
    for key in keys {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
    await readAll(composer)
    return composer
}

@MainActor
@Test func aCandidateChosenFromTheStripIsLearned() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"])
    let composer = await composer(with: decoder, reading: "kanji")
    #expect(composer.choose(1) == "漢字")
    #expect(decoder.lessons.all == ["picked 漢字"])
}

@MainActor
@Test func aTapUsesTheDisplayedChoiceAndItsTokenWithACompletion() async {
    let field = Field(StubDecoder(candidates: ["ねk", "寝k"], completions: ["nek": ("寝かせ", "ねかせ")]))
    await field.type("nek")
    let drawn = field.composer.choices
    #expect(drawn[1].text == "寝かせ")
    field.choose(1)
    #expect(field.text == drawn[1].text)
    #expect(field.decoder.lessons.all == ["picked 寝かせ"])
    await field.type("ga")
    #expect(field.decoder.contexts.all.last == "寝かせ")
}

@MainActor
@Test func oneCompletionStaysAfterFrontsAndListOnlyAppends() async {
    let decoder = StubDecoder(
        candidates: ["回", "会の", "回も"], fronts: [("先", 1)], corrected: ["会の"],
        more: ["買い物", "追加"],
        completions: ["kaim": ("買い物", "かいもの"), "kaimon": ("海門", "かいもん")]
    )
    let field = Field(decoder)
    for keys in ["kaim", "o", "n"] {
        await field.type(keys)
        #expect(Array(field.composer.choices.prefix(5).map(\.text)) == ["回", "会の", "先", "買い物", "回も"])
    }
    field.composer.nextCandidate()
    field.composer.nextCandidate()
    field.composer.nextCandidate()
    #expect(field.composer.markedText == "買い物")
    let drawn = field.composer.choices
    field.composer.showMore()
    await waitUntil(field.composer) { field.composer.choices.count != drawn.count }
    #expect(Array(field.composer.choices.prefix(drawn.count)) == drawn)
    #expect(field.composer.choices.filter { $0.text == "買い物" }.count == 1)
    #expect(field.composer.choices.last?.text == "追加")
    #expect(await field.composer.commit() == "買い物")
    #expect(decoder.lessons.all == ["picked 買い物"])
}

@MainActor
@Test func aCandidateChosenWithTheSpaceKeyIsLearnedOnCommit() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"])
    let composer = await composer(with: decoder, reading: "kanji")
    composer.nextCandidate()
    composer.nextCandidate()
    #expect(await composer.commit() == "漢字")
    #expect(decoder.lessons.all == ["picked 漢字"])
}

@MainActor
@Test func theFirstCandidateChosenWithTheSpaceKeyIsOnlyStrengthened() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"])
    let composer = await composer(with: decoder, reading: "kanji")
    composer.nextCandidate()
    #expect(await composer.commit() == "感じ")
    #expect(decoder.lessons.all == ["committed 感じ"])
}

@MainActor
@Test func enterOnlyStrengthensTheFirstCandidate() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"])
    let composer = await composer(with: decoder, reading: "kanji")
    #expect(await composer.commit() == "感じ")
    #expect(decoder.lessons.all == ["committed 感じ"])
}

@MainActor
@Test func theReadingInKatakanaIsLearnedAsAConversionOfIt() async {
    let decoder = StubDecoder(candidates: ["感じ"], textGap: 3000)
    let composer = await composer(with: decoder, reading: "kanji")
    #expect(composer.choose(composer.choices.firstIndex { $0.text == "カンジ" }!) == "カンジ")
    #expect(decoder.lessons.all == ["かんじ as カンジ, gap 3000"])
}

/// Symbols typed after the letters on the number and symbol pages are left out of what the kana
/// teach, as the decoder's picks leave them out; one the letter page types, as zl types →, stays.
@MainActor
@Test(arguments: [
    ("kanji。", "カンジ。", "かんじ as カンジ, gap 3000"),
    ("kanji！？", "カンジ！？", "かんじ as カンジ, gap 3000"),
    ("kanjizl", "カンジ→", "かんじ→ as カンジ→, gap 3000"),
    ("kanjiz-", "カンジ〜", "かんじ〜 as カンジ〜, gap 3000"),
])
func onlySymbolKeysTypedAfterTheLettersAreLeftOutOfTheKanaLearned(keys: String, choice: String, lesson: String) async {
    let decoder = StubDecoder(candidates: ["感じ"], textGap: 3000)
    let composer = await composer(with: decoder, reading: keys)
    let index = composer.choices.firstIndex { $0.text == choice }
    #expect(index != nil, "\(composer.choices.map(\.text))")
    #expect(composer.choose(index ?? 0) == choice)
    #expect(decoder.lessons.all == [lesson])
}

@MainActor
@Test func theKeysAsTypedAreNotLearned() async {
    let decoder = StubDecoder(candidates: ["感じ"], textGap: 3000)
    let composer = await composer(with: decoder, reading: "kanji")
    #expect(composer.choose(composer.choices.firstIndex { $0.text == "kanji" }!) == "kanji")
    #expect(decoder.lessons.all.isEmpty)
}

@MainActor
@Test func aCandidateChosenBeforeTheDecoderAnswersIsNotLearned() {
    let decoder = StubDecoder(candidates: ["感じ"], textGap: 3000)
    let composer = Composer(client: decoder, table: bundledTable)
    for key in "kanji" {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
    #expect(composer.choose(1) == "カンジ")
    #expect(decoder.lessons.all.isEmpty)
}

/// A composer over a field that holds what the tests put in `text`, as the text before the cursor.
@MainActor
private final class Field {
    var text = ""
    let decoder: StubDecoder
    lazy var composer = Composer(client: decoder, table: bundledTable) { [unowned self] in text }

    init(_ candidates: [String], more: [String] = []) {
        decoder = StubDecoder(candidates: candidates, more: more)
    }

    init(_ decoder: StubDecoder) { self.decoder = decoder }

    func type(_ keys: String) async {
        for key in keys {
            composer.type(Tap(key: String(key), x: 0, y: 0)) { [unowned self] in text += $0 }
        }
        await readAll(composer)
    }

    func commit() async {
        text += await composer.commit()
    }

    func choose(_ index: Int) {
        text += composer.choose(index) ?? ""
    }
}

@MainActor
@Test func theNextKeysConvertAfterTheWordCommitted() async {
    let field = Field(["感じ", "漢字"])
    await field.type("kanji")
    #expect(field.decoder.contexts.all.allSatisfy { $0 == "none" })
    await field.commit()
    await field.type("ga")
    #expect(field.decoder.contexts.all.last == "感じ")
}

@MainActor
@Test func aChosenCandidateIsTheWordTheNextKeysConvertAfter() async {
    let field = Field(["感じ", "漢字"])
    await field.type("kanji")
    field.choose(1)
    await field.type("ga")
    #expect(field.decoder.contexts.all.last == "漢字")
}

@MainActor
@Test func aLocalCandidateLeavesNoWordBehind() async {
    let field = Field(["感じ"])
    await field.type("kanji")
    field.choose(field.composer.choices.firstIndex { $0.text == "カンジ" }!)
    await field.type("ga")
    #expect(field.decoder.contexts.all.last == "none")
}

@MainActor
@Test func theWordIsForgottenOnceTheTextBeforeTheCursorDoesNotEndWithIt() async {
    let field = Field(["感じ"])
    await field.type("kanji")
    await field.commit()
    // The cursor moved, or other text or a backspace changed what it follows.
    field.text = "感"
    await field.type("ga")
    #expect(field.decoder.contexts.all.last == "none")
    field.composer.backspace()
    field.text = "感じ"
    await field.type("ga")
    #expect(field.decoder.contexts.all.last == "none")
}

@MainActor
@Test func heldKanaInFrontOfTheKeysDropTheWord() async {
    let field = Field(["感じ"])
    await field.type("kanji")
    await field.commit()
    await field.type("kitte")
    field.composer.backspace()
    await field.type("ka")
    #expect(field.decoder.contexts.all.last == "none")
}

@MainActor
@Test func aKeyTypedAfterTheSpaceKeyChoseACandidateCommitsIt() async {
    let field = Field(["感じ", "漢字"])
    await field.type("kanji")
    field.composer.nextCandidate()
    field.composer.nextCandidate()
    await field.type("g")
    #expect(field.text == "漢字")
    #expect(field.composer.keys.map(\.key) == ["g"])
    #expect(field.composer.markedText == "g")
    await field.type("a")
    #expect(field.composer.markedText == "が")
    #expect(field.decoder.lessons.all == ["picked 漢字"])
    #expect(field.decoder.contexts.all.last == "漢字")
}

@MainActor
@Test func theFirstCandidateCommittedByTheNextKeyIsOnlyStrengthened() async {
    let field = Field(["感じ", "漢字"])
    await field.type("kanji")
    field.composer.nextCandidate()
    await field.type("ga")
    #expect(field.text == "感じ")
    #expect(field.composer.markedText == "が")
    #expect(field.decoder.lessons.all == ["committed 感じ"])
    #expect(field.decoder.contexts.all.last == "感じ")
}

@MainActor
@Test func aLocalCandidateChosenWithTheSpaceKeyIsCommittedByTheNextKey() {
    let composer = composer(typing: "ka")
    composer.nextCandidate()
    composer.nextCandidate()
    var committed: [String] = []
    composer.type(Tap(key: "k", x: 0, y: 0)) { committed.append($0) }
    #expect(committed == ["カ"])
    #expect(composer.markedText == "k")
}

@MainActor
@Test func aKeyTypedWithoutACandidateChosenAddsToTheReading() async {
    let field = Field(["感じ"])
    await field.type("kanji")
    await field.type("ga")
    #expect(field.text.isEmpty)
    #expect(field.composer.markedText == "かんじが")
    #expect(field.decoder.lessons.all.isEmpty)
}

@MainActor
@Test func aKeyAfterBackspaceLeftTheChosenCandidateAddsToTheReading() async {
    let field = Field(["感じ", "漢字"])
    await field.type("kanji")
    field.composer.nextCandidate()
    field.composer.backspace()
    await field.type("ga")
    #expect(field.text.isEmpty)
    #expect(field.composer.markedText == "かんじが")
}

@MainActor
private func frontComposer(_ stub: StubDecoder, typing keys: String) async -> Composer {
    let composer = Composer(client: stub, table: bundledTable)
    for key in keys {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
    await readAll(composer)
    return composer
}

private func sentence() -> StubDecoder {
    StubDecoder(candidates: ["今日は雨がフルの", "今日は雨が古野"], fronts: [("今日は", 6), ("今日", 4)])
}

@MainActor
@Test func frontPartsFollowTheFirstCandidate() async {
    let composer = await frontComposer(sentence(), typing: "kyouhaamegafuruno")
    #expect(Array(composer.choices.map(\.text).prefix(4)) == ["今日は雨がフルの", "今日は", "今日", "今日は雨が古野"])
    #expect(composer.choices.allSatisfy { $0.enabled })
}

@MainActor
@Test func frontPartsComeAfterTheCorrectionsRightBehindTheFirstCandidate() async {
    let candidates = ["めこが庭にいる", "猫が庭にいる", "猫が庭に居る", "めこが庭に居る", "めこが2話にいる", "猫が2話にいる"]
    let near: Set = ["猫が庭にいる", "猫が庭に居る"]
    let plain = await frontComposer(StubDecoder(candidates: candidates), typing: "mekoganiwaniiru")
    let stub = StubDecoder(candidates: candidates, fronts: [("猫が", 6)], corrected: near.union(["猫が2話にいる"]))
    let composer = await frontComposer(stub, typing: "mekoganiwaniiru")
    let texts = composer.choices.map(\.text)
    #expect(Array(texts.prefix(7)) == ["めこが庭にいる", "猫が庭にいる", "猫が庭に居る", "猫が", "めこが庭に居る", "めこが2話にいる", "猫が2話にいる"])
    for correction in near {
        #expect(texts.firstIndex(of: correction) == plain.choices.map(\.text).firstIndex(of: correction))
    }
    // The space key reaches each whole candidate after as many presses as without front parts.
    for _ in candidates {
        composer.nextCandidate()
        plain.nextCandidate()
        #expect(composer.markedText == plain.markedText)
    }
}

@MainActor
@Test func frontPartsComeSecondWhenNoCorrectionFollowsTheFirstCandidate() async {
    let candidates = ["今日は雨がフルの", "今日は雨が古野", "今日は雨がフルに"]
    let stub = StubDecoder(candidates: candidates, fronts: [("今日は", 6)], corrected: ["今日は雨がフルに"])
    let composer = await frontComposer(stub, typing: "kyouhaamegafuruno")
    #expect(Array(composer.choices.map(\.text).prefix(4)) == ["今日は雨がフルの", "今日は", "今日は雨が古野", "今日は雨がフルに"])
}

@MainActor
@Test func choosingAFrontPartCommitsItAndKeepsConvertingTheRest() async {
    let sentence = sentence()
    let composer = await frontComposer(sentence, typing: "kyouhaamegafuruno")
    #expect(composer.keys(convertedBy: 2).count == 4)
    #expect(composer.choose(2) == "今日")
    #expect(composer.isComposing)
    #expect(composer.keys.map(\.key).joined() == "haamegafuruno")
    #expect(composer.markedText == "はあめがふるの")
    // Nothing is learned until the rest goes in.
    #expect(sentence.lessons.all.isEmpty)
    await readAll(composer)
    #expect(sentence.contexts.all.last == "今日")
    // The rest offers fronts of its own, and Enter commits its first candidate.
    #expect(composer.choices.map(\.text).prefix(2) == ["今日は雨がフルの", "今日は"])
    #expect(await composer.commit() == "今日は雨がフルの")
    #expect(!composer.isComposing)
    #expect(sentence.lessons.all == ["sentence 今日 + 今日は雨がフルの of kyouhaamegafuruno after none"])
}

@MainActor
@Test func theKeysLeftAfterAFrontPartAreDecodedAsARestUntilTheCompositionEnds() async {
    let sentence = sentence()
    let composer = await frontComposer(sentence, typing: "kyouhaamegafuruno")
    #expect(sentence.rests.all.allSatisfy { $0 == "fresh" })
    #expect(composer.choose(1) == "今日は")
    await readAll(composer)
    #expect(sentence.rests.all.last == "rest")
    composer.type(Tap(key: "k", x: 0, y: 0)) { _ in }
    await readAll(composer)
    #expect(sentence.rests.all.last == "rest")
    _ = await composer.commit()
    // A fresh input, as はし, must not be cut into pieces.
    for key in "hashi" {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
    await readAll(composer)
    #expect(sentence.rests.all.last == "fresh")
}

@MainActor
@Test func noFrontPartShowsWhileABackspaceHoldsKana() async {
    let stub = StubDecoder(candidates: ["今日は雨がフルので傘を持っ"], fronts: [("今日は", 6)])
    let composer = await frontComposer(stub, typing: "kyouhaamegafurunodekasawomot")
    for key in "te" {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
    await readAll(composer)
    #expect(composer.choices.contains { $0.isFront })
    // Back to "mot", which reads もt, so きっ's っ is held: the reading of the keys leaves it out.
    composer.backspace()
    #expect(composer.markedText.hasSuffix("もっ"))
    #expect(!composer.choices.contains { $0.isFront })
}

@MainActor
@Test func aSentenceFixedPartByPartIsLearnedOnceWhenItsRestIsChosen() async {
    let sentence = sentence()
    let composer = await frontComposer(sentence, typing: "kyouhaamegafuruno")
    #expect(composer.choose(1) == "今日は")
    await readAll(composer)
    #expect(composer.choose(2) == "今日")
    await readAll(composer)
    #expect(composer.keys.map(\.key).joined() == "afuruno")
    #expect(composer.choose(composer.choices.firstIndex { $0.text == "今日は雨が古野" }!) == "今日は雨が古野")
    #expect(sentence.lessons.all == ["sentence 今日は + 今日 + 今日は雨が古野 of kyouhaamegafuruno after none"])
}

@MainActor
@Test func frontPartsAreLearnedEachAloneWhenTheRestIsNotADecodedCandidate() async {
    let sentence = sentence()
    let composer = await frontComposer(sentence, typing: "kyouhaamegafuruno")
    #expect(composer.choose(1) == "今日は")
    await readAll(composer)
    #expect(composer.choose(2) == "今日")
    composer.abandon()
    #expect(sentence.lessons.all == ["committed 今日は", "picked 今日"])
}

@MainActor
@Test func spacePassesOverTheFrontParts() async {
    let composer = await frontComposer(sentence(), typing: "kyouhaamegafuruno")
    composer.nextCandidate()
    #expect(composer.selected == 0)
    composer.nextCandidate()
    #expect(composer.markedText == "今日は雨が古野")
    #expect(composer.selected == 3)
}

@MainActor
@Test func aKeyTypedAfterASpaceChoiceStillCommitsTheWholeCandidate() async {
    let composer = await frontComposer(sentence(), typing: "kyouhaamegafuruno")
    composer.nextCandidate()
    composer.nextCandidate()
    var committed: [String] = []
    composer.type(Tap(key: "k", x: 0, y: 0)) { committed.append($0) }
    #expect(committed == ["今日は雨が古野"])
    #expect(composer.keys.map(\.key) == ["k"])
}

/// Waits until `done` holds, through the changes the composer reports, and fails the test
/// rather than hang when they stop before it does.
@MainActor
private func waitUntil(
    _ composer: Composer, sourceLocation: SourceLocation = #_sourceLocation, _ done: @escaping () -> Bool
) async {
    let deadline = ContinuousClock.now + .seconds(5)
    let onChange = composer.onChange
    defer { composer.onChange = onChange }
    while !done() {
        guard ContinuousClock.now < deadline else {
            Issue.record("the composer never got there", sourceLocation: sourceLocation)
            return
        }
        await withCheckedContinuation { (resume: CheckedContinuation<Void, Never>) in
            var resumed = false
            let wake = {
                guard !resumed else { return }
                resumed = true
                resume.resume()
            }
            composer.onChange = {
                onChange()
                wake()
            }
            Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(100))
                wake()
            }
        }
    }
}

@MainActor
@Test func theListAddsItsCandidatesAfterTheDecodersOnlyOnceLookedAt() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"], more: ["幹事", "監事"])
    let composer = await composer(with: decoder, reading: "kanji")
    let strip = ["感じ", "漢字", "かんじ", "カンジ", "ｋａｎｊｉ", "kanji"]
    #expect(composer.choices.map(\.text) == strip)
    #expect(decoder.asked.all.isEmpty)
    composer.showMore()
    await waitUntil(composer) { composer.choices.count > strip.count }
    #expect(composer.choices.map(\.text) == strip + ["幹事", "監事"])
    #expect(decoder.asked.all == ["more 5"])
}

@MainActor
@Test func aCandidateTheListAddsIsLearnedAsAPick() async {
    let field = Field(["感じ", "漢字"], more: ["幹事", "監事"])
    await field.type("kanji")
    field.composer.showMore()
    await waitUntil(field.composer) { field.composer.choices.contains { $0.text == "監事" } }
    field.choose(field.composer.choices.firstIndex { $0.text == "監事" }!)
    #expect(field.text == "監事")
    #expect(field.decoder.lessons.all == ["picked 監事"])
    await field.type("ga")
    #expect(field.decoder.contexts.all.last == "監事")
}

@MainActor
@Test func theSpaceKeyWalksOnIntoWhatTheListAdds() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"], more: ["幹事", "監事"])
    let composer = await composer(with: decoder, reading: "kanji")
    for _ in 0..<5 { composer.nextCandidate() }
    #expect(composer.markedText == "ｋａｎｊｉ")
    #expect(decoder.asked.all.isEmpty)
    composer.nextCandidate()
    #expect(composer.markedText == "kanji")
    await waitUntil(composer) { composer.choices.count > 6 }
    composer.nextCandidate()
    #expect(composer.markedText == "幹事")
    #expect(await composer.commit() == "幹事")
    #expect(decoder.lessons.all == ["picked 幹事"])
}

@MainActor
@Test func aSpacePressedWhileTheListIsAnsweringDoesNotWrapToTheFirstCandidate() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"], more: ["幹事", "監事"])
    let composer = await composer(with: decoder, reading: "kanji")
    for _ in 0..<6 { composer.nextCandidate() }
    #expect(composer.markedText == "kanji")
    composer.nextCandidate()
    #expect(composer.markedText == "kanji")
    await waitUntil(composer) { composer.choices.count > 6 }
    #expect(composer.markedText == "kanji")
    composer.nextCandidate()
    #expect(composer.markedText == "幹事")
}

@MainActor
@Test func theSpaceKeyStepsOnWhenTheListDoesNotAnswer() async {
    var decoder = StubDecoder(candidates: ["感じ", "漢字"])
    decoder.holdsMore = true
    let composer = await composer(with: decoder, reading: "kanji")
    composer.listWait = .milliseconds(50)
    for _ in 0..<6 { composer.nextCandidate() }
    composer.nextCandidate()
    #expect(composer.markedText == "kanji")
    try? await Task.sleep(for: .milliseconds(80))
    composer.nextCandidate()
    #expect(composer.markedText == "感じ")
}

@MainActor
@Test func theListAnsweringChoosesNothingWhateverWasPressedBefore() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"], more: ["幹事", "監事"])
    for act in [{ (c: Composer) in c.showMore() }, { (c: Composer) in c.backspace() }, { (_: Composer) in }] {
        let composer = await composer(with: decoder, reading: "kanji")
        for _ in 0..<6 { composer.nextCandidate() }
        composer.nextCandidate()
        composer.nextCandidate()
        let shown = composer.markedText
        act(composer)
        let after = composer.markedText
        await waitUntil(composer) { composer.choices.count > 6 }
        #expect(composer.markedText == after, "\(shown)")
    }
}

@MainActor
@Test func aBackspaceDropsTheSpacePressThatWaitsForTheList() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"], more: ["幹事", "監事"])
    let composer = await composer(with: decoder, reading: "kanji")
    for _ in 0..<6 { composer.nextCandidate() }
    composer.nextCandidate()
    composer.backspace()
    await waitUntil(composer) { composer.choices.count > 6 }
    #expect(composer.markedText == "かんじ")
    var committed: [String] = []
    composer.type(Tap(key: "k", x: 0, y: 0)) { committed.append($0) }
    #expect(committed.isEmpty)
}

@MainActor
@Test func aKeyTypedBeforeTheListAnswersCommitsTheCandidateShown() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"], more: ["幹事", "監事"])
    let composer = await composer(with: decoder, reading: "kanji")
    for _ in 0..<6 { composer.nextCandidate() }
    composer.nextCandidate()
    var committed: [String] = []
    composer.type(Tap(key: "k", x: 0, y: 0)) { committed.append($0) }
    #expect(committed == ["kanji"])
    await waitUntil(composer) { decoder.asked.all.contains("more 5") }
    #expect(composer.markedText == "k")
}

@MainActor
@Test func aSpacePressedWhileTheListFindsNothingStepsOnAsBefore() async throws {
    for decoder in [StubDecoder(candidates: ["感じ", "漢字"]), StubDecoder(candidates: ["感じ", "漢字"], failsMore: true)] {
        let composer = Composer(client: decoder, table: bundledTable)
        for key in "kanji" {
            composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
            await readAll(composer)
            _ = try #require(composer.current)
        }
        for _ in 0..<6 { composer.nextCandidate() }
        composer.nextCandidate()
        var answered = false
        composer.onChange = { answered = true }
        await waitUntil(composer) { answered }
        try #require(answered)
        composer.nextCandidate()
        #expect(decoder.asked.all == ["more 5"])
        #expect(composer.markedText == "感じ")
        composer.nextCandidate()
        #expect(composer.markedText == "漢字")
    }
}

@MainActor
@Test func aWholeReadingTheListAddsCommitsAsItShowsWithTheWaitingNTaken() async {
    let decoder = StubDecoder(candidates: ["聞か"], more: ["基幹"], pending: "n", whole: ["期間", "機関"])
    let composer = await composer(with: decoder, reading: "kikan")
    #expect(composer.markedText == "きかn")
    composer.nextCandidate()
    #expect(composer.markedText == "期間")
    composer.showMore()
    await waitUntil(composer) { composer.choices.contains { $0.text == "基幹" } }
    #expect(Array(composer.choices.map(\.text).prefix(2)) == ["期間", "機関"])
    #expect(!composer.choices.contains { $0.text.hasPrefix("聞か") })
    let index = composer.choices.firstIndex { $0.text == "基幹" }!
    #expect(composer.choose(index) == "基幹")
    #expect(decoder.lessons.all == ["picked 基幹"])
}

@MainActor
@Test func aCandidateChosenBeforeTheListAnswersStaysChosen() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"], more: ["幹事", "監事"])
    let composer = await composer(with: decoder, reading: "kanji")
    for _ in 0..<3 { composer.nextCandidate() }
    #expect(composer.markedText == "かんじ")
    composer.showMore()
    await waitUntil(composer) { composer.choices.count > 6 }
    #expect(composer.markedText == "かんじ")
    #expect(composer.choices[composer.selected].text == "かんじ")
}

@MainActor
@Test func theNextKeyDropsWhatTheListAddedAndAsksForNoMore() async {
    let decoder = StubDecoder(candidates: ["感じ", "漢字"], more: ["幹事", "監事"])
    let composer = await composer(with: decoder, reading: "kanji")
    composer.showMore()
    await waitUntil(composer) { composer.choices.count > 6 }
    composer.type(Tap(key: "g", x: 0, y: 0)) { _ in }
    await waitUntil(composer) { composer.current != nil }
    #expect(!composer.choices.contains { $0.text == "幹事" })
    #expect(decoder.asked.all == ["more 5"])
}

/// A long input with a correction behind the first candidate, two front parts and a list that adds.
private func sentenceWithList(pending: String = "", whole: [String] = []) -> StubDecoder {
    StubDecoder(
        candidates: ["今日は雨がフルの", "今日は雨が降るの", "今日は雨が古野"], fronts: [("今日は", 6), ("今日", 4)],
        corrected: ["今日は雨が降るの"], more: ["京は雨がフルの", "今日は飴がフルの"], pending: pending, whole: whole
    )
}

@MainActor
@Test func theListAddsAfterTheOwnFormsAndMovesNoFrontPart() async {
    let composer = await frontComposer(sentenceWithList(), typing: "kyouhaamegafuruno")
    let before = composer.choices
    #expect(Array(before.map(\.text).prefix(5)) == ["今日は雨がフルの", "今日は雨が降るの", "今日は", "今日", "今日は雨が古野"])
    #expect(before.last?.text == "kyouhaamegafuruno")
    composer.showMore()
    await waitUntil(composer) { composer.choices.count > before.count }
    #expect(Array(composer.choices.prefix(before.count)) == before)
    #expect(composer.choices.dropFirst(before.count).map(\.text) == ["京は雨がフルの", "今日は飴がフルの"])
}

@MainActor
@Test(arguments: Array(0..<8))
func listOnlyFrontsFollowTheOrdinaryFrontsInTheOpenedList(mask: Int) async {
    let names = ["今日は", "今日", "京"]
    let openOnly = names.indices.filter { mask & (1 << $0) != 0 }
    let stripFronts = names.indices.filter { !openOnly.contains($0) }.map { names[$0] }
    let listFronts = openOnly.map { names[$0] }
    var stub = StubDecoder(
        candidates: ["今日は雨が降る"], fronts: [(names[0], 6), (names[1], 4), (names[2], 4)],
        more: ["今日は雨が振る"]
    )
    for index in names.indices {
        if openOnly.contains(index) {
            stub.frontListOnly[names[index]] = true
        } else if index.isMultiple(of: 2) {
            stub.frontListOnly[names[index]] = false
        }
    }
    let composer = await frontComposer(stub, typing: "kyouhaamegafuru")
    let shownFronts = { composer.choices.map(\.text).filter { names.contains($0) } }

    #expect(shownFronts() == stripFronts)
    let closed = composer.choices.map(\.text)
    composer.setListOpen(true)
    #expect(shownFronts() == stripFronts + listFronts)
    #expect(composer.choices.map(\.text) == closed + listFronts)

    composer.showMore()
    await waitUntil(composer) { composer.choices.contains { stub.more.contains($0.text) } }
    #expect(composer.choices.map(\.text) == closed + stub.more + listFronts)

    composer.setListOpen(false)
    #expect(shownFronts() == stripFronts)
}

@MainActor
@Test(arguments: [("今日は", "kyouha"), ("今日", "kyou")])
func listOnlyFrontPickMatchesAnOrdinaryFront(surface: String, prefix: String) async throws {
    let keys = prefix + "amegafuru"
    for listOnly in [false, true] {
        let stub = StubDecoder(
            candidates: ["雨が降る"], fronts: [(surface, prefix.count)],
            frontListOnly: [surface: listOnly], more: ["雨が止む"]
        )
        let composer = await frontComposer(stub, typing: keys)
        if listOnly {
            composer.setListOpen(true)
            composer.showMore()
            await waitUntil(composer) { composer.choices.contains { stub.more.contains($0.text) } }
        }
        let choice = try #require(composer.choices.firstIndex { $0.text == surface && $0.enabled })

        #expect(composer.choose(choice) == surface)
        try #require(composer.keys.map(\.key).joined() == "amegafuru")
        #expect(stub.lessons.all.isEmpty)
        await waitUntil(composer) { composer.current != nil }
        _ = try #require(composer.current)
        #expect(stub.contexts.all.last == surface)
        #expect(stub.rests.all.last == "rest")
        #expect(await composer.commit() == "雨が降る")
        #expect(stub.lessons.all == ["sentence \(surface) + 雨が降る of \(keys) after none"])
    }
}

@MainActor
@Test func spacePassesOverTheFrontPartsAndOnIntoWhatTheListAdds() async {
    let composer = await frontComposer(sentenceWithList(), typing: "kyouhaamegafuruno")
    let count = composer.choices.count
    var seen: [String] = []
    for _ in 0..<(count - 2) {
        composer.nextCandidate()
        seen.append(composer.markedText)
    }
    #expect(!seen.contains("今日は") && !seen.contains("今日"))
    #expect(composer.markedText == "kyouhaamegafuruno")
    composer.nextCandidate()
    #expect(composer.markedText == "kyouhaamegafuruno")
    await waitUntil(composer) { composer.choices.count > count }
    composer.nextCandidate()
    #expect(composer.markedText == "京は雨がフルの")
}

@MainActor
@Test func theListOverTheKeysLeftAfterAFrontPartAddsTheirsAndLearnsTheSentence() async {
    let stub = sentenceWithList()
    let composer = await frontComposer(stub, typing: "kyouhaamegafuruno")
    composer.showMore()
    await waitUntil(composer) { composer.choices.contains { $0.text == "京は雨がフルの" } }
    #expect(composer.choose(composer.choices.firstIndex { $0.text == "今日は" }!) == "今日は")
    await readAll(composer)
    await waitUntil(composer) { stub.asked.all.count == 2 && composer.choices.contains { $0.text == "今日は飴がフルの" } }
    #expect(stub.asked.all == ["more 17", "more 11"])
    #expect(stub.askedAfter.all == ["none", "今日は"])
    #expect(stub.rests.all.last == "rest")
    let pick = composer.choices.firstIndex { $0.text == "今日は飴がフルの" }!
    #expect(composer.choose(pick) == "今日は飴がフルの")
    #expect(stub.lessons.all == ["sentence 今日は + 今日は飴がフルの of kyouhaamegafuruno after none"])
}

@MainActor
@Test func aWaitingNAndFrontPartsLeaveEachOtherAlone() async {
    let stub = sentenceWithList(pending: "n", whole: ["今日は雨が降るのん", "今日は雨が古野ん"])
    let composer = await frontComposer(stub, typing: "kyouhaamegafurunon")
    let before = composer.choices
    #expect(Array(before.map(\.text).prefix(4)) == ["今日は雨が降るのん", "今日は", "今日", "今日は雨が古野ん"])
    composer.showMore()
    await waitUntil(composer) { composer.choices.count > before.count }
    #expect(Array(composer.choices.prefix(before.count)) == before)
    #expect(composer.choices.dropFirst(before.count).map(\.text) == ["京は雨がフルの", "今日は飴がフルの"])
    #expect(composer.choose(1) == "今日は")
    #expect(composer.keys.map(\.key).joined() == "amegafurunon")
}

@Test func theStubReadsAWaitingNInFullWhenAskedForTheFinalDecode() async throws {
    let decoder = StubDecoder(candidates: ["聞か"], pending: "n", whole: ["期間"])
    let taps = "kikan".map { Tap(key: String($0), x: 0, y: 0) }
    let shown = try await decoder.decode(taps, final: false, commit: true)
    let final = try await decoder.decode(taps, final: true, commit: false)
    #expect(shown.pending == "n")
    #expect(final.pending == "")
    #expect(final.candidates.first?.surface == shown.commit)
}
