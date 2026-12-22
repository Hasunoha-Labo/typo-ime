import Foundation

/// What a scenario stands for in everyday typing, in the order of how often it is typed.
enum GameCategory: String, CaseIterable, Codable {
    case reply, chat, polite, search, schedule, mixed, names, long

    var label: String {
        switch self {
        case .reply: "返事・あいさつ"
        case .chat: "ふだんの会話"
        case .polite: "ていねい・仕事"
        case .search: "検索"
        case .schedule: "予定・数字"
        case .mixed: "英字・カタカナ"
        case .names: "地名・人名"
        case .long: "長い文"
        }
    }

    /// Scenarios of it in a round: everyday kinds more often, every kind at least once.
    var perRound: Int {
        switch self {
        case .reply, .chat, .polite, .schedule: 2
        case .search, .mixed, .names, .long: 1
        }
    }

    static var roundLength: Int { allCases.map(\.perRound).reduce(0, +) }
}

/// What a scenario makes the keyboard do, read from its text, keys and reading.
enum GameSkill: String, CaseIterable {
    case homophone, completion, longInput, punctuation, number, latin, space, symbol
    case longVowel, sokuon, smallKana, doubledN, smallVowel, rareRow

    var label: String {
        switch self {
        case .homophone: "同じ読みから選ぶ"
        case .completion: "補完が効く長い語"
        case .longInput: "長い入力（前から確定）"
        case .punctuation: "句読点・！？"
        case .number: "数字"
        case .latin: "英字（英語キーボード）"
        case .space: "空白"
        case .symbol: "記号（- %）"
        case .longVowel: "のばす音 ー"
        case .sokuon: "小さい っ"
        case .smallKana: "ゃ ゅ ょ"
        case .doubledN: "nn が要る ん"
        case .smallVowel: "ぁ ぃ ぅ ぇ ぉ（ふぁ てぃ）"
        case .rareRow: "まれな行（ぴゃ ゔ ぢ づ）"
        }
    }
}

/// One line of eval/corpus/game.tsv.
struct Scenario: Equatable {
    let id: String
    let surface: String
    let reading: String
    let category: GameCategory
    let course: Int
    /// The keys as typed: romaji, digits and punctuation as they are, and `{Word}` for a word
    /// typed in Latin letters.
    let keys: String
    /// Words to pick among others of the same reading.
    let picks: [String]

    static func parse(tsv: String) -> [Scenario] {
        tsv.split(whereSeparator: \.isNewline).dropFirst().compactMap { line in
            let f = line.split(separator: "\t", omittingEmptySubsequences: false).map(String.init)
            guard f.count >= 7, let category = GameCategory(rawValue: f[3]), let course = Int(f[4]) else { return nil }
            return Scenario(
                id: f[0], surface: f[1], reading: f[2], category: category, course: course, keys: f[5],
                picks: f[6].split(separator: " ").map(String.init)
            )
        }
    }

    /// The pieces of `keys`: romaji runs, Latin words, and single other keys.
    enum Piece: Equatable {
        case romaji(String)
        case latin(String)
        case other(Character)
    }

    var pieces: [Piece] {
        var pieces: [Piece] = []
        var run = ""
        var latin: String?
        for ch in keys {
            if var word = latin {
                if ch == "}" { pieces.append(.latin(word)); latin = nil } else { word.append(ch); latin = word }
                continue
            }
            if ch == "{" || !Self.isRomaji(ch) {
                if !run.isEmpty { pieces.append(.romaji(run)); run = "" }
                if ch == "{" { latin = "" } else { pieces.append(.other(ch)) }
            } else {
                run.append(ch)
            }
        }
        if !run.isEmpty { pieces.append(.romaji(run)) }
        return pieces
    }

    private static func isRomaji(_ ch: Character) -> Bool { ("a"..."z").contains(ch) || ch == "-" }

    /// The letter keys it takes, lowercased: those of the romaji and of the Latin words.
    var letters: [Character] {
        pieces.flatMap { piece -> [Character] in
            switch piece {
            case .romaji(let run): Array(run.filter(\.isLetter))
            case .latin(let word): Array(word.lowercased().filter { ("a"..."z").contains($0) })
            case .other: []
            }
        }
    }

    /// Characters of the target, spaces left out, since a space is not text to the reader.
    var length: Int { surface.filter { !$0.isWhitespace }.count }

    var skills: Set<GameSkill> {
        var skills = Set<GameSkill>()
        if !picks.isEmpty { skills.insert(.homophone) }
        if Self.longestRun(surface, where: Self.isKatakana) >= 4 || Self.longestRun(surface, where: Self.isKanji) >= 3 {
            skills.insert(.completion)
        }
        if longestInput >= 30 { skills.insert(.longInput) }
        if surface.contains(where: { "、。！？".contains($0) }) { skills.insert(.punctuation) }
        if surface.contains(where: \.isASCIIDigit) { skills.insert(.number) }
        if pieces.contains(where: { if case .latin = $0 { true } else { false } }) { skills.insert(.latin) }
        if surface.contains(" ") { skills.insert(.space) }
        if surface.contains(where: { "-%".contains($0) }) { skills.insert(.symbol) }
        if reading.contains("ー") { skills.insert(.longVowel) }
        if reading.contains("っ") { skills.insert(.sokuon) }
        if reading.contains(where: { "ゃゅょ".contains($0) }) { skills.insert(.smallKana) }
        if zip(reading, reading.dropFirst()).contains(where: { $0 == "ん" && "あいうえおやゆよなにぬねの".contains($1) }) {
            skills.insert(.doubledN)
        }
        if reading.contains(where: { "ぁぃぅぇぉ".contains($0) }) { skills.insert(.smallVowel) }
        if reading.contains(where: { "ゔぢづ".contains($0) }) || ["ぴゃ", "ぴゅ", "ぴょ"].contains(where: reading.contains) {
            skills.insert(.rareRow)
        }
        return skills
    }

    /// The most keys typed between two keys that end a composition (punctuation, a space, a
    /// Latin word), which is what a long input fixed by front parts needs. A digit counts as one.
    var longestInput: Int {
        var longest = 0
        var run = 0
        for piece in pieces {
            switch piece {
            case .romaji(let keys): run += keys.count
            case .other(let ch) where ch.isASCIIDigit: run += 1
            default: run = 0
            }
            longest = max(longest, run)
        }
        return longest
    }

    private static func isKatakana(_ ch: Character) -> Bool {
        ch == "ー" || ch.unicodeScalars.allSatisfy { (0x30A0...0x30FF).contains($0.value) }
    }

    private static func isKanji(_ ch: Character) -> Bool {
        ch.unicodeScalars.allSatisfy { (0x4E00...0x9FFF).contains($0.value) || $0.value == 0x3005 }
    }

    private static func longestRun(_ text: String, where test: (Character) -> Bool) -> Int {
        var longest = 0
        var run = 0
        for ch in text {
            run = test(ch) ? run + 1 : 0
            longest = max(longest, run)
        }
        return longest
    }
}

private extension Character {
    var isASCIIDigit: Bool { ("0"..."9").contains(self) }
}

/// The scenarios of one course, the same for every keyboard so keyboards meet the same text.
enum GameCourse {
    static func numbers(in scenarios: [Scenario]) -> [Int] { Array(Set(scenarios.map(\.course))).sorted() }

    /// A course's scenarios in a fresh order, so the order of a round is not learned.
    static func round(_ course: Int, of scenarios: [Scenario], using generator: inout some RandomNumberGenerator) -> [Scenario] {
        scenarios.filter { $0.course == course }.shuffled(using: &generator)
    }
}

/// How the field compares with the target. A scenario is done once the field holds it, up to
/// letter width, case and spaces: keyboards differ in full-width digits, the English keyboard
/// capitalizes and adds a space after a word, and none of these is a mistake to the reader.
enum GameMatch {
    static func normalized(_ text: String) -> String {
        String(text.precomposedStringWithCompatibilityMapping.lowercased().filter { !$0.isWhitespace })
    }

    static func matches(_ text: String, _ target: String) -> Bool { normalized(text) == normalized(target) }

    enum State: Equatable {
        /// What is there leads to the target, or a composition is still open.
        case onTrack
        /// Text that is not a start of the target, with nothing composing.
        case off
        case done
    }

    struct Progress: Equatable {
        /// How many characters of the target, from the start, the field already holds.
        let matched: Int
        let state: State
    }

    static func progress(field: String, target: String, composing: Bool) -> Progress {
        let typed = Array(normalized(field))
        var matched = 0
        var at = 0
        for ch in target {
            let piece = Array(normalized(String(ch)))
            guard at + piece.count <= typed.count, Array(typed[at..<(at + piece.count)]) == piece else { break }
            at += piece.count
            matched += 1
        }
        let state: State = if !composing, at == typed.count, matched == target.count { .done }
            else if composing || at == typed.count { .onTrack }
            else { .off }
        return Progress(matched: matched, state: state)
    }
}

/// What a record of the game adds to a trial record.
struct GameInfo: Codable, Equatable {
    enum Outcome: String, Codable {
        /// The field came to hold the target.
        case matched
        /// Given up with the パス button.
        case passed
        /// The app left the front while the scenario was on screen. The round goes on with the
        /// next one, so leaving does not buy a second try.
        case interrupted
    }

    let round: String
    let course: Int
    let category: GameCategory
    /// 1 for the first scenario of the round.
    let position: Int
    let outcome: Outcome
    /// The field equals the target exactly, before the width, case and space folding.
    let exact: Bool
    /// From the scenario showing to the field's first change: reading time, not scored.
    let waitMs: Int?
    /// `GameInfo.measured` of the record as saved, written for other tools; readers here derive it
    /// again from the record. Absent in records before it.
    var measured: Bool? = nil
    /// True when Typo 日本語's log says another keyboard typed it than the one chosen. Absent in
    /// records before it.
    var mixed: Bool? = nil

    enum CodingKeys: String, CodingKey {
        case round, course, category, position, outcome, exact, measured, mixed
        case waitMs = "wait_ms"
    }
}

extension GameInfo {
    /// The one test of whether a game record is measured, that is, whether its time and characters
    /// enter a score, a best or a comparison: the time saved with it, in whole milliseconds, is
    /// above zero, one keyboard typed it, and the app stayed in front. The flag written to the
    /// record, every figure here and `typo-ime trials` (its `Record::left_out`) all follow it.
    static func measured(elapsedMs: Int?, outcome: Outcome, mixed: Bool?) -> Bool {
        (elapsedMs ?? 0) > 0 && mixed != true && outcome != .interrupted
    }

    /// Why a record is not measured. A pass with nothing typed has no time either, but it is
    /// counted as a pass.
    enum LeftOut: Equatable {
        case interrupted
        case mixed
        case noTime
    }
}

extension TrialRecord {
    var measured: Bool {
        guard let game else { return false }
        return GameInfo.measured(elapsedMs: elapsedMs, outcome: game.outcome, mixed: game.mixed)
    }

    var matched: Bool { game?.outcome == .matched }

    var leftOut: GameInfo.LeftOut? {
        guard let game, !measured else { return nil }
        if game.outcome == .interrupted { return .interrupted }
        if game.mixed == true { return .mixed }
        return game.outcome == .passed ? nil : .noTime
    }
}

/// One round's score: characters of target text that went in per minute of typing. Mistakes
/// are not scored down; a scenario is held until it matches, so a mistake costs the time it
/// takes to fix on whichever keyboard it happened, and rushing gains nothing. A pass adds its
/// time, up to the press, and none of its characters.
struct GameScore: Equatable {
    let characters: Int
    let milliseconds: Int
    let passes: Int
    let interrupted: Int
    let mixed: Int
    let noTime: Int

    init(_ records: [TrialRecord]) {
        let measured = records.filter(\.measured)
        characters = measured.filter(\.matched).map { Scenario.length(of: $0.prompt) }.reduce(0, +)
        milliseconds = measured.map { $0.elapsedMs ?? 0 }.reduce(0, +)
        passes = records.filter { $0.game?.outcome == .passed }.count
        interrupted = records.filter { $0.leftOut == .interrupted }.count
        mixed = records.filter { $0.leftOut == .mixed }.count
        noTime = records.filter { $0.leftOut == .noTime }.count
    }

    var perMinute: Int? {
        milliseconds > 0 && characters > 0 ? Int((Double(characters) * 60_000 / Double(milliseconds)).rounded()) : nil
    }

    /// What keeps the round from being a best, in the order the screen names them.
    var spoilers: [GameSpoiler] {
        let counts: [(Int, GameSpoiler)] = [(passes, .pass), (interrupted, .interrupted), (mixed, .mixed), (noTime, .noTime)]
        return counts.filter { $0.0 > 0 }.map(\.1)
    }

    /// A pass skips the time a hard scenario would take, leaving the app gives a scenario a
    /// second look, and a record left out drops its time, so a round with any is not a best.
    var countsForBest: Bool { spoilers.isEmpty && perMinute != nil }
}

enum GameSpoiler: CaseIterable {
    case pass
    case interrupted
    case mixed
    case noTime

    var label: String {
        switch self {
        case .pass: "パス"
        case .interrupted: "途中で離れた文"
        case .mixed: "キーボードが合わない文"
        case .noTime: "時間が 0 の文"
        }
    }
}

extension Scenario {
    static func length(of surface: String) -> Int { surface.filter { !$0.isWhitespace }.count }
}

/// The game's records, read back for the result screen and the Mac.
struct GameBook {
    let records: [TrialRecord]

    /// The same export read twice, or two exports that overlap, hold the same records, so each
    /// id counts once.
    init(_ records: [TrialRecord]) {
        var seen = Set<String>()
        self.records = records.filter { $0.game != nil && seen.insert($0.id).inserted }
    }

    /// Rounds that reached their last scenario, by round id, with their records in order.
    var finishedRounds: [(id: String, keyboard: TrialKeyboard, course: Int, records: [TrialRecord])] {
        var order: [String] = []
        var byRound: [String: [TrialRecord]] = [:]
        for record in records {
            guard let game = record.game else { continue }
            if byRound[game.round] == nil { order.append(game.round) }
            byRound[game.round, default: []].append(record)
        }
        return order.compactMap { id in
            guard let rows = byRound[id], let first = rows.first, let game = first.game,
                  Set(rows.compactMap(\.game?.position)) == Set(1...GameCategory.roundLength)
            else { return nil }
            return (id, first.keyboard, game.course, rows.sorted { ($0.game?.position ?? 0) < ($1.game?.position ?? 0) })
        }
    }

    func best(on keyboard: TrialKeyboard) -> Int? {
        finishedRounds.filter { $0.keyboard == keyboard }.map { GameScore($0.records) }
            .filter(\.countsForBest).compactMap(\.perMinute).max()
    }

    /// Why a keyboard that finished rounds has no best, in words.
    func noBest(on keyboard: TrialKeyboard) -> String {
        let scores = finishedRounds.filter { $0.keyboard == keyboard }.map { GameScore($0.records) }
        let found = Set(scores.flatMap(\.spoilers))
        let named = GameSpoiler.allCases.filter(found.contains).map(\.label)
        if named.isEmpty { return "最後まで終えて、文字が入った回がまだありません" }
        return "終えた回のどれにも、\(named.joined(separator: "、"))があります"
    }

    func finishedCourses(on keyboard: TrialKeyboard) -> Set<Int> {
        Set(finishedRounds.filter { $0.keyboard == keyboard }.map(\.course))
    }

    /// The first course this keyboard has not finished, so each keyboard walks the same courses.
    func nextCourse(on keyboard: TrialKeyboard, of courses: [Int]) -> Int? {
        let done = finishedCourses(on: keyboard)
        return courses.first { !done.contains($0) } ?? courses.first
    }

    /// Every record of this keyboard, of finished rounds or not.
    func records(on keyboard: TrialKeyboard) -> [TrialRecord] { records.filter { $0.keyboard == keyboard } }
}

/// Two keyboards on the sentences both got in, each sentence once on each side: its latest
/// measured match on that keyboard, since the keyboard changes from build to build. Replaying a
/// course then moves a ratio only as far as the new times differ, and a sentence that one keyboard
/// never got in stays out of the speeds and shows in the counts instead.
struct GameComparison {
    /// A sentence is its scenario id and the text shown under it, since a scenario's text has been
    /// replaced under the same id (g079 in ec481b1).
    struct Sentence: Hashable {
        let id: String
        let text: String

        init(_ record: TrialRecord) {
            id = record.promptID
            text = record.prompt
        }
    }

    struct Side: Equatable {
        /// Sentences shown to the keyboard, those it got in with a measured match, and those it
        /// passed without getting them in.
        let offered: Int
        let typed: Int
        let passed: Int
        /// Over the sentences both keyboards got in.
        let characters: Int
        let milliseconds: Int

        var speed: Double? { milliseconds > 0 ? Double(characters) * 60_000 / Double(milliseconds) : nil }

        /// Every sentence it was shown, it passed.
        var passedAll: Bool { offered > 0 && passed == offered }
    }

    struct Cell: Equatable {
        let a: Side
        let b: Side
        /// The sentences both got in, which the speeds rest on.
        let common: Int

        /// a's speed with b's as 1; nil with no sentence in common.
        var ratio: Double? {
            guard common > 0, let x = a.speed, let y = b.speed, y > 0 else { return nil }
            return x / y
        }

        /// Where a, which is Typo 日本語 when it is in the pair, is behind: more than a tenth
        /// slower, or nothing got in where b got some in. A tenth, since one sentence more or less
        /// in a category of one or two moves its speed by about that much.
        var aBehind: Bool { ratio.map { $0 < 0.9 } ?? (a.offered > 0 && a.typed == 0 && b.typed > 0) }
    }

    private struct About {
        let category: GameCategory
        let course: Int
        let characters: Int
    }

    let a: TrialKeyboard
    let b: TrialKeyboard
    private var sentences: [Sentence: About] = [:]
    private var offered: [TrialKeyboard: Set<Sentence>] = [:]
    private var passed: [TrialKeyboard: Set<Sentence>] = [:]
    private var latest: [TrialKeyboard: [Sentence: Int]] = [:]

    init(_ book: GameBook, _ a: TrialKeyboard, _ b: TrialKeyboard) {
        self.a = a
        self.b = b
        for keyboard in [a, b] {
            var shown = Set<Sentence>()
            var gaveUp = Set<Sentence>()
            var times: [Sentence: (at: Date, index: Int, ms: Int)] = [:]
            for (index, record) in book.records(on: keyboard).enumerated() {
                guard let game = record.game else { continue }
                let sentence = Sentence(record)
                sentences[sentence] = About(category: game.category, course: game.course, characters: Scenario.length(of: record.prompt))
                shown.insert(sentence)
                guard record.leftOut != .mixed else { continue }
                if game.outcome == .passed { gaveUp.insert(sentence) }
                guard record.measured, record.matched, let ms = record.elapsedMs else { continue }
                let at = Self.date(record.receivedAt) ?? .distantPast
                if let kept = times[sentence], (kept.at, kept.index) > (at, index) { continue }
                times[sentence] = (at, index, ms)
            }
            offered[keyboard] = shown
            passed[keyboard] = gaveUp
            latest[keyboard] = times.mapValues(\.ms)
        }
    }

    /// The sentences of a category, or of a course, or all of them.
    func cell(category: GameCategory? = nil, course: Int? = nil) -> Cell {
        let chosen = sentences.filter { (category == nil || $0.value.category == category) && (course == nil || $0.value.course == course) }
        let common = chosen.keys.filter { latest[a]?[$0] != nil && latest[b]?[$0] != nil }
        let characters = common.map { chosen[$0]?.characters ?? 0 }.reduce(0, +)
        func side(_ keyboard: TrialKeyboard) -> Side {
            let shown = chosen.keys.filter { offered[keyboard]?.contains($0) == true }
            let typed = shown.filter { latest[keyboard]?[$0] != nil }
            return Side(
                offered: shown.count, typed: typed.count,
                passed: shown.filter { latest[keyboard]?[$0] == nil && passed[keyboard]?.contains($0) == true }.count,
                characters: characters, milliseconds: common.map { latest[keyboard]?[$0] ?? 0 }.reduce(0, +)
            )
        }
        return Cell(a: side(a), b: side(b), common: common.count)
    }

    /// Whether both keyboards have been shown a sentence, which is when the counts are shown even
    /// with no sentence in common.
    var bothPlayed: Bool { offered[a]?.isEmpty == false && offered[b]?.isEmpty == false }

    /// The courses with a sentence both keyboards got in.
    var commonCourses: [Int] {
        Set(sentences.filter { latest[a]?[$0.key] != nil && latest[b]?[$0.key] != nil }.map(\.value.course)).sorted()
    }

    /// The courses either keyboard was shown a sentence of.
    var courses: [Int] { Set(sentences.values.map(\.course)).sorted() }

    /// Typo 日本語 first whenever it is in the pair, so its side is `a`.
    static func pairs(in book: GameBook) -> [GameComparison] {
        let keyboards = TrialKeyboard.allCases.filter { !book.records(on: $0).isEmpty }
        return keyboards.enumerated().flatMap { i, x in keyboards.dropFirst(i + 1).map { GameComparison(book, x, $0) } }
    }

    /// What the result screen sets beside a round on `keyboard`: the keyboard it has the most
    /// sentences in common with, Typo 日本語 first whenever it is one of the two, and shown as
    /// soon as both have played, common sentences or not.
    static func pair(for keyboard: TrialKeyboard, in book: GameBook) -> GameComparison? {
        pairs(in: book)
            .filter { ($0.a == keyboard || $0.b == keyboard) && $0.bothPlayed }
            .max { ($0.a == .typo ? 1 : 0, $0.cell().common) < ($1.a == .typo ? 1 : 0, $1.cell().common) }
    }

    /// What the start screen shows: Typo 日本語 against each keyboard both have played.
    static func typoPairs(in book: GameBook) -> [GameComparison] {
        pairs(in: book).filter { $0.a == .typo && $0.bothPlayed }
    }

    private static func date(_ text: String) -> Date? {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter.date(from: text)
    }
}

/// The measures of a set of records, as the result screen and the Mac report show them.
struct GameMeasures: Equatable {
    let scenarios: Int
    /// Measured records, matches and passes; every per-sentence average divides by this.
    let measured: Int
    /// Measured matches; the counts below are of measured records too.
    let matched: Int
    let exact: Int
    /// Records that are not measured. They count in the total and in no speed.
    let leftOut: Int
    /// Those of them with a `GameInfo.LeftOut` reason. A pass with nothing typed has none.
    let setAside: Int
    let characters: Int
    let milliseconds: Int
    let deletions: Int
    /// The rest exist only with Typo 日本語's log; nil when no record has one.
    let typo: TypoMeasures?

    struct TypoMeasures: Equatable {
        let records: Int
        /// Of the matches only, so that actions per character sums both over the same sentences.
        let characters: Int
        /// Keys of compositions (those in no composition included), backspace presses, Space
        /// presses while converting (one that came while the candidates were still being decoded
        /// included), candidate taps and Enter presses that committed, in the matches. Digit and
        /// symbol keys count only in records written since they joined the composition; layer,
        /// globe and shift keys are not logged.
        let actions: Int
        let backspaces: Int
        let compositions: Int
        let enterFirst: Int
        let spaceChosen: Int
        let tapped: Int
        let fronts: Int
        let completions: Int
        let more: Int
        /// Compositions during which the list was open, or during whose first part it was when a
        /// front part was committed from it: not the number of times it was opened.
        let openedList: Int
        /// Candidates that went in at a position other than the first, by position.
        let positions: [Int: Int]

        var actionsPerCharacter: Double? { characters > 0 ? Double(actions) / Double(characters) : nil }
    }

    /// What stands for a speed where nothing got in: a pass, unless every record was set aside.
    var withoutSpeed: String { setAside == scenarios ? "対象外" : "パス" }

    init(_ records: [TrialRecord]) {
        scenarios = records.count
        let kept = records.filter(\.measured)
        measured = kept.count
        let matchedRecords = kept.filter(\.matched)
        matched = matchedRecords.count
        exact = matchedRecords.filter { $0.game?.exact == true }.count
        leftOut = records.count - kept.count
        setAside = records.filter { $0.leftOut != nil }.count
        characters = matchedRecords.map { Scenario.length(of: $0.prompt) }.reduce(0, +)
        milliseconds = kept.map { $0.elapsedMs ?? 0 }.reduce(0, +)
        deletions = kept.map(\.deletions).reduce(0, +)
        let logged = kept.filter { $0.compositions != nil && $0.keyboard == .typo }
        guard !logged.isEmpty else {
            typo = nil
            return
        }
        let compositions = logged.flatMap { $0.compositions ?? [] }
        var positions: [Int: Int] = [:]
        for c in compositions { if let index = c.candidate, index > 0 { positions[index, default: 0] += 1 } }
        let backspaces = logged.compactMap(\.backspaces).reduce(0, +)
        let tapped = compositions.filter { $0.end == .candidate }.count
        let loggedMatches = logged.filter(\.matched)
        let matchCompositions = loggedMatches.flatMap { $0.compositions ?? [] }
        typo = TypoMeasures(
            records: logged.count,
            characters: loggedMatches.map { Scenario.length(of: $0.prompt) }.reduce(0, +),
            actions: matchCompositions.map(\.typed).reduce(0, +) + loggedMatches.compactMap(\.uncommitted).reduce(0, +)
                + loggedMatches.compactMap(\.backspaces).reduce(0, +)
                + matchCompositions.compactMap(\.spaces).reduce(0, +) + matchCompositions.filter { $0.end == .candidate }.count
                + matchCompositions.filter { $0.end == .enter }.count,
            backspaces: backspaces,
            compositions: compositions.count,
            enterFirst: compositions.filter { $0.end == .enter && $0.candidate == nil }.count,
            spaceChosen: compositions.filter { $0.end != .candidate && $0.candidate != nil }.count,
            tapped: tapped,
            fronts: compositions.filter { $0.choice == .front }.count,
            completions: compositions.filter { $0.choice == .completion }.count,
            more: compositions.filter { $0.choice == .more }.count,
            openedList: compositions.filter { $0.openedList == true }.count,
            positions: positions
        )
    }

    /// Characters per minute, or nil when nothing got in and there is no speed to show.
    var speed: Double? { matched > 0 && milliseconds > 0 ? Double(characters) * 60_000 / Double(milliseconds) : nil }

    static func byCategory(_ records: [TrialRecord]) -> [GameCategory: GameMeasures] {
        Dictionary(grouping: records) { $0.game?.category ?? .chat }.mapValues(GameMeasures.init)
    }
}

/// The plain-text report the Mac prints for an exported game.jsonl.
public enum GameReport {
    /// The only public entry, for the `game-report` command.
    public static func text(files: [String]) -> String {
        text(files.flatMap { TrialStore(url: URL(fileURLWithPath: $0)).records() })
    }

    static func text(_ records: [TrialRecord]) -> String {
        let book = GameBook(records)
        var lines: [String] = []
        for keyboard in TrialKeyboard.allCases where !book.records(on: keyboard).isEmpty {
            let courses = book.finishedCourses(on: keyboard).sorted().map(String.init).joined(separator: " ")
            lines.append("\(keyboard.label): finished courses \(courses.isEmpty ? "-" : courses), best \(book.best(on: keyboard).map(String.init) ?? "-") chars/min")
            lines.append(table(book.records(on: keyboard)))
        }
        for pair in GameComparison.pairs(in: book) where pair.bothPlayed {
            let all = pair.cell()
            lines.append("\(pair.a.label) vs \(pair.b.label): \(all.common) sentences both got in, the latest measured match of each; chars/min over those")
            lines.append("group\tsentences\t\(pair.a.rawValue)\t\(pair.b.rawValue)\tratio\t\(pair.a.rawValue) got in\t\(pair.b.rawValue) got in")
            let groups = GameCategory.allCases.map { ($0.rawValue, pair.cell(category: $0)) }
                + pair.courses.map { ("course \($0)", pair.cell(course: $0)) } + [("all", all)]
            for (name, cell) in groups where cell.a.offered + cell.b.offered > 0 {
                let speed = { (side: GameComparison.Side) in cell.common > 0 ? side.speed.map { String(Int($0.rounded())) } ?? "-" : "-" }
                lines.append([
                    name, "\(cell.common)", speed(cell.a), speed(cell.b), cell.ratio.map { String(format: "%.2f", $0) } ?? "-",
                    "\(cell.a.typed)/\(cell.a.offered)", "\(cell.b.typed)/\(cell.b.offered)",
                ].joined(separator: "\t"))
            }
        }
        return lines.joined(separator: "\n") + "\n"
    }

    private static func table(_ records: [TrialRecord]) -> String {
        var lines = ["category\tn\tmatched\texact\tleft out\tchars/min\tdeletions/scenario\tactions/char\tbackspaces/scenario\tenter-first\tspace\ttapped\tfront\tcompletion\tmore\tlist-open"]
        let measures = GameMeasures.byCategory(records)
        for category in GameCategory.allCases {
            guard let m = measures[category] else { continue }
            lines.append(row(category.rawValue, m))
        }
        lines.append(row("all", GameMeasures(records)))
        return lines.joined(separator: "\n")
    }

    private static func row(_ name: String, _ m: GameMeasures) -> String {
        var cells = [
            name, "\(m.scenarios)", "\(m.matched)", "\(m.exact)", "\(m.leftOut)",
            m.speed.map { String(Int($0.rounded())) } ?? "-",
            m.measured > 0 ? String(format: "%.2f", Double(m.deletions) / Double(m.measured)) : "-",
        ]
        if let t = m.typo {
            cells += [
                t.actionsPerCharacter.map { String(format: "%.2f", $0) } ?? "-",
                String(format: "%.2f", Double(t.backspaces) / Double(t.records)),
                "\(t.enterFirst)", "\(t.spaceChosen)", "\(t.tapped)", "\(t.fronts)", "\(t.completions)", "\(t.more)", "\(t.openedList)",
            ]
        } else {
            cells += Array(repeating: "-", count: 9)
        }
        return cells.joined(separator: "\t")
    }
}

/// The coverage of a scenario set, as docs/experiments.md shows it.
enum GameCoverage {
    static func markdown(_ scenarios: [Scenario]) -> String {
        let categories = GameCategory.allCases
        let courses = GameCourse.numbers(in: scenarios)
        var out: [String] = []
        out.append("| What | " + categories.map(\.label).joined(separator: " | ") + " | All |")
        out.append("|---|" + String(repeating: "---|", count: categories.count + 1))
        func row(_ name: String, _ test: (Scenario) -> Bool) {
            let counts = categories.map { c in scenarios.filter { $0.category == c && test($0) }.count }
            out.append("| \(name) | " + counts.map(String.init).joined(separator: " | ") + " | \(counts.reduce(0, +)) |")
        }
        row("Scenarios") { _ in true }
        out.append("| Per round | " + categories.map { "\($0.perRound)" }.joined(separator: " | ") + " | \(GameCategory.roundLength) |")
        for skill in GameSkill.allCases { row(skill.label) { $0.skills.contains(skill) } }
        out.append("")
        out.append("| Course | " + GameSkill.allCases.map(\.label).joined(separator: " | ") + " | Characters |")
        out.append("|---|" + String(repeating: "---|", count: GameSkill.allCases.count + 1))
        for course in courses {
            let set = scenarios.filter { $0.course == course }
            let counts = GameSkill.allCases.map { skill in set.filter { $0.skills.contains(skill) }.count }
            out.append("| \(course) | " + counts.map(String.init).joined(separator: " | ") + " | \(set.map(\.length).reduce(0, +)) |")
        }
        out.append("")
        var letters: [Character: Int] = [:]
        for s in scenarios { for l in s.letters { letters[l, default: 0] += 1 } }
        let alphabet = "abcdefghijklmnopqrstuvwxyz"
        out.append("| Key | " + alphabet.map(String.init).joined(separator: " | ") + " |")
        out.append("|---|" + String(repeating: "---|", count: alphabet.count))
        out.append("| Presses | " + alphabet.map { "\(letters[$0, default: 0])" }.joined(separator: " | ") + " |")
        out.append("| Scenarios | " + alphabet.map { l in "\(scenarios.filter { $0.letters.contains(l) }.count)" }.joined(separator: " | ") + " |")
        out.append("")
        out.append("| Kana row | Kana in the readings | Scenarios |")
        out.append("|---|---|---|")
        for (name, kana) in kanaRows {
            let count = scenarios.map { $0.reading.filter { kana.contains($0) }.count }.reduce(0, +)
            let holding = scenarios.filter { $0.reading.contains(where: { kana.contains($0) }) }.count
            out.append("| \(name) | \(count) | \(holding) |")
        }
        return out.joined(separator: "\n") + "\n"
    }

    static let kanaRows: [(String, String)] = [
        ("あ", "あいうえお"), ("か", "かきくけこ"), ("さ", "さしすせそ"), ("た", "たちつてと"), ("な", "なにぬねの"),
        ("は", "はひふへほ"), ("ま", "まみむめも"), ("や", "やゆよ"), ("ら", "らりるれろ"), ("わ を", "わを"),
        ("が", "がぎぐげご"), ("ざ", "ざじずぜぞ"), ("だ ぢ づ", "だぢづでど"), ("ば", "ばびぶべぼ"), ("ぱ", "ぱぴぷぺぽ"),
        ("ゃ ゅ ょ", "ゃゅょ"), ("ぁ ぃ ぅ ぇ ぉ", "ぁぃぅぇぉ"), ("っ", "っ"), ("ん", "ん"), ("ー", "ー"), ("ゔ", "ゔ"),
    ]
}
