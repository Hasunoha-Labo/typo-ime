import Foundation
import Testing
@testable import KeyboardCore
@testable import Trials

private let scenarios: [Scenario] = {
    let url = testsDir.deletingLastPathComponent().appending(path: "App/game.tsv")
    return Scenario.parse(tsv: try! String(contentsOf: url, encoding: .utf8))
}()

private let everyCourse: Set<GameSkill> = [
    .homophone, .completion, .longInput, .punctuation, .number, .latin, .longVowel, .sokuon, .smallKana,
]

@Test func theScenariosFillEightCoursesWithEveryCategoryInItsShare() {
    #expect(scenarios.count == 96)
    #expect(Set(scenarios.map(\.id)).count == scenarios.count)
    #expect(Set(scenarios.map(\.surface)).count == scenarios.count)
    #expect(GameCourse.numbers(in: scenarios) == Array(1...8))
    #expect(GameCategory.roundLength == 12)
    for course in GameCourse.numbers(in: scenarios) {
        let set = scenarios.filter { $0.course == course }
        for category in GameCategory.allCases {
            #expect(set.filter { $0.category == category }.count == category.perRound, "course \(course) \(category)")
        }
        let missing = everyCourse.filter { skill in !set.contains { $0.skills.contains(skill) } }
        #expect(missing.isEmpty, "course \(course) lacks \(missing)")
    }
}

@Test func theSetCoversEveryLetterKeyKanaRowAndSkill() {
    let letters = Set(scenarios.flatMap(\.letters))
    #expect(letters == Set("abcdefghijklmnopqrstuvwxyz"))
    for (row, kana) in GameCoverage.kanaRows {
        #expect(scenarios.contains { $0.reading.contains(where: { kana.contains($0) }) }, "row \(row)")
    }
    for skill in GameSkill.allCases {
        #expect(scenarios.filter { $0.skills.contains(skill) }.count >= 2, "\(skill)")
    }
}

/// The keys column is what the coverage counts, so it has to be keys that type the scenario.
@Test func theKeysOfEachScenarioComposeToItsReading() {
    for scenario in scenarios {
        var kana = ""
        var typedOther = false
        for piece in scenario.pieces {
            switch piece {
            case .romaji(let run):
                let composed = bundledTable.compose(run, final: true)
                #expect(composed.pending.isEmpty)
                let text = composed.display
                #expect(!text.contains(where: { ("a"..."z").contains($0) }), "\(scenario.id): \(run) gives \(text)")
                kana += text
            case .latin(let word):
                typedOther = true
                #expect(scenario.surface.contains(word), "\(scenario.id): \(word)")
            case .other(let ch):
                if ("0"..."9").contains(ch) { typedOther = true }
                #expect(GameMatch.normalized(scenario.surface).contains(GameMatch.normalized(String(ch))) || ch == " ", "\(scenario.id): \(ch)")
            }
        }
        if !typedOther { #expect(kana == scenario.reading, "\(scenario.id): \(kana)") }
        for pick in scenario.picks { #expect(scenario.surface.contains(pick), "\(scenario.id): \(pick)") }
    }
}

/// SplitMix64, so the orders a test sees are the same on every run.
private struct Seeded: RandomNumberGenerator {
    var state: UInt64
    init(_ seed: UInt64) { state = seed }
    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
}

@Test func aRoundIsOneCourseInAFreshOrder() {
    var generator = SystemRandomNumberGenerator()
    let round = GameCourse.round(3, of: scenarios, using: &generator)
    #expect(round.count == GameCategory.roundLength)
    #expect(Set(round.map(\.id)) == Set(scenarios.filter { $0.course == 3 }.map(\.id)))
    #expect(Set(round.map(\.category)) == Set(GameCategory.allCases))
    let orders = (1...4).map { seed -> [String] in
        var seeded = Seeded(UInt64(seed))
        return GameCourse.round(3, of: scenarios, using: &seeded).map(\.id)
    }
    #expect(!orders.contains(scenarios.filter { $0.course == 3 }.map(\.id)))
    #expect(Set(orders).count == orders.count)
}

/// docs/experiments.md holds the table this code makes, so the two cannot drift apart.
@Test func theDocumentedCoverageIsTheComputedOne() throws {
    let doc = try String(contentsOf: testsDir.deletingLastPathComponent().deletingLastPathComponent().appending(path: "docs/experiments.md"), encoding: .utf8)
    let table = GameCoverage.markdown(scenarios)
    let start = "<!-- game-coverage -->\n", end = "<!-- /game-coverage -->"
    let documented = doc.components(separatedBy: start).dropFirst().first?.components(separatedBy: end).first
    if documented != "\n" + table + "\n" {
        let out = FileManager.default.temporaryDirectory.appending(path: "game-coverage.md")
        try table.write(to: out, atomically: true, encoding: .utf8)
        Issue.record("docs/experiments.md's coverage table is stale; the computed one is in \(out.path)")
    }
}

@Test func matchingFoldsWidthCaseAndSpacesOnly() {
    #expect(GameMatch.matches("会費は３０００円、当日払いです", "会費は3000円、当日払いです"))
    #expect(GameMatch.matches("zoom の画面をシェアします", "Zoomの画面をシェアします"))
    #expect(GameMatch.matches("渋谷　ラーメン おすすめ", "渋谷 ラーメン おすすめ"))
    #expect(GameMatch.matches("渋谷ラーメンおすすめ", "渋谷 ラーメン おすすめ"))
    #expect(GameMatch.matches("了解!", "オッケー、了解！") == false)
    #expect(!GameMatch.matches("写真を撮った", "写真を取った"))
    #expect(!GameMatch.matches("了解です", "了解です。"))
}

@Test func progressSaysHowMuchOfTheTargetIsInAndWhenItIsOff() {
    let target = "今日って何時に帰ってくる？"
    #expect(GameMatch.progress(field: "", target: target, composing: false) == .init(matched: 0, state: .onTrack))
    #expect(GameMatch.progress(field: "今日って", target: target, composing: false) == .init(matched: 4, state: .onTrack))
    #expect(GameMatch.progress(field: "今日ってなんじ", target: target, composing: true) == .init(matched: 4, state: .onTrack))
    #expect(GameMatch.progress(field: "今日って何時に変えて", target: target, composing: false) == .init(matched: 7, state: .off))
    #expect(GameMatch.progress(field: "今日って何時に帰ってくる?", target: target, composing: true).state == .onTrack)
    #expect(GameMatch.progress(field: "今日って何時に帰ってくる?", target: target, composing: false) == .init(matched: 13, state: .done))
    #expect(GameMatch.progress(field: "今日って何時に帰ってくる？ね", target: target, composing: false).state == .off)
    #expect(GameMatch.progress(field: "渋谷 ら", target: "渋谷 ラーメン おすすめ", composing: true).matched == 3)
}

private let epoch = Date(timeIntervalSince1970: 1_800_000_000)

private func record(
    _ scenario: Scenario, keyboard: TrialKeyboard = .typo, round: String = "r1", position: Int, ms: Int,
    outcome: GameInfo.Outcome = .matched, deletions: Int = 0, log: KeyboardLog? = nil, at: Date = epoch,
    mixed: Bool = false, text: String? = nil
) -> TrialRecord {
    let surface = text ?? scenario.surface
    var field = FieldLog()
    for _ in 0..<deletions {
        field.change(to: "xx", at: at)
        field.change(to: "x", at: at)
    }
    field.change(to: "x", at: at)
    field.change(to: outcome == .matched ? surface : "x?", at: at + Double(ms) / 1000)
    return TrialRecord(
        id: UUID().uuidString, at: at + Double(ms) / 1000, prompt: Prompt(id: scenario.id, surface: surface, reading: scenario.reading),
        grip: .twoThumbs, keyboard: keyboard, mode: .fix, field: field, log: log,
        client: .init(model: "m", system: "s", build: "b"),
        game: GameInfo(
            round: round, course: scenario.course, category: scenario.category, position: position, outcome: outcome,
            exact: outcome == .matched, waitMs: 800, mixed: mixed
        )
    )
}

private func round(
    _ course: Int, keyboard: TrialKeyboard, id: String, ms: Int, passing: Int? = nil, at: Date = epoch
) -> [TrialRecord] {
    scenarios.filter { $0.course == course }.enumerated().map { i, s in
        record(s, keyboard: keyboard, round: id, position: i + 1, ms: ms, outcome: i == passing ? .passed : .matched, at: at + Double(i * 60))
    }
}

@Test func theScoreIsTargetCharactersPerMinuteAndAPassAddsItsTimeButNoBest() {
    let course = scenarios.filter { $0.course == 1 }
    let characters = course.map(\.length).reduce(0, +)
    let clean = GameScore(round(1, keyboard: .typo, id: "a", ms: 5000))
    #expect(clean.characters == characters)
    #expect(clean.milliseconds == 60_000)
    #expect(clean.perMinute == characters)
    #expect(clean.countsForBest)
    let passed = GameScore(round(1, keyboard: .typo, id: "b", ms: 5000, passing: 0))
    #expect(passed.characters == characters - course[0].length)
    #expect(passed.milliseconds == 60_000)
    #expect(passed.passes == 1)
    #expect(!passed.countsForBest)
}

@Test func recordsWithNoTimeOrTheWrongKeyboardOrAnInterruptionScoreNothingAndVoidTheBest() {
    let course = scenarios.filter { $0.course == 1 }
    var rows = round(1, keyboard: .typo, id: "a", ms: 5000)
    let clean = GameScore(rows)
    for (i, change) in [(0, "pasted"), (1, "mixed"), (2, "interrupted")] {
        let s = course[i]
        rows[i] = record(
            s, position: i + 1, ms: change == "pasted" ? 0 : 5000, outcome: change == "interrupted" ? .interrupted : .matched,
            mixed: change == "mixed"
        )
    }
    let score = GameScore(rows)
    #expect(score.characters == clean.characters - course[0..<3].map(\.length).reduce(0, +))
    #expect(score.milliseconds == 9 * 5000)
    #expect(score.noTime == 1 && score.mixed == 1 && score.interrupted == 1)
    #expect(!score.countsForBest)
    #expect(GameBook(rows).best(on: .typo) == nil)
    #expect(GameMeasures(rows).matched == 9)
}

@Test func replayingACourseOnOneKeyboardLeavesEveryRatioAtOne() throws {
    var records = round(1, keyboard: .typo, id: "t1", ms: 4000) + round(2, keyboard: .typo, id: "t2", ms: 2000)
        + round(1, keyboard: .apple, id: "a1", ms: 4000) + round(2, keyboard: .apple, id: "a2", ms: 2000)
    for replay in 1...3 {
        records += round(2, keyboard: .typo, id: "t2-\(replay)", ms: 2000, at: epoch + Double(replay * 86_400))
    }
    let pair = GameComparison(GameBook(records), .typo, .apple)
    for category in GameCategory.allCases {
        #expect(pair.cell(category: category).ratio == 1, "\(category)")
        #expect(pair.cell(category: category).common == 2 * category.perRound)
    }
    for course in [1, 2] { #expect(pair.cell(course: course).ratio == 1) }
    #expect(pair.cell().common == 24)
    let report = GameReport.text(records)
    let comparison = try #require(report.components(separatedBy: "Typo 日本語 vs Apple ローマ字").last)
    let rows = comparison.split(separator: "\n").dropFirst(2)
    #expect(rows.count == 8 + 2 + 1)
    #expect(rows.allSatisfy { $0.contains("\t1.00\t") }, "\(comparison)")
}

@Test func theLatestMatchOfASentenceIsTheOneCompared() {
    let typoSlow = round(1, keyboard: .typo, id: "t1", ms: 4000)
    let typoFast = round(1, keyboard: .typo, id: "t2", ms: 2000, at: epoch + 86_400)
    let apple = round(1, keyboard: .apple, id: "a1", ms: 4000)
    for records in [typoSlow + typoFast + apple, typoFast + apple + typoSlow] {
        let all = GameComparison(GameBook(records), .typo, .apple).cell()
        #expect(all.common == 12)
        #expect(all.ratio == 2)
    }
    // A later record that was pasted or typed on another keyboard does not replace a measured one.
    let later = scenarios.filter { $0.course == 1 }.enumerated().flatMap { i, s in
        [record(s, round: "t3", position: i + 1, ms: 0, at: epoch + 172_800),
         record(s, round: "t3", position: i + 1, ms: 500, at: epoch + 172_900, mixed: true)]
    }
    #expect(GameComparison(GameBook(typoSlow + typoFast + later + apple), .typo, .apple).cell().ratio == 2)
}

@Test func theSameExportReadTwiceCountsOnce() {
    let records = round(1, keyboard: .typo, id: "t1", ms: 4000) + round(1, keyboard: .apple, id: "a1", ms: 2000, passing: 3)
    #expect(GameBook(records + records).records.count == 24)
    #expect(GameReport.text(records + records) == GameReport.text(records))
    let report = GameReport.text(records)
    #expect(report.contains("Typo 日本語 vs Apple ローマ字: 11 sentences both got in"))
    #expect(report.contains("\t0.50\t12/12\t11/12\n"))
}

@Test func aSentenceEitherKeyboardDidNotGetInIsCountedNotTimed() throws {
    let typo = round(1, keyboard: .typo, id: "t1", ms: 4000, passing: 0)
    let apple = round(1, keyboard: .apple, id: "a1", ms: 4000)
    let first = scenarios.filter { $0.course == 1 }[0]
    let pair = GameComparison(GameBook(typo + apple), .typo, .apple)
    let cell = pair.cell(category: first.category)
    #expect(cell.common == first.category.perRound - 1)
    #expect(cell.a.typed == cell.a.offered - 1 && cell.b.typed == cell.b.offered)
    if cell.common > 0 { #expect(cell.ratio == 1) }
    // A category Typo got nothing in: no ratio, marked behind, and "-" on the Mac, never 0.00.
    let search = scenarios.filter { $0.course == 1 && $0.category == .search }[0]
    let index = scenarios.filter { $0.course == 1 }.firstIndex(of: search)!
    let passedSearch = round(1, keyboard: .typo, id: "t2", ms: 4000, passing: index)
    let none = GameComparison(GameBook(passedSearch + apple), .typo, .apple).cell(category: .search)
    #expect(none.common == 0 && none.ratio == nil && none.aBehind)
    #expect(GameReport.text(passedSearch + apple).contains("search\t0\t-\t-\t-\t0/1\t1/1\n"))
    let comparison = try #require(GameReport.text(passedSearch + apple).components(separatedBy: " vs ").last)
    #expect(!comparison.contains("0.00"))
}

@Test func typoIsBehindWhenATenthSlowerOrNothingGotIn() {
    func cell(typo: Int, apple: Int) -> GameComparison.Cell {
        let s = scenarios[0]
        return GameComparison(GameBook([record(s, position: 1, ms: typo), record(s, keyboard: .apple, position: 1, ms: apple)]), .typo, .apple).cell()
    }
    #expect(cell(typo: 10_000, apple: 8_000).aBehind)
    #expect(!cell(typo: 10_000, apple: 9_500).aBehind)
    #expect(!cell(typo: 8_000, apple: 10_000).aBehind)
}

@Test func typoMeasuresCountWhatItsLogHolds() throws {
    let scenario = scenarios[0]
    var log = KeyboardLog(session: "s", layout: .init(name: "iphone-390-ios27", version: 3))
    log.backspaces = 2
    log.compositions = [
        CompositionLog(taps: [], typed: 6, backspaces: 1, text: "オッケー", end: .typed, candidate: 1, whole: true, choice: .candidate, spaces: 1, openedList: false),
        CompositionLog(taps: [], typed: 7, backspaces: 0, text: "了解", end: .candidate, candidate: 3, whole: true, choice: .more, spaces: 0, openedList: true),
    ]
    let m = GameMeasures([record(scenario, position: 1, ms: 3000, deletions: 2, log: log)])
    #expect(m.deletions == 2)
    let typo = try #require(m.typo)
    #expect(typo.actions == 6 + 7 + 2 + 1 + 1)
    #expect(typo.actionsPerCharacter == Double(17) / Double(scenario.length))
    #expect(typo.spaceChosen == 1 && typo.tapped == 1 && typo.more == 1 && typo.openedList == 1)
    #expect(typo.positions == [1: 1, 3: 1])
    #expect(GameMeasures([record(scenario, keyboard: .apple, position: 1, ms: 3000)]).typo == nil)
}

@Test func aGameRecordCarriesItsRoundUnderSnakeCaseKeys() throws {
    let r = record(scenarios[0], position: 4, ms: 1234, mixed: true)
    let json = try #require(try JSONSerialization.jsonObject(with: JSONEncoder().encode(r)) as? [String: Any])
    let game = try #require(json["game"] as? [String: Any])
    #expect(game["round"] as? String == "r1")
    #expect(game["course"] as? Int == 1)
    #expect(game["category"] as? String == "reply")
    #expect(game["position"] as? Int == 4)
    #expect(game["outcome"] as? String == "matched")
    #expect(game["wait_ms"] as? Int == 800)
    #expect(game["measured"] as? Bool == false)
    #expect(game["mixed"] as? Bool == true)
    #expect(json["elapsed_ms"] as? Int == 1234)
    #expect(try JSONDecoder().decode(TrialRecord.self, from: JSONEncoder().encode(r)) == r)
}

/// A game record written before `measured`, `mixed` and `interrupted` still reads, and counts.
@Test func readsGameRecordsWrittenBeforeTheExclusions() throws {
    let line = #"{"backspace_enabled":true,"client":{"build":"b","model":"m","system":"s"},"deletions":0,"elapsed_ms":4000,"game":{"category":"reply","course":1,"exact":true,"outcome":"matched","position":1,"round":"r","wait_ms":900},"grip":"two-thumbs","id":"x","keyboard":"apple","mode":"fix","prompt":"オッケー、了解！","prompt_id":"g001","reading":"おっけーりょうかい","received_at":"2026-11-23T21:00:00.000+09:00","rerank":false,"taps":[],"text":"オッケー、了解！"}"#
    let record = try JSONDecoder().decode(TrialRecord.self, from: Data(line.utf8))
    #expect(record.game?.measured == nil && record.game?.mixed == nil)
    #expect(record.measured)
}

// MARK: Rounds

@MainActor
private final class FakeHost: GameHost {
    private var clock = epoch
    /// How far each reading of the clock moves it, as a real clock moves while code runs.
    var tick: TimeInterval = 0
    var now: Date {
        get { defer { clock += tick }; return clock }
        set { clock = newValue }
    }
    let client = TrialRecord.Client(model: "m", system: "s", build: "b")
    private(set) var session: String?
    private(set) var opened: [String] = []
    private(set) var saved: [TrialRecord] = []
    /// What the keyboard wrote under the session.
    var log: KeyboardLog?
    private var pending: [(at: Date, work: @MainActor () -> Void)] = []

    func openSession(for scenario: Scenario) {
        session = scenario.id
        opened.append(scenario.id)
    }

    func readLog() -> KeyboardLog? { session == nil ? nil : log }

    func endSession() {
        session = nil
        log = nil
    }

    func save(_ record: TrialRecord) throws { saved.append(record) }

    func removeAll() throws { saved = [] }

    func after(_ seconds: TimeInterval, _ work: @escaping @MainActor () -> Void) { pending.append((now + seconds, work)) }

    /// Moves the clock on and runs what came due.
    func wait(_ seconds: TimeInterval) {
        now += seconds
        let due = pending.filter { $0.at <= now }
        pending.removeAll { $0.at <= now }
        for item in due { item.work() }
    }
}

@MainActor
private func playing(_ keyboard: TrialKeyboard = .apple) -> (GamePlay, FakeHost) {
    let host = FakeHost()
    let play = GamePlay(host: host, scenarios: scenarios, records: [], keyboard: keyboard, grip: .twoThumbs, rerank: false)
    play.activate()
    play.start()
    return (play, host)
}

/// Types the live scenario the way a keyboard does: a first key, then the text, then the match.
@MainActor
private func type(_ play: GamePlay, _ host: FakeHost, seconds: TimeInterval = 2) {
    guard let target = play.scenario?.surface else { return }
    play.observe("x", composing: true, shown: play.shown)
    host.wait(seconds)
    play.observe(target, composing: false, shown: play.shown)
}

@MainActor
@Test func aRoundPlayedThroughEndsOnItsResult() throws {
    let (play, host) = playing()
    var seen: [String] = []
    for _ in 0..<GameCategory.roundLength {
        seen.append(try #require(play.scenario?.id))
        #expect(host.session == play.scenario?.id)
        type(play, host)
        host.wait(GamePlay.matchPause)
    }
    #expect(play.phase == .result(play.roundID))
    #expect(Set(seen) == Set(scenarios.filter { $0.course == 1 }.map(\.id)))
    #expect(host.saved.count == 12 && host.saved.allSatisfy(\.measured))
    #expect(GameScore(host.saved).countsForBest)
    #expect(host.session == nil)
}

@MainActor
@Test func quittingDuringThePauseAfterAMatchLeavesNothingBehind() {
    let (play, host) = playing()
    type(play, host)
    #expect(play.cleared == .matched)
    let opened = host.opened.count
    play.quit()
    host.wait(1)
    #expect(play.phase == .ready)
    #expect(play.scenario == nil)
    #expect(host.session == nil)
    #expect(host.opened.count == opened)
    play.start()
    #expect(play.position == 0)
    #expect(host.session == play.scenario?.id)
    host.wait(1)
    #expect(play.position == 0)
    #expect(host.saved.count == 1)
}

@MainActor
@Test func aRoundStartedRightAfterQuittingAPassBeginsAtItsFirstScenario() throws {
    let (play, host) = playing()
    play.observe("x", composing: true, shown: play.shown)
    host.wait(1)
    play.pass()
    play.quit()
    host.wait(0.1)
    play.start()
    let first = try #require(play.scenario)
    host.wait(GamePlay.matchPause)
    #expect(play.position == 0)
    #expect(play.scenario == first)
    #expect(host.session == first.id)
}

@MainActor
@Test func quittingDuringThePauseAfterTheLastScenarioShowsNoResult() {
    let (play, host) = playing()
    for _ in 0..<(GameCategory.roundLength - 1) {
        type(play, host)
        host.wait(GamePlay.matchPause)
    }
    type(play, host)
    play.quit()
    host.wait(1)
    #expect(play.phase == .ready)
}

@MainActor
@Test func inputMeantForAnEarlierScenarioIsDropped() {
    let (play, host) = playing()
    type(play, host)
    host.wait(GamePlay.matchPause)
    let target = play.scenario?.surface ?? ""
    play.observe(target, composing: false, shown: play.shown - 1)
    #expect(play.cleared == nil)
    #expect(host.saved.count == 1)
}

@MainActor
@Test func leavingDuringThePauseCancelsItAndComingBackMovesOn() throws {
    let (play, host) = playing()
    type(play, host)
    play.deactivate()
    host.wait(1)
    #expect(play.position == 0)
    #expect(host.session == nil)
    play.activate()
    #expect(play.position == 1)
    #expect(play.cleared == nil)
    #expect(host.session == play.scenario?.id)
    #expect(host.saved.count == 1)
}

@MainActor
@Test func leavingDuringAScenarioEndsItAsInterruptedAndVoidsTheBest() throws {
    let (play, host) = playing()
    let first = try #require(play.scenario)
    play.observe("x", composing: true, shown: play.shown)
    host.wait(3)
    play.deactivate()
    let interrupted = try #require(host.saved.last)
    #expect(interrupted.game?.outcome == .interrupted)
    #expect(interrupted.promptID == first.id)
    #expect(interrupted.elapsedMs == 3000)
    #expect(!interrupted.measured)
    play.activate()
    #expect(play.position == 1)
    #expect(play.scenario != first)
    for _ in 1..<GameCategory.roundLength {
        type(play, host)
        host.wait(GamePlay.matchPause)
    }
    #expect(play.phase == .result(play.roundID))
    #expect(host.saved.count == 12)
    #expect(!GameScore(host.saved).countsForBest)
    #expect(play.book.best(on: .apple) == nil)
}

@MainActor
@Test func aMatchConfirmedLaterThanTheTextChangedIsTimedToTheConfirmation() throws {
    let (play, host) = playing()
    let target = try #require(play.scenario?.surface)
    play.observe("x", composing: true, shown: play.shown)
    host.wait(1)
    play.observe(target, composing: true, shown: play.shown)
    host.wait(0.2)
    play.observe(target, composing: false, shown: play.shown)
    let saved = try #require(host.saved.last)
    #expect(saved.elapsedMs == 1200)
    #expect(saved.measured)
}

// MARK: Ruling B: text comes from the keyboard only

/// The field refuses every edit-menu route that puts text in without the keyboard.
@Test func theGameFieldTakesTextFromTheKeyboardOnly() {
    for action in [
        "paste:", "pasteAndMatchStyle:", "pasteAndGo:", "pasteAndSearch:", "captureTextFromCamera:", "replace:",
        "_promptForReplace:", "_translate:", "_share:", "undo:", "redo:", "toggleBoldface:",
    ] {
        #expect(!GameField.allows(action: action), "\(action)")
    }
    for action in ["select:", "selectAll:", "copy:", "cut:", "delete:"] {
        #expect(GameField.allows(action: action), "\(action)")
    }
}

/// With paste refused, whole text arriving from an empty field can only come from the keyboard,
/// in one change, so its time is zero and it falls out by the one test.
@MainActor
@Test func textThatArrivesWholeFromAnEmptyFieldHasNoTime() throws {
    let (play, host) = playing()
    let target = try #require(play.scenario?.surface)
    host.wait(2)
    play.observe(target, composing: false, shown: play.shown)
    let whole = try #require(host.saved.last)
    #expect(whole.elapsedMs == 0)
    #expect(whole.game?.measured == false && !whole.measured && whole.leftOut == .noTime)
    #expect(play.notice?.contains("時間が 0") == true)
}

/// The review's reproduction: a space, then the whole sentence in one change 1 ms later. The
/// field cannot take it as a paste; in the model it is timed honestly, first change to match.
@MainActor
@Test func aSpaceThenTheWholeSentenceIsTimedFromTheSpace() throws {
    let (play, host) = playing()
    let target = try #require(play.scenario?.surface)
    play.observe(" ", composing: false, shown: play.shown)
    host.wait(0.001)
    play.observe(target, composing: false, shown: play.shown)
    let saved = try #require(host.saved.last)
    #expect(saved.elapsedMs == 1)
    #expect(saved.measured && saved.game?.measured == true)
}

// MARK: Ruling A: one test of measured

/// The review's reproduction: a match 0.4 ms after the first change is saved as 0 ms, so it is
/// flagged not measured and stays out of every figure.
@MainActor
@Test func aMatchUnderAMillisecondIsSavedAsZeroAndNotMeasured() throws {
    let (play, host) = playing()
    let target = try #require(play.scenario?.surface)
    play.observe("x", composing: false, shown: play.shown)
    host.wait(0.0004)
    play.observe(target, composing: false, shown: play.shown)
    let saved = try #require(host.saved.last)
    #expect(saved.elapsedMs == 0)
    #expect(saved.game?.measured == false && !saved.measured && saved.leftOut == .noTime)
    #expect(GameScore([saved]).characters == 0 && GameScore([saved]).noTime == 1)
    #expect(GameMeasures([saved]).matched == 0)
}

/// The flag written is the test applied to the time as saved, and a reader derives it again
/// rather than trusting a flag an older build wrote.
@Test func theFlagWrittenAndEveryReaderUseTheOneTest() throws {
    let s = scenarios[0]
    for outcome in [GameInfo.Outcome.matched, .passed, .interrupted] {
        for ms in [0, 1, 2000] {
            for mixed in [false, true] {
                let r = record(s, position: 1, ms: ms, outcome: outcome, mixed: mixed)
                let expected = ms > 0 && !mixed && outcome != .interrupted
                #expect(r.game?.measured == expected && r.measured == expected, "\(outcome) \(ms) \(mixed)")
                #expect(GameInfo.measured(elapsedMs: r.elapsedMs, outcome: outcome, mixed: mixed) == expected)
            }
        }
    }
    func read(_ game: String, ms: Int) throws -> TrialRecord {
        let line = #"{"backspace_enabled":true,"client":{"build":"b","model":"m","system":"s"},"deletions":0,"elapsed_ms":"# + "\(ms)"
            + #","game":{"category":"reply","course":1,"exact":true,"position":1,"round":"r","wait_ms":900,"# + game
            + #"},"grip":"two-thumbs","id":"x","keyboard":"apple","mode":"fix","prompt":"オッケー、了解！","prompt_id":"g001","reading":"おっけーりょうかい","received_at":"2026-11-23T21:00:00.000+09:00","rerank":false,"taps":[],"text":"オッケー、了解！"}"#
        return try JSONDecoder().decode(TrialRecord.self, from: Data(line.utf8))
    }
    #expect(try !read(#""outcome":"matched","measured":true,"mixed":false"#, ms: 0).measured)
    #expect(try read(#""outcome":"matched","measured":false,"mixed":false"#, ms: 1200).measured)
}

@MainActor
@Test func aConversionOfTypedKanaInOneChangeIsMeasured() throws {
    let (play, host) = playing()
    let scenario = try #require(play.scenario)
    play.observe(String(scenario.reading.prefix(1)), composing: true, shown: play.shown)
    host.wait(1)
    play.observe(scenario.reading, composing: true, shown: play.shown)
    host.wait(1)
    play.observe(scenario.surface, composing: false, shown: play.shown)
    #expect(host.saved.last?.game?.measured == true)
    #expect(host.saved.last?.measured == true)
}

@MainActor
@Test func aPassIsTimedToItsPress() throws {
    let (play, host) = playing()
    play.observe("x", composing: true, shown: play.shown)
    host.wait(3)
    play.pass()
    let passed = try #require(host.saved.last)
    #expect(passed.game?.outcome == .passed)
    #expect(passed.elapsedMs == 3000)
}

private func typoLog(compositions: Int) -> KeyboardLog {
    var log = KeyboardLog(session: "s", layout: .init(name: "iphone-390-ios27", version: 3))
    log.compositions = (0..<compositions).map { _ in
        CompositionLog(taps: [], typed: 3, backspaces: 0, text: "x", end: .enter, candidate: nil, whole: true)
    }
    return log
}

@MainActor
@Test func aTypoLogUnderAnotherKeyboardsNameIsMixed() throws {
    let (play, host) = playing(.apple)
    host.log = typoLog(compositions: 1)
    type(play, host)
    let mixed = try #require(host.saved.last)
    #expect(mixed.game?.mixed == true)
    #expect(!mixed.measured)
    #expect(GameScore([mixed]).mixed == 1)
    #expect(GameComparison(GameBook(host.saved + [record(scenarios[0], keyboard: .typo, position: 1, ms: 1000)]), .typo, .apple).cell().common == 0)
}

@MainActor
@Test func aTypoRoundWithoutItsLogIsMixedButAPassIsNot() throws {
    let (play, host) = playing(.typo)
    type(play, host)
    #expect(host.saved.last?.game?.mixed == true)
    host.wait(GamePlay.matchPause)
    host.log = typoLog(compositions: 2)
    type(play, host)
    #expect(host.saved.last?.game?.mixed == false)
    host.wait(GamePlay.matchPause)
    play.observe("x", composing: true, shown: play.shown)
    play.pass()
    #expect(host.saved.last?.game?.mixed == false)
    #expect(GameKeyboardCheck.mixed(chosen: .apple, log: nil, outcome: .matched) == false)
}

// MARK: Ruling C: a sentence is its id and its text

/// The review's reproduction: g079 was "ユニクロ 営業時間" before ec481b1 and "Netflix おすすめ 映画"
/// after, so an old record on one keyboard and a new one on the other are two sentences.
@Test func aScenarioWhoseTextChangedIsAnotherSentence() throws {
    let g079 = try #require(scenarios.first { $0.id == "g079" })
    let old = record(g079, keyboard: .apple, position: 1, ms: 2000, text: "ユニクロ 営業時間")
    let new = record(g079, keyboard: .typo, position: 1, ms: 4000)
    let cell = GameComparison(GameBook([old, new]), .typo, .apple).cell()
    #expect(cell.common == 0 && cell.ratio == nil)
    #expect(cell.a.typed == 1 && cell.a.offered == 1 && cell.b.typed == 1 && cell.b.offered == 1)
    let report = GameReport.text([old, new])
    #expect(report.contains("Typo 日本語 vs Apple ローマ字: 0 sentences both got in"))
    #expect(report.contains("search\t0\t-\t-\t-\t1/1\t1/1\n"))
    // The same id and text on both sides is one sentence, and a later record of the old text on
    // the same keyboard does not stand in for the new one.
    let same = record(g079, keyboard: .apple, position: 1, ms: 2000)
    let laterOld = record(g079, keyboard: .typo, position: 1, ms: 1000, at: epoch + 86_400, text: "ユニクロ 営業時間")
    let pair = GameComparison(GameBook([old, new, same, laterOld]), .typo, .apple).cell()
    #expect(pair.common == 2)
    #expect(pair.ratio == Double(2000 + 2000) / Double(4000 + 1000))
}

// MARK: Ruling D: counts never disappear

/// The review's reproduction: Apple got all twelve of course 1 in and Typo passed all twelve. No
/// sentence is common, yet both counts show, on screen and on the Mac, and no speed is compared.
@Test func bothKeyboardsCountsShowWithNoSentenceInCommon() throws {
    let course = scenarios.filter { $0.course == 1 }
    let apple = round(1, keyboard: .apple, id: "a1", ms: 3000)
    let typo = course.enumerated().map { i, s in record(s, round: "t1", position: i + 1, ms: 2000, outcome: .passed) }
    let book = GameBook(apple + typo)
    for keyboard in [TrialKeyboard.typo, .apple] {
        let pair = try #require(GameComparison.pair(for: keyboard, in: book))
        #expect(pair.a == .typo && pair.b == .apple && pair.bothPlayed)
    }
    let pair = try #require(GameComparison.typoPairs(in: book).first)
    let all = pair.cell()
    #expect(all.common == 0 && all.ratio == nil)
    #expect(all.a.typed == 0 && all.a.offered == 12 && all.a.passedAll)
    #expect(all.b.typed == 12 && all.b.offered == 12 && !all.b.passedAll)
    for category in GameCategory.allCases {
        let cell = pair.cell(category: category)
        #expect(cell.a.offered == category.perRound && cell.b.typed == category.perRound, "\(category)")
    }
    let report = GameReport.text(apple + typo)
    #expect(report.contains("course 1\t0\t-\t-\t-\t0/12\t12/12\n"))
    #expect(report.contains("all\t0\t-\t-\t-\t0/12\t12/12\n"))
    // One keyboard alone is no comparison.
    #expect(GameComparison.pair(for: .apple, in: GameBook(apple)) == nil)
    #expect(GameComparison.typoPairs(in: GameBook(apple)).isEmpty)
}

// MARK: Ruling E: an average divides by what it sums over

/// The review's reproduction: one measured search sentence with 4 deletions reads 4.00 per
/// sentence, and a mixed or interrupted record beside it leaves that as it is.
@Test func leftOutRecordsDoNotMoveAPerSentenceAverage() throws {
    let search = try #require(scenarios.first { $0.category == .search })
    let measured = record(search, position: 1, ms: 3000, deletions: 4)
    func deletionsPerSentence(_ records: [TrialRecord]) throws -> String {
        let row = try #require(GameReport.text(records).split(separator: "\n").first { $0.hasPrefix("search\t") })
        return String(row.split(separator: "\t")[6])
    }
    #expect(try deletionsPerSentence([measured]) == "4.00")
    let mixed = record(search, position: 2, ms: 3000, mixed: true)
    let interrupted = record(search, position: 3, ms: 3000, outcome: .interrupted)
    let instant = record(search, position: 4, ms: 0)
    #expect(try deletionsPerSentence([measured, mixed]) == "4.00")
    #expect(try deletionsPerSentence([measured, interrupted]) == "4.00")
    #expect(try deletionsPerSentence([measured, mixed, interrupted, instant]) == "4.00")
    #expect(GameMeasures([measured, mixed, interrupted, instant]).leftOut == 3)
    #expect(try deletionsPerSentence([mixed]) == "-")
    // Actions per character sums both over the matches, so a pass's keys do not raise it.
    var log = KeyboardLog(session: "s", layout: .init(name: "iphone-390-ios27", version: 3))
    log.compositions = [CompositionLog(taps: [], typed: 10, backspaces: 0, text: "x", end: .enter, candidate: nil, whole: true)]
    let typed = record(search, position: 1, ms: 3000, log: log)
    var passLog = log
    passLog.compositions = [CompositionLog(taps: [], typed: 30, backspaces: 0, text: "x", end: .enter, candidate: nil, whole: true)]
    let passed = record(search, position: 2, ms: 3000, outcome: .passed, log: passLog)
    let alone = try #require(GameMeasures([typed]).typo?.actionsPerCharacter)
    #expect(GameMeasures([typed, passed]).typo?.actionsPerCharacter == alone)
}

/// A keyboard with finished rounds but no best says which of the reasons its rounds hold.
@Test func noBestSaysWhatKeptEachRoundFromIt() {
    let course = scenarios.filter { $0.course == 1 }
    var rows = round(1, keyboard: .typo, id: "a", ms: 5000)
    rows[0] = record(course[0], round: "a", position: 1, ms: 5000, mixed: true)
    let book = GameBook(rows)
    #expect(book.best(on: .typo) == nil)
    #expect(book.noBest(on: .typo) == "終えた回のどれにも、キーボードが合わない文があります")
    rows[1] = record(course[1], round: "a", position: 2, ms: 5000, outcome: .passed)
    #expect(GameBook(rows).noBest(on: .typo) == "終えた回のどれにも、パス、キーボードが合わない文があります")
}

// MARK: The third review

/// Text that arrives whole in one change has no time even while the clock runs under the code
/// that sees it: the change and the match it makes are one moment.
@MainActor
@Test func aChangeAndTheMatchItMakesAreOneMoment() throws {
    let (play, host) = playing()
    let target = try #require(play.scenario?.surface)
    host.wait(2)
    host.tick = 0.001
    play.observe(target, composing: false, shown: play.shown)
    host.tick = 0
    let whole = try #require(host.saved.last)
    #expect(whole.elapsedMs == 0)
    #expect(!whole.measured && whole.leftOut == .noTime)
}

/// Apple got all twelve of course 1 in; Typo got eleven in and its search sentence is mixed. That
/// sentence was still offered to Typo: 11/12, and 0/1 for search.
@Test func aMixedSentenceWasStillOffered() throws {
    let course = scenarios.filter { $0.course == 1 }
    let apple = round(1, keyboard: .apple, id: "a1", ms: 3000)
    let typo = course.enumerated().map { i, s in
        record(s, round: "t1", position: i + 1, ms: 3000, mixed: s.category == .search)
    }
    let pair = try #require(GameComparison.typoPairs(in: GameBook(apple + typo)).first)
    let all = pair.cell()
    #expect(all.a.typed == 11 && all.a.offered == 12)
    #expect(all.b.typed == 12 && all.b.offered == 12)
    #expect(all.common == 11)
    let search = pair.cell(category: .search)
    #expect(search.a.typed == 0 && search.a.offered == 1 && search.common == 0)
    let report = GameReport.text(apple + typo)
    #expect(report.contains("11/12\t12/12\n"))
}

/// A pass with nothing typed has no time, so it is not measured, and the Mac report counts it
/// among the records left out, as `typo-ime trials` does.
@Test func aPassWithNoTimeIsCountedAsLeftOut() throws {
    let search = try #require(scenarios.first { $0.category == .search })
    let measured = record(search, position: 1, ms: 3000)
    let pass = record(search, position: 2, ms: 0, outcome: .passed)
    #expect(!pass.measured)
    let measures = GameMeasures([measured, pass])
    #expect(measures.scenarios == 2 && measures.matched == 1 && measures.leftOut == 1)
}

/// A category passed with nothing typed reads パス on the result, not 対象外, which is for a
/// category whose every record was set aside.
@Test func aCategoryPassedWithNothingTypedReadsAsAPass() throws {
    let search = try #require(scenarios.first { $0.category == .search })
    let pass = record(search, position: 1, ms: 0, outcome: .passed)
    let mixed = record(search, position: 2, ms: 3000, mixed: true)
    #expect(GameMeasures([pass]).speed == nil && GameMeasures([pass]).withoutSpeed == "パス")
    #expect(GameMeasures([pass, mixed]).withoutSpeed == "パス")
    #expect(GameMeasures([mixed]).withoutSpeed == "対象外")
    #expect(GameMeasures([pass]).leftOut == 1 && GameMeasures([pass]).setAside == 0)
}

// MARK: The keyboard's log in a round

private final class SharedClock {
    var now = epoch
}

/// The app's host on real collection files, as `AppGameHost` keeps them: a new session id for
/// each scenario, the log read by that id, and both removed when the scenario ends. The session
/// does not expire, since nothing here renews it.
@MainActor
private final class FilesHost: GameHost {
    let files: CollectionFiles
    let clock: SharedClock
    let client = TrialRecord.Client(model: "m", system: "s", build: "b")
    private(set) var saved: [TrialRecord] = []
    private var session: CollectionSession?
    private var pending: [(at: Date, work: @MainActor () -> Void)] = []

    init(files: CollectionFiles, clock: SharedClock) {
        self.files = files
        self.clock = clock
    }

    var now: Date { clock.now }

    func openSession(for scenario: Scenario) {
        endSession()
        let session = CollectionSession(id: UUID().uuidString, promptID: scenario.id, expires: .distantFuture, blocksBackspace: false)
        self.session = session
        try? files.write(session)
    }

    func readLog() -> KeyboardLog? { session.flatMap { files.readLog($0.id) } }

    func endSession() {
        if let session { files.removeLog(session.id) }
        files.removeSession()
        session = nil
    }

    func save(_ record: TrialRecord) throws { saved.append(record) }

    func removeAll() throws { saved = [] }

    func after(_ seconds: TimeInterval, _ work: @escaping @MainActor () -> Void) { pending.append((now + seconds, work)) }

    func wait(_ seconds: TimeInterval) {
        clock.now += seconds
        let due = pending.filter { $0.at <= now }
        pending.removeAll { $0.at <= now }
        for item in due { item.work() }
    }
}

/// The calls Typo 日本語's controller makes to its recorder for one composition.
private func compose(_ keys: String, _ text: String, end: CompositionLog.End, recorder: CollectionRecorder, clock: SharedClock) {
    let taps = keys.enumerated().map { i, key in TrialTap(key: String(key), x: Double(i), y: 2) }
    for tap in taps {
        recorder.typed(tap)
        clock.now += 0.2
    }
    recorder.committed(text, keys: taps, whole: true, end: end, candidate: end == .candidate ? 0 : nil)
}

/// The owner's first round on a phone: a letter typed after a scenario's last candidate and erased
/// before it matched left the keyboard's composition open, and the next scenario's first
/// composition (冷蔵庫の) went into it and was dropped at its commit, while the ones after it were
/// logged.
@MainActor
@Test func aKeyErasedAtTheEndOfAScenarioTakesNothingFromTheNext() throws {
    let root = FileManager.default.temporaryDirectory.appending(path: "game-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: root) }
    let files = CollectionFiles(root: root)
    let clock = SharedClock()
    let host = FilesHost(files: files, clock: clock)
    let recorder = CollectionRecorder(files: files, layout: KeyboardLog.Layout(name: "l", version: 3), now: { clock.now })
    let play = GamePlay(host: host, scenarios: scenarios, records: [], keyboard: .typo, grip: .twoThumbs, rerank: false)
    play.activate()
    play.start()

    let first = try #require(play.scenario)
    play.observe("か", composing: true, shown: play.shown)
    compose("ka", "か", end: .candidate, recorder: recorder, clock: clock)
    recorder.typed(TrialTap(key: "r", x: 0, y: 2))
    clock.now += 0.2
    recorder.backspace(composing: true)
    play.observe(first.surface, composing: false, shown: play.shown)
    host.wait(GamePlay.matchPause)

    let second = try #require(play.scenario)
    clock.now += 1
    play.observe("れ", composing: true, shown: play.shown)
    compose("reizoukono", "冷蔵庫の", end: .enter, recorder: recorder, clock: clock)
    compose("zeri-", "ゼリー", end: .enter, recorder: recorder, clock: clock)
    compose("tabeteii", "食べていい", end: .candidate, recorder: recorder, clock: clock)
    play.observe(second.surface, composing: false, shown: play.shown)

    #expect(host.saved.count == 2)
    let erased = try #require(host.saved.first)
    #expect(erased.compositions?.map(\.text) == ["か"])
    #expect(erased.uncommitted == 1 && erased.backspaces == 1)
    // ka, the backspace, the r in no composition and the candidate tap.
    #expect(GameMeasures([erased]).typo?.actions == 5)
    let record = try #require(host.saved.last)
    #expect(record.compositions?.map(\.text) == ["冷蔵庫の", "ゼリー", "食べていい"])
    #expect(record.taps.map(\.key).joined() == "reizoukonozeri-tabeteii")
    #expect(record.compositions?.allSatisfy(\.whole) == true)
    #expect(record.uncommitted == 0)
    #expect(record.measured)
}

/// A sentence that ends in 。 is not over while the composition holding the 。 is open, though
/// the field shows the sentence: the 。 joins the composition, Enter is still to press, and the
/// time runs to that commit.
@MainActor
@Test func aSentenceEndingInAPeriodIsMatchedAtItsCommit() async throws {
    let root = FileManager.default.temporaryDirectory.appending(path: "game-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: root) }
    let files = CollectionFiles(root: root)
    let clock = SharedClock()
    let host = FilesHost(files: files, clock: clock)
    let recorder = CollectionRecorder(files: files, layout: KeyboardLog.Layout(name: "l", version: 3), now: { clock.now })
    let scenario = Scenario(id: "g001", surface: "か2。", reading: "か2。", category: .chat, course: 1, keys: "ka2。", picks: [])
    let play = GamePlay(host: host, scenarios: [scenario], records: [], keyboard: .typo, grip: .twoThumbs, rerank: false)
    play.activate()
    play.start()
    let dictionary = testsDir.appending(path: "../../data/lexicon/mozc.tlex").standardizedFileURL.path
    let composer = Composer(client: LocalDecoder(path: dictionary, learning: nil), table: bundledTable)
    for key in "ka2。" {
        clock.now += 0.2
        let tap = Tap(key: String(key), x: 1, y: 2)
        composer.type(tap) { _ in Issue.record("unexpected commit") }
        recorder.typed(TrialTap(key: tap.key, x: tap.x, y: tap.y))
        play.observe(composer.markedText, composing: composer.isComposing, shown: play.shown)
    }
    #expect(composer.markedText == "か2。")
    #expect(play.cleared == nil && host.saved.isEmpty)

    clock.now += 1
    let keys = composer.keys.map { TrialTap(key: $0.key, x: $0.x, y: $0.y) }
    let committed = await composer.commit()
    recorder.committed(committed, keys: keys, whole: true, end: .enter, candidate: nil)
    play.observe(committed, composing: composer.isComposing, shown: play.shown)
    #expect(play.cleared == .matched)
    let saved = try #require(host.saved.first)
    #expect(saved.text == "か2。")
    #expect(saved.elapsedMs == 1600)
    #expect(saved.game?.measured == true)
}

/// A digit left composing when the sentence is passed still marks the record, so `trials` and
/// `fit` leave it out: k, a, Enter, 2, パス saves か2 with the taps k and a.
@MainActor
@Test func aDigitLeftComposingAtAPassMarksTheRecord() throws {
    let root = FileManager.default.temporaryDirectory.appending(path: "game-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: root) }
    let files = CollectionFiles(root: root)
    let clock = SharedClock()
    let host = FilesHost(files: files, clock: clock)
    let recorder = CollectionRecorder(files: files, layout: KeyboardLog.Layout(name: "l", version: 3), now: { clock.now })
    let play = GamePlay(host: host, scenarios: scenarios, records: [], keyboard: .typo, grip: .twoThumbs, rerank: false)
    play.activate()
    play.start()
    play.observe("か", composing: true, shown: play.shown)
    compose("ka", "か", end: .enter, recorder: recorder, clock: clock)
    play.observe("か", composing: false, shown: play.shown)
    recorder.typed(TrialTap(key: "2", x: 0, y: 2))
    play.observe("か2", composing: true, shown: play.shown)
    clock.now += 1
    play.pass()

    let passed = try #require(host.saved.last)
    #expect(passed.game?.outcome == .passed)
    #expect(passed.taps.map(\.key) == ["k", "a"])
    #expect(passed.offPageKeys == 1)
}

@MainActor
@Test func emojiInAGameFieldIsKeptOutsideTheLetterLog() throws {
    let root = FileManager.default.temporaryDirectory.appending(path: "game-emoji-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: root) }
    let files = CollectionFiles(root: root)
    let clock = SharedClock()
    let host = FilesHost(files: files, clock: clock)
    let recorder = CollectionRecorder(files: files, layout: KeyboardLog.Layout(name: "l", version: 3), now: { clock.now })
    let play = GamePlay(host: host, scenarios: scenarios, records: [], keyboard: .typo, grip: .twoThumbs, rerank: false)
    play.activate()
    play.start()

    play.observe("か", composing: true, shown: play.shown)
    compose("ka", "か", end: .enter, recorder: recorder, clock: clock)
    play.observe("か👍🏽", composing: false, shown: play.shown)
    compose("na", "な", end: .enter, recorder: recorder, clock: clock)
    play.observe("か👍🏽な", composing: false, shown: play.shown)
    play.pass()

    let record = try #require(host.saved.first)
    #expect(record.text == "か👍🏽な")
    #expect(record.game?.outcome == .passed)
    #expect(record.taps.map(\.key) == ["k", "a", "n", "a"])
    #expect(record.compositions?.map(\.text) == ["か", "な"])
    #expect(record.compositions?.map(\.typed) == [2, 2])
    #expect(record.compositions?.map(\.end) == [.enter, .enter])
    #expect(record.uncommitted == 0)
}

@MainActor
@Test(arguments: [KeyboardCommitKey.enter, .emoji])
func emojiAndEnterCommitDigitsAndSymbolsAndLeaveTheSameGameRecord(key: KeyboardCommitKey) async throws {
    let root = FileManager.default.temporaryDirectory.appending(path: "game-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: root) }
    let files = CollectionFiles(root: root)
    let clock = SharedClock()
    let host = FilesHost(files: files, clock: clock)
    let recorder = CollectionRecorder(files: files, layout: KeyboardLog.Layout(name: "l", version: 3), now: { clock.now })
    let play = GamePlay(host: host, scenarios: scenarios, records: [], keyboard: .typo, grip: .twoThumbs, rerank: false)
    let composer = Composer(client: nil, table: bundledTable)
    play.activate()
    play.start()

    for (text, onLetters) in [("k", true), ("a", true), ("2", false), ("?", false)] {
        let typed = try #require(Literal.typed(text, language: "ja", onLetters: onLetters))
        let tap = Tap(key: typed, x: 1, y: 2)
        composer.type(tap) { _ in Issue.record("unexpected commit before the commit key") }
        recorder.typed(TrialTap(key: tap.key, x: tap.x, y: tap.y))
        clock.now += 0.2
    }
    play.observe("か2？", composing: true, shown: play.shown)
    try #require(key.action(isComposing: composer.isComposing) == .commit)
    let keys = composer.keys.map { TrialTap(key: $0.key, x: $0.x, y: $0.y) }
    let whole = composer.keysCoverComposition
    let committed = await composer.commit()
    recorder.committed(committed, keys: keys, whole: whole, end: .enter, candidate: nil)
    #expect(!composer.isComposing)

    // The controller inserts the emoji in the host and records Backspace outside the composition.
    play.observe(committed + "👍🏽", composing: false, shown: play.shown)
    recorder.backspace(composing: composer.isComposing)
    play.observe(committed, composing: false, shown: play.shown)
    play.pass()

    let record = try #require(host.saved.first)
    #expect(record.text == "か2？")
    #expect(record.taps.map(\.key) == ["k", "a", "2", "？"])
    #expect(record.offPageKeys == 2)
    #expect(record.backspaces == 1)
    #expect(record.compositions?.map(\.end) == [.enter])
    #expect(record.compositions?.map(\.typed) == [4])
    #expect(record.compositions?.map(\.backspaces) == [0])
    #expect(record.uncommitted == 0)
}
