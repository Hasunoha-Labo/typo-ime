import Foundation
import Synchronization
import Testing
@testable import Trials

/// A clock the test moves by hand. The wall clock can also be set back, as a user can.
private final class Clock: Sendable {
    private let base = ContinuousClock.now
    private let time = Mutex((date: Date(timeIntervalSince1970: 1_800_000_000), elapsed: Duration.zero))
    var now: StartTimeline.Now { time.withLock { StartTimeline.Now(date: $0.date, instant: base + $0.elapsed) } }
    var date: Date { time.withLock { $0.date } }
    func advance(_ ms: Double) {
        time.withLock {
            $0.date += ms / 1000
            $0.elapsed += .microseconds(Int64(ms * 1000))
        }
    }
    func setWallClockBack(_ seconds: Double) { time.withLock { $0.date -= seconds } }
}

private func timeline(_ clock: Clock, startedAgo ms: Double = 0) -> StartTimeline {
    let start = clock.date
    clock.advance(ms)
    return StartTimeline(keyboard: "ja", processStart: start, now: { clock.now })
}

@Test func aSwitchThatLaunchesTheKeyboardSplitsAtTheController() throws {
    let clock = Clock()
    let timeline = timeline(clock, startedAgo: 120)
    let made = try #require(timeline.controllerMade())
    clock.advance(30)
    timeline.mark(.keysDrawn, in: made)
    clock.advance(20)
    #expect(timeline.willAppear(continuing: made) == made)
    clock.advance(5)
    timeline.mark(.keysReady, in: made)
    let record = try #require(timeline.record(of: made))
    #expect(record.kind == .cold)
    #expect(!record.madeAhead)
    // The keys drawn at 150 waited 20 ms for iOS's request, which is iOS's.
    #expect(record.systemMs == 140)
    #expect(record.ownMs == 35)
}

@Test func keysWaitingForIOSToAskCountAsIOSsTime() throws {
    // After the host app relaunched, a new controller drew its keys in 14 ms and iOS asked for
    // them 183 ms later.
    let clock = Clock()
    let timeline = timeline(clock)
    let first = timeline.willAppear(continuing: timeline.controllerMade())
    _ = timeline.ended(first)
    let made = try #require(timeline.controllerMade())
    clock.advance(14)
    timeline.mark(.keysDrawn, in: made)
    clock.advance(183)
    #expect(timeline.willAppear(continuing: made) == made)
    timeline.mark(.keysReady, in: made)
    let record = try #require(timeline.record(of: made))
    #expect(record.waitMs == 183)
    #expect(record.ownMs == 14)
}

@Test func aKeyboardDrawnLongBeforeItShowsCountsFromItsRequestAndHasNoSystemPart() throws {
    // iOS made and drew the keyboard 2 s after its process started, and showed it 71 s later.
    let clock = Clock()
    let timeline = timeline(clock, startedAgo: 1950)
    let made = try #require(timeline.controllerMade())
    clock.advance(38)
    timeline.mark(.keysDrawn, in: made)
    clock.advance(71_000)
    #expect(timeline.willAppear(continuing: made) == made)
    clock.advance(4)
    timeline.mark(.keysReady, in: made)
    let record = try #require(timeline.record(of: made))
    #expect(record.kind == .cold)
    #expect(record.madeAhead)
    #expect(record.systemMs == nil)
    #expect(record.ownMs == 4)
}

@Test func aControllerShownAgainBeginsANewAppearanceAtItsRequest() throws {
    let clock = Clock()
    let timeline = timeline(clock)
    let first = timeline.willAppear(continuing: timeline.controllerMade())
    clock.advance(50)
    timeline.mark(.keysReady, in: first)
    let ended = try #require(timeline.ended(first))
    clock.advance(5000)
    let again = timeline.willAppear(continuing: nil)
    clock.advance(4)
    timeline.mark(.keysReady, in: again)
    let record = try #require(timeline.record(of: again))
    #expect(again != first && record.id != ended.id)
    #expect(record.kind == .warm)
    #expect(record.ms(.controller) == nil)
    #expect(record.ownMs == 4)
}

@Test func aNewControllerForALaterAppearanceCountsFromTheController() throws {
    let clock = Clock()
    let timeline = timeline(clock)
    _ = timeline.ended(timeline.willAppear(continuing: timeline.controllerMade()))
    clock.advance(5000)
    let made = try #require(timeline.controllerMade())
    clock.advance(3)
    #expect(timeline.willAppear(continuing: made) == made)
    clock.advance(5)
    timeline.mark(.keysReady, in: made)
    let record = try #require(timeline.record(of: made))
    #expect(record.kind == .warm)
    #expect(record.ownMs == 8)
    #expect(record.systemMs == nil)
}

@Test func stepsAfterTheKeyboardWentAwayBelongToNoAppearance() {
    let clock = Clock()
    let timeline = timeline(clock)
    let shown = timeline.willAppear(continuing: timeline.controllerMade())
    _ = timeline.ended(shown)
    #expect(!timeline.mark(.decoderReady, in: shown))
    #expect(timeline.record(of: shown) == nil)
    #expect(timeline.ended(shown) == nil)
}

@Test func tablesThatFinishOpeningAfterTheirAppearanceEndedDoNotMarkTheNext() throws {
    let clock = Clock()
    let timeline = timeline(clock)
    let opening = DecoderOpening()
    let first = timeline.willAppear(continuing: timeline.controllerMade())
    opening.controller(isIn: first)
    let started = try #require(opening.appearance(of: .decoderStart))
    #expect(timeline.mark(.decoderStart, in: started))
    _ = timeline.ended(first)
    opening.controller(isIn: nil)
    clock.advance(500)
    let next = timeline.willAppear(continuing: nil)
    opening.controller(isIn: next)
    let finished = try #require(opening.appearance(of: .dictionary))
    #expect(!timeline.mark(.dictionary, in: finished))
    #expect(timeline.record(of: next)?.ms(.dictionary) == nil)
}

@Test func aControllerMadeWhileAShownAppearanceIsOpenBeginsItsOwnWhenShown() throws {
    let clock = Clock()
    let timeline = timeline(clock)
    let shown = timeline.willAppear(continuing: timeline.controllerMade())
    #expect(timeline.controllerMade() == nil)
    clock.advance(10)
    let next = timeline.willAppear(continuing: nil)
    #expect(next != shown)
    #expect(!timeline.mark(.firstKey, in: shown))
    #expect(timeline.ended(shown) == nil)
    #expect(timeline.record(of: next)?.ms(.controller) == nil)
}

@Test func anAppearanceIOSNeverShowedIsNotKept() throws {
    let clock = Clock()
    let timeline = timeline(clock)
    let made = try #require(timeline.controllerMade())
    timeline.mark(.keysDrawn, in: made)
    #expect(timeline.record(of: made) == nil)
    #expect(timeline.ended(made) == nil)
}

@Test func aControllerNeverShownGivesWayToTheNextOne() throws {
    let clock = Clock()
    let timeline = timeline(clock)
    let ahead = try #require(timeline.controllerMade())
    clock.advance(1000)
    let made = try #require(timeline.controllerMade())
    #expect(made != ahead)
    #expect(!timeline.mark(.keysDrawn, in: ahead))
    #expect(timeline.willAppear(continuing: made) == made)
    #expect(timeline.record(of: made)?.kind == .warm)
}

@Test func settingTheClockBackLeavesEveryStepInOrder() throws {
    let clock = Clock()
    let timeline = timeline(clock, startedAgo: 100)
    let shown = timeline.willAppear(continuing: timeline.controllerMade())
    clock.setWallClockBack(3600)
    clock.advance(7)
    timeline.mark(.keysReady, in: shown)
    clock.setWallClockBack(3600)
    clock.advance(2000)
    timeline.mark(.firstKey, in: shown)
    clock.advance(12)
    timeline.mark(.firstCandidates, in: shown)
    let record = try #require(timeline.record(of: shown))
    #expect(record.marks.map(\.ms) == [100, 100, 107, 2107, 2119])
    #expect(record.ownMs == 7)
    #expect(record.firstKeyToCandidatesMs == 12)
}

@Test func onlyTheFirstTimeAStepHappensCountsAndTheMemoryIsNotedApart() {
    let clock = Clock()
    let timeline = timeline(clock)
    let shown = timeline.willAppear(continuing: nil)
    clock.advance(10)
    #expect(timeline.mark(.firstKey, in: shown))
    clock.advance(10)
    #expect(!timeline.mark(.firstKey, in: shown))
    timeline.note(footprint: 21, at: .firstKey, in: shown)
    timeline.note(footprint: 22, at: .firstCandidates, in: shown)
    #expect(timeline.record(of: shown)?.ms(.firstKey) == 10)
    #expect(timeline.record(of: shown)?.footprint(.firstKey) == 21)
    #expect(timeline.record(of: shown)?.footprint(.firstCandidates) == nil)
}

@Test func theFirstKeyToItsCandidatesIsTheirDifference() {
    let clock = Clock()
    let timeline = timeline(clock)
    let shown = timeline.willAppear(continuing: nil)
    clock.advance(2000)
    timeline.mark(.firstKey, in: shown)
    clock.advance(11)
    timeline.mark(.firstCandidates, in: shown)
    #expect(timeline.record(of: shown)?.firstKeyToCandidatesMs == 11)
}

/// What `FirstKey` says after each change the strip shows.
private func ends(_ first: inout FirstKey<String>, _ changes: [(keys: [String], candidates: Bool)]) -> [Bool] {
    changes.map { first.shown(keys: $0.keys, candidates: $0.candidates) }
}

@Test func theFirstKeyEndsAtTheCandidatesOfKeysThatStillHoldIt() {
    var first = FirstKey<String>()
    #expect(first.isWaiting)
    first.typed("k")
    #expect(!first.isWaiting)
    let shown = ends(&first, [(["k"], false), (["k", "a"], true), (["k", "a", "n"], true)])
    #expect(shown == [false, true, false])
}

@Test func aFirstKeyErasedBeforeItsCandidatesGivesNoInterval() {
    var first = FirstKey<String>()
    first.typed("k")
    var shown = ends(&first, [([], false)])
    first.typed("a")
    #expect(!first.isWaiting)
    shown += ends(&first, [(["a"], true)])
    #expect(shown == [false, false])
}

@Test func aFirstKeyWhoseCompositionWasResetGivesNoInterval() {
    var first = FirstKey<String>()
    first.typed("k")
    #expect(ends(&first, [(["t"], true), (["t", "k"], true)]) == [false, false])
}

@Test func candidatesAreAskedForOnlyWhileTheFirstKeyIsWatched() {
    var first = FirstKey<String>()
    var asked = 0
    let candidates = { asked += 1; return true }
    var shown = [first.shown(keys: ["k"], candidates: candidates())]
    first.typed("k")
    shown.append(first.shown(keys: ["k"], candidates: candidates()))
    shown.append(first.shown(keys: ["k", "a"], candidates: candidates()))
    #expect(shown == [false, true, false])
    #expect(asked == 1)
}

@Test func theRowsSayWhereTheKeyboardsPartStartsAndThatItHoldsSomeOfIOS() {
    let date = Date(timeIntervalSince1970: 1_800_000_000)
    var cold = StartRecord(keyboard: "ja", kind: .cold, date: date)
    cold.mark(.controller, ms: 1000)
    cold.mark(.willAppear, ms: 1010)
    cold.mark(.keysReady, ms: 1034)
    var again = record(shown: date + 80)
    again.mark(.keysReady, ms: 4)
    let text = StartSummary.text([cold, again])
    #expect(text.contains("Typo IME 側（画面を作り始めてから打てるまで）: 中央値 34 ms（1 回）"))
    #expect(text.contains("Typo IME 側（作り始め、または表示の指示から打てるまで）: 中央値 4 ms（1 回）"))
    #expect(text.contains(StartSummary.Kind.ownNote))
    #expect(StartSummary.Kind.ownNote.contains("分けられないので含みます"))
}

@Test func aColdStartWithoutTheProcessStartSaysSoAndHasNoSystemPart() throws {
    let clock = Clock()
    let timeline = StartTimeline(keyboard: "ja", processStart: nil, now: { clock.now })
    let made = try #require(timeline.controllerMade())
    clock.advance(40)
    _ = timeline.willAppear(continuing: made)
    timeline.mark(.keysReady, in: made)
    let record = try #require(timeline.record(of: made))
    #expect(record.kind == .cold)
    #expect(record.fromProcessStart == false)
    #expect(record.systemMs == nil)
    #expect(record.ownMs == 40)
}

@Test func stepsOfNoOpenAppearanceAreDropped() {
    let timeline = StartTimeline(keyboard: "ja", processStart: Date())
    let unknown = UUID()
    #expect(!timeline.mark(.decoderReady, in: unknown))
    #expect(timeline.record(of: unknown) == nil)
}

@Test func theProcessStartIsTheKernelsAndPrecedesNow() throws {
    let start = try #require(StartTimeline.processStart)
    #expect(start <= Date())
    #expect(start > Date(timeIntervalSinceNow: -24 * 3600))
}

private func directory() -> URL {
    FileManager.default.temporaryDirectory.appending(path: "starts-\(UUID().uuidString)")
}

/// A record of an appearance iOS asked for at `shown`.
private func record(shown: Date, keyboard: String = "ja", kind: StartRecord.Kind = .warm) -> StartRecord {
    var record = StartRecord(keyboard: keyboard, kind: kind, date: shown)
    record.mark(.willAppear, ms: 0)
    return record
}

@Test func twoKeyboardsSavingAtOnceKeepEachOthersRecords() throws {
    let url = directory()
    defer { try? FileManager.default.removeItem(at: url) }
    let date = Date(timeIntervalSince1970: 1_800_000_000)
    let records = (0..<StartLog.limit).map { record(shown: date + Double($0), keyboard: $0.isMultiple(of: 2) ? "ja" : "en") }
    // Each keyboard is its own process with its own log; they share only the directory.
    DispatchQueue.concurrentPerform(iterations: records.count) { index in
        try? StartLog(directory: url).save(records[index])
    }
    #expect(Set(StartLog(directory: url).read().map(\.id)) == Set(records.map(\.id)))
}

@Test func aClearedHistoryStaysClearedWhenAnOpenAppearanceSavesAgain() throws {
    let url = directory()
    defer { try? FileManager.default.removeItem(at: url) }
    let log = StartLog(directory: url)
    let date = Date(timeIntervalSince1970: 1_800_000_000)
    var before = record(shown: date)
    try log.save(before)
    log.removeAll(at: date + 10)
    #expect(log.read().isEmpty)
    before.mark(.keysReady, ms: 12_000)
    try log.save(before)
    let after = record(shown: date + 20)
    try log.save(after)
    #expect(log.read() == [after])
}

@Test func aLateSaveOfAnOlderAppearanceDoesNotPushOutOneTheScreenShows() throws {
    let url = directory()
    defer { try? FileManager.default.removeItem(at: url) }
    let log = StartLog(directory: url)
    let date = Date(timeIntervalSince1970: 1_800_000_000)
    let newest = (1...StartLog.limit).map { record(shown: date + Double($0)) }
    for record in newest { try log.save(record) }
    try log.save(record(shown: date))
    #expect(log.read() == newest.reversed())
    let files = try FileManager.default.contentsOfDirectory(atPath: url.path)
    #expect(files.count == StartLog.limit)
}

@Test func theLogKeepsTheNewestAppearancesFirstAndReplacesAnUpdatedOne() throws {
    let url = directory()
    defer { try? FileManager.default.removeItem(at: url) }
    let log = StartLog(directory: url)
    let date = Date(timeIntervalSince1970: 1_800_000_000)
    let oldest = record(shown: date)
    try log.save(oldest)
    for i in 1...StartLog.limit {
        try log.save(record(shown: date + Double(i)))
    }
    #expect(log.read().count == StartLog.limit)
    #expect(!log.read().contains { $0.id == oldest.id })
    var latest = record(shown: date + 100, keyboard: "en")
    try log.save(latest)
    latest.mark(.keysReady, ms: 250)
    try log.save(latest)
    #expect(log.read().first == latest)
    #expect(log.read().filter { $0.id == latest.id }.count == 1)
}

@Test func aRecordReadsBackAsItWasSaved() throws {
    let url = directory()
    defer { try? FileManager.default.removeItem(at: url) }
    let date = Date(timeIntervalSince1970: 1_800_000_000)
    var saved = StartRecord(keyboard: "ja", kind: .cold, date: date)
    saved.mark(.controller, ms: 250)
    saved.mark(.willAppear, ms: 300)
    saved.mark(.keysReady, ms: 312.5)
    saved.note(footprint: 18.5, at: .keysReady)
    try StartLog(directory: url).save(saved)
    let read = try #require(StartLog(directory: url).read().first)
    #expect(read == saved)
    #expect(read.ms(.keysReady) == 312.5)
    #expect(read.summary.contains("keysReady=312.5"))
}

@Test func theMedianOfAnEvenCountIsTheMeanOfTheMiddleTwo() {
    #expect(StartSummary.median([30, 10]) == 20)
    #expect(StartSummary.median([5, 1, 3]) == 3)
    #expect(StartSummary.median([4, 1, 3, 2]) == 2.5)
    #expect(StartSummary.median([]) == nil)
}

@Test func theSummaryCountsEachKindOfAppearanceApart() {
    let date = Date(timeIntervalSince1970: 1_800_000_000)
    var launched = StartRecord(keyboard: "ja", kind: .cold, date: date)
    launched.mark(.controller, ms: 1200)
    launched.mark(.willAppear, ms: 1250)
    launched.mark(.keysReady, ms: 1290)
    var ahead = StartRecord(keyboard: "ja", kind: .cold, date: date)
    ahead.mark(.controller, ms: 2000)
    ahead.mark(.willAppear, ms: 73_000)
    ahead.mark(.keysReady, ms: 73_004)
    var again = record(shown: date + 80)
    again.mark(.keysReady, ms: 5)
    again.mark(.firstKey, ms: 1000)
    again.mark(.firstCandidates, ms: 1004)
    let summary = StartSummary([launched, ahead, again])
    #expect(summary.groups[.launched] == .init(count: 1, system: [1200], own: [90], firstKeyToCandidates: []))
    #expect(summary.groups[.madeAhead] == .init(count: 1, system: [], own: [4], firstKeyToCandidates: []))
    #expect(summary.groups[.again] == .init(count: 1, system: [], own: [5], firstKeyToCandidates: [4]))
    let text = StartSummary.text([launched, ahead, again], at: date)
    #expect(text.contains("\(StartSummary.Kind.launched.title): 1 回"))
    #expect(text.contains("中央値 1200 ms（1 回）"))
    #expect(text.contains(launched.summary))
}

@Test func memorySamplesAreOptionalAndSharedForTheRightAppearance() throws {
    let json = #"{"id":"00000000-0000-0000-0000-000000000000","keyboard":"ja","kind":"warm","date":0,"fromProcessStart":true,"marks":[],"footprints":{}}"#
    let old = try JSONDecoder().decode(StartRecord.self, from: Data(json.utf8))
    #expect(old.memory(.appearance) == nil)

    let timeline = StartTimeline(keyboard: "ja", processStart: nil)
    let appearance = timeline.willAppear(continuing: nil)
    let sample = StartMemorySample(footprintBytes: 30 * 1_048_576, availableBytes: 20 * 1_048_576)
    let shown = try #require(timeline.note(memory: sample, at: .appearance, in: appearance))
    #expect(shown.memory(.appearance) == sample)
    #expect(shown.summary.contains("memory_appearance_available_mib=20.0"))
    #expect(timeline.note(memory: sample, at: .emojiOpen, in: UUID()) == nil)
    let opened = try #require(timeline.note(memory: sample, at: .emojiOpen, in: appearance))
    #expect(opened.memory(.emojiOpen) == sample)
    let closed = try #require(timeline.note(memory: sample, at: .emojiClose, in: appearance))
    let roundTrip = try JSONDecoder().decode(StartRecord.self, from: JSONEncoder().encode(closed))
    #expect(roundTrip.memory(.emojiClose) == sample)
    #expect(roundTrip.memory(.appearance) == sample)
    #expect(timeline.ended(appearance)?.memory(.emojiClose) == sample)
    #expect(timeline.note(memory: sample, at: .emojiClose, in: appearance) == nil)
}

@Test func emojiDiagnosticsKeepTheLatestPanelAndReportFailedDraws() throws {
    let timeline = StartTimeline(keyboard: "ja", processStart: nil)
    let appearance = timeline.willAppear(continuing: nil)
    let rest = StartMemorySample(footprintBytes: 26 * 1_048_576, availableBytes: 18 * 1_048_576)
    let open = StartMemorySample(footprintBytes: 30 * 1_048_576, availableBytes: 14 * 1_048_576)
    _ = timeline.note(memory: rest, at: .appearance, failedDraws: 0, in: appearance)
    let drawn = try #require(timeline.note(memory: open, at: .emojiOpen, failedDraws: 0, in: appearance))
    #expect(drawn.summary.contains("emoji_draw_failures=0"))
    let closed = try #require(timeline.note(memory: rest, at: .emojiClose, failedDraws: 3, in: appearance))
    let roundTrip = try JSONDecoder().decode(StartRecord.self, from: JSONEncoder().encode(closed))
    #expect(roundTrip.summary.contains("emoji_draw_failures=3"))
    #expect(roundTrip.memory(.emojiOpen) == open)
    let reopened = try #require(timeline.note(memory: rest, at: .appearance, failedDraws: 0, in: appearance))
    #expect(reopened.memory(.emojiOpen) == nil)
    #expect(reopened.memory(.emojiClose) == nil)
    #expect(reopened.emojiDrawFailures == 0)
}
