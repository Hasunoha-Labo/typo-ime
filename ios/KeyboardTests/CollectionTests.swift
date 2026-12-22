import Foundation
import Testing
@testable import KeyboardCore
@testable import Trials

private let layout = KeyboardLog.Layout(name: "iphone-390-ios27", version: 3)

/// A clock the test moves by hand.
private final class Clock {
    var now = Date(timeIntervalSince1970: 1_800_000_000)
    func advance(_ seconds: TimeInterval) { now += seconds }
}

private func scratch() throws -> CollectionFiles {
    let root = FileManager.default.temporaryDirectory.appending(path: "collection-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    return CollectionFiles(root: root)
}

private func session(_ id: String, until expires: Date, blocksBackspace: Bool = false) -> CollectionSession {
    CollectionSession(id: id, promptID: "p001", expires: expires, blocksBackspace: blocksBackspace)
}

private func tap(_ key: Character, _ x: Double) -> TrialTap {
    TrialTap(key: String(key), x: x, y: 2)
}

private func type(_ keys: String, into recorder: CollectionRecorder, clock: Clock) -> [TrialTap] {
    keys.enumerated().map { i, key in
        let tap = tap(key, Double(i))
        recorder.typed(tap)
        clock.advance(0.1)
        return tap
    }
}

@Test func derivesTheGroupFromTheAppsBundle() {
    #expect(AppGroup.appBundleID(ofExtension: "local.ime-poc.typoime.ja") == "local.ime-poc.typoime")
    #expect(AppGroup.identifier(appBundleID: "local.ime-poc.typoime") == "group.local.ime-poc.typoime")
}

@Test func writesNothingWithoutALiveSession() throws {
    let files = try scratch()
    let clock = Clock()
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    var keys = type("ka", into: recorder, clock: clock)
    recorder.committed("か", keys: keys, whole: true, end: .enter, candidate: nil)

    try files.write(session("s1", until: clock.now - 1))
    keys = type("ka", into: recorder, clock: clock)
    recorder.backspace(composing: true)
    recorder.committed("か", keys: keys, whole: true, end: .enter, candidate: nil)

    let written = try FileManager.default.contentsOfDirectory(atPath: files.root.path)
    #expect(written == ["session.json"])
}

@Test func logsACompositionWithTheTimesOfItsKeys() throws {
    let files = try scratch()
    let clock = Clock()
    let start = clock.now
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let typed = type("kax", into: recorder, clock: clock)
    recorder.backspace(composing: true)
    let more = type("i", into: recorder, clock: clock)
    recorder.committed("かい", keys: Array(typed.prefix(2)) + more, whole: true, end: .enter, candidate: nil)
    recorder.backspace(composing: false)

    let log = try #require(files.readLog("s1"))
    #expect(log.layout == layout)
    #expect(log.backspaces == 2)
    let composition = try #require(log.compositions.first)
    #expect(composition.taps.map(\.tap.key) == ["k", "a", "i"])
    #expect(composition.taps.map { ($0.time.timeIntervalSince(start) * 1000).rounded() } == [0, 100, 300])
    #expect(composition.typed == 4)
    #expect(composition.backspaces == 1)
    #expect(composition.text == "かい")
    #expect(composition.whole)
}

@Test func aFrontPartLogsItsKeysAndTheRestGoOnAsTheNextComposition() throws {
    let files = try scratch()
    let clock = Clock()
    let start = clock.now
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let typed = type("kyouha", into: recorder, clock: clock)
    recorder.committed(
        "今日", keys: Array(typed.prefix(4)), whole: true, end: .candidate, candidate: 1,
        keeping: Array(typed.dropFirst(4))
    )
    let more = type("a", into: recorder, clock: clock)
    recorder.committed("は亜", keys: Array(typed.dropFirst(4)) + more, whole: true, end: .enter, candidate: nil)

    let log = try #require(files.readLog("s1"))
    #expect(log.compositions.map(\.text) == ["今日", "は亜"])
    #expect(log.compositions.map { $0.taps.map(\.tap.key).joined() } == ["kyou", "haa"])
    #expect(log.compositions.map(\.typed) == [4, 3])
    #expect(log.compositions.map(\.end) == [.candidate, .enter])
    let rest = try #require(log.compositions.last)
    #expect(rest.taps.map { ($0.time.timeIntervalSince(start) * 1000).rounded() } == [400, 500, 600])
}

/// A front part chosen after the session changed: the keys typed under the session before have
/// no taps here, so no count goes below zero or takes them in, and both parts say their taps do
/// not spell them.
@Test func aFrontPartChosenAfterTheSessionChangedCountsOnlyTheKeysTypedUnderIt() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let before = type("kyouhaamegafurun", into: recorder, clock: clock)
    try files.write(session("s2", until: clock.now + 60))
    let after = type("o", into: recorder, clock: clock)
    let all = before + after
    recorder.committed(
        "今日", keys: Array(all.prefix(4)), whole: true, end: .candidate, candidate: 1, choice: .front,
        keeping: Array(all.dropFirst(4))
    )
    var log = try #require(files.readLog("s2"))
    #expect(log.compositions.map(\.typed) == [0])
    #expect(log.compositions.first?.taps.isEmpty == true && log.compositions.first?.whole == false)
    #expect(log.uncommitted == 1)

    recorder.committed("は雨が降るの", keys: Array(all.dropFirst(4)), whole: true, end: .enter, candidate: nil)
    log = try #require(files.readLog("s2"))
    #expect(log.compositions.map(\.typed) == [0, 1])
    #expect(log.compositions.last?.taps.map(\.tap) == after && log.compositions.last?.whole == false)
    #expect(log.uncommitted == 0)
    #expect(files.readLog("s1") == nil)
}

@Test func logsTheSpacesTheListAndTheKindOfChoiceWithEachComposition() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    recorder.spaced()
    recorder.openedList()
    var typed = type("kikan", into: recorder, clock: clock)
    recorder.spaced()
    recorder.spaced()
    recorder.openedList()
    recorder.committed("期間", keys: typed, whole: true, end: .enter, candidate: 2, choice: .candidate)
    typed = type("kyouha", into: recorder, clock: clock)
    recorder.openedList()
    recorder.committed(
        "今日", keys: Array(typed.prefix(4)), whole: true, end: .candidate, candidate: 1, choice: .front,
        keeping: Array(typed.dropFirst(4))
    )
    recorder.committed("は", keys: Array(typed.dropFirst(4)), whole: true, end: .enter, candidate: nil, choice: .candidate)

    let log = try #require(files.readLog("s1"))
    #expect(log.compositions.map(\.spaces) == [2, 0, 0])
    #expect(log.compositions.map(\.openedList) == [true, true, true])
    #expect(log.compositions.map(\.choice) == [.candidate, .front, nil])
}

@Test func decodesLogsAndRecordsWrittenBeforeTheNewFields() throws {
    let old = #"{"taps":[],"typed":2,"backspaces":0,"text":"か","end":"enter","whole":true}"#
    let composition = try CollectionJSON.decoder().decode(CompositionLog.self, from: Data(old.utf8))
    #expect(composition.choice == nil && composition.spaces == nil && composition.openedList == nil)

    // The sample line of docs/api.md, Trial records.
    let line = #"{"id":"4f1c","received_at":"2026-10-19T21:04:11.532+09:00","prompt_id":"p012","prompt":"体調はもう大丈夫ですか","reading":"たいちょうはもうだいじょうぶですか","grip":"two-thumbs","keyboard":"typo","mode":"fix","rerank":false,"text":"体調はもう大丈夫ですか","elapsed_ms":4113,"deletions":1,"backspace_enabled":true,"backspaces":1,"taps":[{"key":"t","x":4.6,"y":1.8,"t":0,"down_t":null,"up_t":0}],"layout":{"name":"iphone-390-ios27","version":3},"compositions":[{"text":"体調はもう大丈夫ですか","end":"enter","candidate":null,"keys":26,"typed":27,"backspaces":1,"whole":true}],"client":{"model":"iPhone17,5","system":"27.0.1","build":"202610191914"}}"#
    let record = try JSONDecoder().decode(TrialRecord.self, from: Data(line.utf8))
    let first = try #require(record.compositions?.first)
    #expect(first.keys == 26 && first.spaces == nil && first.openedList == nil && first.choice == nil)
    #expect(record.game == nil && record.uncommitted == nil)
}

@Test func writesTheNewCompositionFieldsUnderTheirNames() throws {
    var log = KeyboardLog(session: "s1", layout: layout)
    log.compositions = [CompositionLog(
        taps: [], typed: 5, backspaces: 0, text: "期間", end: .enter, candidate: 2, whole: true,
        choice: .more, spaces: 3, openedList: true
    )]
    let record = TrialRecord(
        id: "t1", at: Date(), prompt: Prompt(id: "g001", surface: "期間", reading: "きかん"),
        grip: .twoThumbs, keyboard: .typo, mode: .fix, field: FieldLog(), log: log,
        client: .init(model: "m", system: "s", build: "b")
    )
    let json = try #require(try JSONSerialization.jsonObject(with: JSONEncoder().encode(record)) as? [String: Any])
    let composition = try #require((json["compositions"] as? [[String: Any]])?.first)
    #expect(composition["choice"] as? String == "more")
    #expect(composition["spaces"] as? Int == 3)
    #expect(composition["opened_list"] as? Bool == true)
}

@Test func dropsACompositionWhoseSessionEndedBeforeTheCommit() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let keys = type("ka", into: recorder, clock: clock)
    try files.write(session("s2", until: clock.now + 60))
    recorder.committed("か", keys: keys, whole: true, end: .enter, candidate: nil)

    #expect(files.readLog("s1") == nil)
    #expect(files.readLog("s2") == nil)
}

/// The owner's first round on a phone lost 冷蔵庫の this way: a key erased to nothing under one
/// prompt left its composition open, and the next prompt's first composition went into it.
@Test func keysErasedUnderOneSessionDoNotTakeTheNextSessionsComposition() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    _ = type("r", into: recorder, clock: clock)
    recorder.backspace(composing: true)
    files.removeSession()
    try files.write(session("s2", until: clock.now + 60))
    let keys = type("ka", into: recorder, clock: clock)
    recorder.committed("か", keys: keys, whole: true, end: .enter, candidate: nil)

    let log = try #require(files.readLog("s2"))
    #expect(log.compositions.map(\.text) == ["か"])
    #expect(log.compositions.first?.taps.map(\.tap) == keys)
    #expect(log.compositions.first?.typed == 2 && log.compositions.first?.backspaces == 0)
    #expect(log.uncommitted == 0)
}

/// Keys from before the session changed are not written under the new one; the composition says
/// its taps do not spell all of it.
@Test func aCompositionCarriedIntoTheNextSessionKeepsOnlyItsKeysTypedThere() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let before = type("k", into: recorder, clock: clock)
    try files.write(session("s2", until: clock.now + 60))
    let after = type("a", into: recorder, clock: clock)
    recorder.committed("か", keys: before + after, whole: true, end: .enter, candidate: nil)

    let composition = try #require(files.readLog("s2")?.compositions.first)
    #expect(composition.taps.map(\.tap) == after)
    #expect(composition.typed == 1)
    #expect(!composition.whole)
}

/// Within one session an attempt erased to nothing and typed again is one composition, whose
/// counts hold the erased keys and the backspaces.
@Test func anAttemptErasedAndRetypedInOneSessionCountsInTheComposition() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    _ = type("ka", into: recorder, clock: clock)
    recorder.backspace(composing: true)
    recorder.backspace(composing: true)
    let keys = type("ka", into: recorder, clock: clock)
    recorder.committed("か", keys: keys, whole: true, end: .enter, candidate: nil)

    let log = try #require(files.readLog("s1"))
    #expect(log.compositions.count == 1)
    #expect(log.compositions.first?.typed == 4 && log.compositions.first?.backspaces == 2)
    #expect(log.backspaces == 2)
    #expect(log.uncommitted == 0)
}

/// Keys erased to nothing with no composition after them are in the log as uncommitted, so a
/// record can tell its compositions do not hold every letter key.
@Test func keysErasedToNothingAreCountedAsUncommitted() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let keys = type("ka", into: recorder, clock: clock)
    recorder.committed("か", keys: keys, whole: true, end: .enter, candidate: nil)
    #expect(files.readLog("s1")?.uncommitted == 0)
    _ = type("ki", into: recorder, clock: clock)
    recorder.backspace(composing: true)
    recorder.backspace(composing: true)
    recorder.backspace(composing: false)

    let log = try #require(files.readLog("s1"))
    #expect(log.compositions.count == 1)
    #expect(log.uncommitted == 2 && log.backspaces == 3)
}

@Test func blocksBackspaceOnlyInsideALoggedComposition() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60, blocksBackspace: true))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    #expect(!recorder.blocksBackspace)
    _ = type("k", into: recorder, clock: clock)
    #expect(recorder.blocksBackspace)
    clock.advance(120)
    #expect(!recorder.blocksBackspace)
}

@MainActor
@Test func matchesTheComposersKeysAfterBackspace() {
    let composer = Composer(client: nil, table: bundledTable)
    var typed: [TimedTap] = []
    // Taps that land on the same spot, so only their order tells an erased one from a key.
    for (i, key) in "kikki".enumerated() {
        let tap = Tap(key: String(key), x: 0, y: 0)
        composer.type(tap) { _ in }
        typed.append(TimedTap(tap: TrialTap(key: tap.key, x: tap.x, y: tap.y), time: Date(timeIntervalSince1970: Double(i))))
        if i == 1 { composer.backspace() }
    }
    let keys = composer.keys.map { TrialTap(key: $0.key, x: $0.x, y: $0.y) }
    let matched = CollectionRecorder.timed(keys, from: typed)
    #expect(matched.map(\.time.timeIntervalSince1970) == [2, 3, 4])
    #expect(composer.keysCoverComposition)
}

@MainActor
@Test func composerSaysWhenHeldKanaStandBeforeTheKeys() {
    let composer = Composer(client: nil, table: bundledTable)
    for key in "kitte" { composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in } }
    composer.backspace()
    #expect(!composer.keysCoverComposition)
    composer.type(Tap(key: "a", x: 0, y: 0)) { _ in }
    #expect(!composer.keysCoverComposition)
}

@Test func countsDeletionsTheFieldShows() {
    var field = FieldLog()
    let start = Date(timeIntervalSince1970: 0)
    for (i, text) in ["k", "か", "かk", "か", "かn", "かん", "かんj", "かんじ", "漢字", "漢", "漢字"].enumerated() {
        field.change(to: text, at: start + Double(i))
    }
    #expect(field.deletions == 2)
    #expect(field.text == "漢字")
    #expect(field.elapsed == 10)
}

@Test func writesTrialsInTheOldRecordsFormat() throws {
    let start = Date(timeIntervalSince1970: 1_800_000_000)
    var log = KeyboardLog(session: "s1", layout: layout)
    log.backspaces = 3
    log.compositions = [CompositionLog(
        taps: [
            TimedTap(tap: TrialTap(key: "k", x: 7.9, y: 3.2), time: start),
            TimedTap(tap: TrialTap(key: "a", x: 0.4, y: 3.3), time: start + 0.1234),
        ],
        typed: 4, backspaces: 2, text: "か", end: .enter, candidate: nil, whole: true
    )]
    var field = FieldLog()
    field.change(to: "k", at: start)
    field.change(to: "か", at: start + 1.5)
    let record = TrialRecord(
        id: "t1", at: start + 2, prompt: Prompt(id: "p001", surface: "蚊", reading: "か"),
        grip: .twoThumbs, keyboard: .typo, mode: .fix, rerank: true, field: field, log: log,
        client: .init(model: "iPhone17,5", system: "27.0.1", build: "1")
    )
    let json = try #require(try JSONSerialization.jsonObject(with: JSONEncoder().encode(record)) as? [String: Any])
    for field in ["id", "received_at", "prompt_id", "prompt", "reading", "grip", "taps", "layout", "backspace_enabled", "backspaces", "client"] {
        #expect(json[field] != nil, "\(field)")
    }
    #expect(json["rerank"] as? Bool == true)
    #expect(json["grip"] as? String == "two-thumbs")
    #expect(json["elapsed_ms"] as? Int == 1500)
    #expect(json["backspaces"] as? Int == 3)
    let taps = try #require(json["taps"] as? [[String: Any]])
    #expect(taps.map { $0["t"] as? Int } == [0, 123])
    #expect(taps.map { $0["up_t"] as? Int } == [0, 123])
    #expect(taps.allSatisfy { $0["down_t"] is NSNull })
    #expect(taps.first?["key"] as? String == "k")
    #expect(taps.first?["x"] as? Double == 7.9)
}

@Test func aRecordLineWithoutARerankKeyDecodesAsOff() throws {
    let record = TrialRecord(
        id: "t1", at: Date(), prompt: Prompt(id: "p002", surface: "駅", reading: "えき"),
        grip: .rightThumb, keyboard: .apple, mode: .fix, rerank: true, field: FieldLog(), log: nil,
        client: .init(model: "m", system: "s", build: "b")
    )
    var json = try #require(try JSONSerialization.jsonObject(with: JSONEncoder().encode(record)) as? [String: Any])
    json.removeValue(forKey: "rerank")
    let line = try JSONSerialization.data(withJSONObject: json)
    let decoded = try JSONDecoder().decode(TrialRecord.self, from: line)
    #expect(decoded.rerank == false)
}

@Test func readsBackWhatItAppendsAndSkipsBadLines() throws {
    let files = try scratch()
    let store = TrialStore(url: files.root.appending(path: "trials.jsonl"))
    let record = TrialRecord(
        id: "t1", at: Date(), prompt: Prompt(id: "p002", surface: "駅", reading: "えき"),
        grip: .rightThumb, keyboard: .apple, mode: .fix, field: FieldLog(), log: nil,
        client: .init(model: "m", system: "s", build: "b")
    )
    try store.append(record)
    try Data("not json\n".utf8).append(to: store.url)
    try store.append(record)
    #expect(store.records() == [record, record])
    try store.removeAll()
    #expect(store.records().isEmpty)
}

/// `uncommitted` is written with the record and read back from the store.
@Test func theStoreKeepsTheUncommittedKeys() throws {
    let files = try scratch()
    let store = TrialStore(url: files.root.appending(path: "trials.jsonl"))
    var log = KeyboardLog(session: "s1", layout: layout)
    log.uncommitted = 3
    let record = TrialRecord(
        id: "t1", at: Date(), prompt: Prompt(id: "p002", surface: "駅", reading: "えき"),
        grip: .rightThumb, keyboard: .typo, mode: .fix, field: FieldLog(), log: log,
        client: .init(model: "m", system: "s", build: "b")
    )
    try store.append(record)
    #expect(try String(contentsOf: store.url, encoding: .utf8).contains(#""uncommitted":3"#))
    #expect(store.records().map(\.uncommitted) == [3])
}

@Test func parsesTheBundledPrompts() throws {
    let url = testsDir.deletingLastPathComponent().appending(path: "App/prompts.tsv")
    let prompts = Prompt.parse(tsv: try String(contentsOf: url, encoding: .utf8))
    #expect(prompts.count == 45)
    #expect(prompts.first == Prompt(id: "p001", surface: "今日の夜は空いてますか", reading: "きょうのよるはあいてますか"))
    #expect(prompts.last == Prompt(id: "p045", surface: "デパートでセーターとスカートを見ました", reading: "でぱーとでせーたーとすかーとをみました"))

    var generator = SystemRandomNumberGenerator()
    let saved = Set(prompts.dropLast().map(\.id))
    #expect(Prompt.next(in: prompts, saved: saved, using: &generator) == prompts.last)
    #expect(Prompt.next(in: prompts, saved: Set(prompts.map(\.id)), using: &generator) == nil)
}

private extension Data {
    func append(to url: URL) throws {
        let handle = try FileHandle(forWritingTo: url)
        defer { try? handle.close() }
        try handle.seekToEnd()
        try handle.write(contentsOf: self)
    }
}

/// Digit and symbol keys go into the log as the composition saw them, the number page's hyphen as
/// U+2010 and ？ in full width, count in `typed` and `uncommitted` like letters, and the record
/// that holds them is read back as it was written.
@Test func digitAndSymbolKeysAreLoggedAndReadBack() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let keys = type("ra\u{2010}menn5en？", into: recorder, clock: clock)
    recorder.committed("ら-麺5円？", keys: keys, whole: true, end: .enter, candidate: nil)
    _ = type("1", into: recorder, clock: clock)
    recorder.backspace(composing: true)

    let log = try #require(files.readLog("s1"))
    let composition = try #require(log.compositions.first)
    #expect(composition.taps.map(\.tap.key) == ["r", "a", "\u{2010}", "m", "e", "n", "n", "5", "e", "n", "？"])
    #expect(composition.typed == 11)
    #expect(log.uncommitted == 1)

    let store = TrialStore(url: files.root.appending(path: "trials.jsonl"))
    var field = FieldLog()
    field.change(to: "ら-麺5円？", at: clock.now)
    let record = TrialRecord(
        id: "t1", at: clock.now, prompt: Prompt(id: "p001", surface: "ら-麺5円？", reading: "ら-めん5えん？"),
        grip: .twoThumbs, keyboard: .typo, mode: .fix, field: field, log: log,
        client: .init(model: "m", system: "s", build: "b")
    )
    try store.append(record)
    let read = try #require(store.records().first)
    #expect(read == record)
    #expect(read.taps.map(\.key).joined() == "ra\u{2010}menn5en？")
}

/// A key of the number or symbol page is counted when it is typed, so a record whose taps hold
/// letters only still tells one was pressed and erased: 2, backspace, k, a, Enter. A session with
/// letters only has no count.
@Test func aKeyOffTheLetterPageIsCountedEvenWhenErased() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    _ = type("2", into: recorder, clock: clock)
    recorder.backspace(composing: true)
    let keys = type("ka", into: recorder, clock: clock)
    recorder.committed("か", keys: keys, whole: true, end: .enter, candidate: nil)

    let log = try #require(files.readLog("s1"))
    #expect(log.compositions.first?.taps.map(\.tap.key) == ["k", "a"])
    #expect(log.offPageKeys == 1)
    let record = TrialRecord(
        id: "t1", at: clock.now, prompt: Prompt(id: "p001", surface: "蚊", reading: "か"),
        grip: .twoThumbs, keyboard: .typo, mode: .fix, field: FieldLog(), log: log,
        client: .init(model: "m", system: "s", build: "b")
    )
    let json = try #require(try JSONSerialization.jsonObject(with: JSONEncoder().encode(record)) as? [String: Any])
    #expect(json["off_page_keys"] as? Int == 1)
    #expect(try JSONDecoder().decode(TrialRecord.self, from: JSONEncoder().encode(record)) == record)

    try files.write(session("s2", until: clock.now + 60))
    let letters = type("ka", into: recorder, clock: clock)
    recorder.committed("か", keys: letters, whole: true, end: .enter, candidate: nil)
    #expect(try #require(files.readLog("s2")).offPageKeys == nil)
    #expect(TrialTap(key: "-", x: 0, y: 0).onLetterPage && !TrialTap(key: "\u{2010}", x: 0, y: 0).onLetterPage)
}

/// A key of the number or symbol page is in the log as soon as it is typed, before any commit
/// or backspace, and a recorder started again within the session, as a keyboard the system
/// restarted, counts on from the log: 3 keys, a new recorder, 1 more is 4.
@Test func anOffPageKeyIsInTheLogAsItIsTypedAndCountedOnAfterARestart() throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("s1", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let keys = type("ka", into: recorder, clock: clock)
    recorder.committed("か", keys: keys, whole: true, end: .enter, candidate: nil)
    _ = type("2", into: recorder, clock: clock)
    #expect(files.readLog("s1")?.offPageKeys == 1)
    _ = type("34", into: recorder, clock: clock)
    #expect(files.readLog("s1")?.offPageKeys == 3)

    let restarted = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    _ = type("5", into: restarted, clock: clock)
    restarted.backspace(composing: true)
    #expect(files.readLog("s1")?.offPageKeys == 4)
}

@Test func shiftedLettersHaveLetterPagePositions() {
    for letter in "ABCDEFGHIJKLMNOPQRSTUVWXYZ" {
        #expect(TrialTap(key: String(letter), x: 0, y: 0).onLetterPage)
    }
    #expect(!TrialTap(key: "Ｗ", x: 0, y: 0).onLetterPage)
}

@Test(arguments: [false, true])
func recordsLiveConversionAndReadsLegacyLines(hasGame: Bool) throws {
    let game = hasGame
        ? GameInfo(round: "r", course: 1, category: .reply, position: 1, outcome: .matched, exact: true, waitMs: 0)
        : nil
    let record = TrialRecord(
        id: "t1", at: Date(), prompt: Prompt(id: "p002", surface: "駅", reading: "えき"),
        grip: .rightThumb, keyboard: .typo, mode: .fix, liveConversion: true,
        field: FieldLog(), log: nil, client: .init(model: "m", system: "s", build: "b"), game: game
    )
    let encoded = try JSONEncoder().encode(record)
    var json = try #require(try JSONSerialization.jsonObject(with: encoded) as? [String: Any])
    #expect(json["live_conversion"] as? Bool == true)
    #expect(try JSONDecoder().decode(TrialRecord.self, from: encoded).liveConversion)
    json.removeValue(forKey: "live_conversion")
    let legacy = try JSONSerialization.data(withJSONObject: json)
    #expect(try JSONDecoder().decode(TrialRecord.self, from: legacy).liveConversion == false)
}

@MainActor
@Test func exportsTheSymbolCommitSeparatelyFromTheNextComposition() async throws {
    let files = try scratch()
    let clock = Clock()
    try files.write(session("symbol", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let decoder = FakeDecoder(closesTrailingSymbols: true)
    let composer = Composer(client: decoder, table: bundledTable, liveConversion: { true })
    func logged(_ tap: Tap) -> TrialTap { .init(key: tap.key, x: tap.x, y: tap.y) }
    let input = CompositionInput(showShift: { _ in }, willType: {}, didType: {
        recorder.typed(logged($0))
        clock.advance(0.1)
    }, didInsert: { record, text in
        recorder.committed(text, keys: record.keys.map(logged), whole: record.whole, end: record.end,
                           candidate: record.candidate, choice: record.choice, keeping: record.keeping.map(logged))
    }, didFinish: {})
    func drain() async throws {
        let deadline = ContinuousClock.now + .seconds(2)
        while input.committing || (composer.isComposing && composer.current == nil) {
            try #require(.now < deadline)
            decoder.release(newestFirst: true)
            await Task.yield()
        }
        decoder.release()
    }
    for (i, key) in "kaa、sou".enumerated() {
        let tap = Tap(key: String(key), x: Double(i), y: 2)
        let apply = { input.typeJapanese(tap, onLetters: true, into: composer) }
        if !input.enqueueIfCommitting(apply) { apply() }
    }
    try await drain()
    input.commit(composer, japanese: true)
    try await drain()
    let log = try #require(files.readLog("symbol"))
    let record = TrialRecord(
        id: "t1", at: clock.now, prompt: Prompt(id: "p001", surface: "かあ、そう", reading: "かあ、そう"),
        grip: .twoThumbs, keyboard: .typo, mode: .fix, liveConversion: true, field: FieldLog(), log: log,
        client: .init(model: "m", system: "s", build: "b")
    )
    let payload = try JSONEncoder().encode(record)
    let decoded = try JSONDecoder().decode(TrialRecord.self, from: payload)
    #expect(decoded.compositions?.map(\.end) == [.symbol, .enter])
    #expect(decoded.compositions?.map(\.keys) == [4, 3])
    #expect(decoded.compositions?.map(\.candidate) == [nil, nil])
    #expect(decoded.taps.map(\.key).joined() == "kaa、sou")
    #expect(decoded.offPageKeys == 1)
}

@MainActor
@Test func keyTouchPointsFollowTheKeyThatActs() async throws {
    let files = try scratch()
    defer { _ = try? FileManager.default.trashItem(at: files.root, resultingItemURL: nil) }
    let clock = Clock()
    let start = clock.now
    try files.write(session("points", until: start + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let decoder = FakeDecoder()
    let composer = Composer(client: decoder, table: bundledTable)
    func logged(_ tap: Tap) -> TrialTap { .init(key: tap.key, x: tap.x, y: tap.y) }
    let input = CompositionInput(showShift: { _ in }, willType: {}, didType: {
        recorder.typed(logged($0))
    }, didInsert: { result, text in
        recorder.committed(text, keys: result.keys.map(logged), whole: result.whole, end: result.end,
                           candidate: result.candidate, choice: result.choice, keeping: result.keeping.map(logged))
    }, didFinish: {}, recorder: recorder)

    var observations = 0
    var bottomReads = 0
    func viewBottom(_ value: Double) -> CGFloat {
        bottomReads += 1
        return value * 40
    }
    func fire(_ kind: Key.Kind, x: Double, y: Double, bottom: Double,
              phase: CompositionTouch.Phase = .applied, enabled: Bool = true) throws -> Bool {
        let key = try #require(bundledLayout.layers["ja"]?.first { $0.kind == kind })
        let pressed = KeyPress(key: key, location: .init(point: CGPoint(x: 1, y: 2), scaleY: 20), fired: false)
        let release = KeyPress.Location(point: CGPoint(x: x, y: y), scaleY: 40)
        let firing: KeyPress.Firing
        if phase == .early {
            firing = .init(key: key, location: release, phase: .early)
        } else {
            firing = try #require(pressed.released(at: release, hit: { _ in nil }))
        }
        let observation = input.observation(of: firing, bottom: viewBottom(bottom), now: {
            observations += 1
            return clock.now
        })
        var handled = false
        input.press(firing.key.kind) {
            handled = input.applyCompositionKey(firing, to: composer, enterEnabled: enabled,
                                               japanese: true, observation: observation, insertSpace: { _ in })
        }
        return handled
    }
    func drain(untilRead: Bool = false) async throws {
        let deadline = ContinuousClock.now + .seconds(2)
        while input.committing || (untilRead && composer.current == nil) {
            try #require(.now < deadline)
            decoder.release(newestFirst: true)
            await Task.yield()
        }
        decoder.release()
    }
    #expect(!(try fire(.enter, x: 0, y: 0, bottom: 6)))
    #expect(!(try fire(.space, x: 0, y: 0, bottom: 6)))
    #expect(observations == 0 && bottomReads == 0)
    var expected: [TrialRecord.KeyTouch] = []
    input.typeJapanese(Tap(key: "a", x: 0.6, y: 3), onLetters: true, into: composer)
    clock.advance(0.1)
    #expect(try fire(.enter, x: 0, y: 0, bottom: 6, enabled: false))
    #expect(!input.committing)

    for step in -4...4 {
        let x = 5 + Double(step) / 8
        let bottom = 6 + Double(abs(step)) / 16
        let y = bottom + Double(step) / 8
        let t = (step + 5) * 100
        clock.now = start + Double(t) / 1000
        let phase: CompositionTouch.Phase = step.isMultiple(of: 2) ? .applied : .early
        #expect(try fire(.space, x: x, y: y, bottom: bottom, phase: phase))
        expected.append(.init(key: .space, phase: phase, x: x, y: y, bottomY: bottom, t: t))
    }
    #expect(files.readLog("points") == nil)

    clock.now = start + 1.1
    #expect(try fire(.enter, x: 9.5, y: 6.75, bottom: 6.5))
    expected.append(.init(key: .enter, phase: .applied, x: 9.5, y: 6.75, bottomY: 6.5, t: 1100))
    try await drain()
    let log = try #require(files.readLog("points"))
    let record = TrialRecord(
        id: "example", at: clock.now, prompt: Prompt(id: "p001", surface: "あ", reading: "あ"),
        grip: .twoThumbs, keyboard: .typo, mode: .fix, field: FieldLog(), log: log,
        client: .init(model: "test", system: "test", build: "test")
    )
    let composition = try #require(record.compositions?.first)
    #expect(record.compositions?.count == 1)
    #expect(composition.keyTouches == expected)
    #expect(composition.end == .enter)
    #expect(composition.spaces == 9 && composition.keys == 1 && composition.typed == 1)
    #expect(record.taps == [.init(key: "a", x: 0.6, y: 3, t: 0, downT: nil, upT: 0)])

    // A front pick takes the Space point with the part it commits.
    decoder.fronts = [("前", 2)]
    for key in "kanan" {
        clock.advance(0.1)
        input.typeJapanese(Tap(key: String(key), x: 1, y: 3), onLetters: true, into: composer)
    }
    try await drain(untilRead: true)
    #expect(try fire(.space, x: 5, y: 6.2, bottom: 6.5))
    let front = try #require(composer.choices.firstIndex { $0.isFront && $0.enabled })
    input.choose(front, from: composer, japanese: true, feedback: {})
    try await drain(untilRead: true)
    #expect(try fire(.enter, x: 9, y: 6.6, bottom: 6.5))
    try await drain()
    let chunks = try #require(files.readLog("points")).compositions
    #expect(chunks.dropFirst().first?.choice == .front)
    #expect(chunks.dropFirst().map { $0.keyTouches?.map(\.key) ?? [] } == [[.space], [.enter]])
}

@Test func keyTouchPointsRequireTheirCompositionAndSession() throws {
    let files = try scratch()
    defer { _ = try? FileManager.default.trashItem(at: files.root, resultingItemURL: nil) }
    let clock = Clock()
    let start = clock.now
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let key = tap("a", 1)
    func touch(at time: Date? = nil) {
        recorder.touched(.init(key: .enter, phase: .applied, x: 9, y: 7, bottomY: 6.5, time: time ?? clock.now))
    }
    func commit() { recorder.committed("あ", keys: [key], whole: true, end: .enter, candidate: nil) }

    recorder.typed(key)
    touch()
    commit()
    let first = session("first", until: start + CollectionSession.lifetime)
    try files.write(first)
    recorder.typed(key)
    touch(at: start - 0.25)
    touch(at: start)
    commit()
    #expect(files.readLog("first")?.compositions.last?.keyTouches?.map(\.time) == [start])

    clock.advance(1)
    recorder.typed(key)
    touch(at: start + 0.5)
    commit()
    #expect(files.readLog("first")?.compositions.last?.keyTouches?.map(\.time) == [start + 0.5])

    recorder.typed(key)
    clock.now = first.expires
    touch()
    commit()
    #expect(files.readLog("first")?.compositions.count == 2)

    clock.now = first.expires + 1
    let renewed = first.renewed(at: clock.now)
    try files.write(renewed)
    recorder.typed(key)
    touch()
    clock.now = renewed.expires
    touch()
    clock.advance(1)
    try files.write(renewed.renewed(at: clock.now))
    touch()
    commit()
    #expect(files.readLog("first")?.compositions.last?.keyTouches?.map(\.time) == [clock.now])

    recorder.typed(key)
    touch()
    files.removeSession()
    commit()
    #expect(files.readLog("first")?.compositions.count == 3)
    try files.write(session("second", until: clock.now + 60))
    recorder.typed(key)
    touch(at: clock.now - 0.25)
    commit()
    #expect(files.readLog("second")?.compositions.first?.keyTouches == [])
}

@MainActor
@Test(arguments: ["。", "、"])
func latinSpacingRecordsOriginalNumberMarks(mark: String) async throws {
    let files = try scratch()
    defer { _ = try? FileManager.default.trashItem(at: files.root, resultingItemURL: nil) }
    let clock = Clock()
    try files.write(session("number-mark", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let composer = Composer(client: nil, table: bundledTable)
    let taps = [
        Tap(key: "5", x: 4.23, y: 2.14),
        Tap(key: mark, x: 6.91, y: 3.12),
        Tap(key: "6", x: 5.82, y: 2.03),
    ]
    let input = CompositionInput(showShift: { _ in }, willType: {}, didType: {
        recorder.typed($0.trialTap)
        clock.advance(0.1)
    }, didInsert: { commit, text in
        commit.record(text, in: recorder)
    }, didFinish: {})
    for tap in taps { input.typeJapanese(tap, onLetters: false, into: composer) }
    input.commit(composer, japanese: true)
    let deadline = ContinuousClock.now + .seconds(2)
    while input.committing {
        try #require(.now < deadline)
        await Task.yield()
    }
    let log = try #require(files.readLog("number-mark"))
    let saved = try #require(log.compositions.first)
    #expect(saved.text == (mark == "。" ? "5.6" : "5,6"))
    #expect(saved.whole)
    #expect(saved.taps.map(\.tap.key) == taps.map(\.key))
    #expect(saved.taps.map(\.tap.x) == taps.map(\.x))
    #expect(saved.taps.map(\.tap.y) == taps.map(\.y))
}

@MainActor
@Test(arguments: ["。", "、"])
func latinSpacingRecordsAnAbandonedNumberMarkBeforeUnmarking(mark: String) throws {
    let files = try scratch()
    defer { _ = try? FileManager.default.trashItem(at: files.root, resultingItemURL: nil) }
    let clock = Clock()
    try files.write(session("abandoned-mark", until: clock.now + 60))
    let recorder = CollectionRecorder(files: files, layout: layout, now: { clock.now })
    let composer = Composer(client: nil, table: bundledTable)
    let taps = [
        Tap(key: "5", x: 3.14, y: 2.73),
        Tap(key: mark, x: 8.21, y: 3.67),
        Tap(key: "6", x: 4.57, y: 2.19),
    ]
    let input = CompositionInput(showShift: { _ in }, willType: {}, didType: {
        recorder.typed($0.trialTap)
        clock.advance(0.1)
    }, didInsert: { _, _ in Issue.record("Finishing must leave the displayed text in place") }, didFinish: {})
    for tap in taps { input.typeJapanese(tap, onLetters: false, into: composer) }
    let shown = mark == "。" ? "5.6" : "5,6"
    try #require(composer.markedText == shown)
    var recordsAtUnmark: [CompositionLog] = []
    input.finish(composer, shownText: shown, record: { record, text in
        record.record(text, in: recorder)
    }, reset: {
        recordsAtUnmark = files.readLog("abandoned-mark")?.compositions ?? []
    })
    #expect(recordsAtUnmark.count == 1)
    let record = try #require(files.readLog("abandoned-mark")?.compositions.first)
    #expect(record.text == shown)
    #expect(record.end == .abandoned)
    #expect(record.whole)
    #expect(record.taps.map(\.tap.key) == taps.map(\.key))
    #expect(record.taps.map(\.tap.x) == taps.map(\.x))
    #expect(record.taps.map(\.tap.y) == taps.map(\.y))
}
