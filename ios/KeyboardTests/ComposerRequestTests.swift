import Foundation
import Testing
@testable import KeyboardCore

/// Stands in for the decoder. It answers with the keys in capitals as the only candidate, adds
/// "<keys>!" as the commit text when asked, and records every request. Answers wait until the
/// test releases them, so the test decides their order.
@MainActor
final class FakeDecoder: Decoding {
    struct Request: Equatable {
        let keys: String
        let final: Bool
        let commit: Bool
    }

    nonisolated let closesTrailingSymbols: Bool
    init(closesTrailingSymbols: Bool = false) {
        self.closesTrailingSymbols = closesTrailingSymbols
    }

    var reply: ((Request) -> DecodeResult)?
    var sendsCommit = true
    var fails = false
    /// Candidates to answer with in place of the keys in capitals.
    var surfaces: [String]?
    var candidateReading: String?
    var baseline: String?
    var corrected: Set<String> = []
    /// Those of `surfaces` that spell the keys in Latin letters, and the keys every answer leaves
    /// pending.
    var english: Set<String> = []
    var pending = ""
    var candidatePending: String?
    var finalReading: DecodeResult.FinalReading?
    var commitLastWord: DecodeResult.Word?
    var completion: DecodeResult.Candidate?
    var extraCompletion: DecodeResult.Candidate?
    /// Front parts, offered for keys longer than theirs; the first is the first candidate's own.
    var fronts: [(surface: String, keys: Int)] = []
    /// What the composer taught, in StubDecoder's words. A candidate's learn token is its surface.
    let lessons = StubDecoder.Log()
    private(set) var requests: [Request] = []
    private(set) var requestContexts: [DecodeResult.Word?] = []
    /// The keys of answered requests whose sender had cancelled them. Answers still come, as
    /// one can when the cancel comes after the decode started.
    private(set) var cancelled: [String] = []
    /// Cancelled requests fail at once, as queued ones do, instead of waiting to be released.
    var dropsCancelled = false
    var waitsForAnswer: (Request) -> Bool = { _ in true }
    private var nextID = 0
    private let timeout = Duration.seconds(3)
    private var held: [(id: Int, request: Request, answer: CheckedContinuation<DecodeResult, Error>, timer: Task<Void, Never>)] = []
    private var waiters: [UUID: (count: Int, reply: CheckedContinuation<Bool, Never>, timer: Task<Void, Never>)] = [:]

    func decode(_ keys: [Tap], after: DecodeResult.Word?, rest: Bool, final: Bool, commit: Bool) async throws -> DecodeResult {
        let request = Request(keys: keys.map(\.key).joined(), final: final, commit: commit)
        requests.append(request)
        requestContexts.append(after)
        for (id, waiter) in waiters.filter({ $0.value.count <= requests.count }) {
            waiters.removeValue(forKey: id)
            waiter.timer.cancel()
            waiter.reply.resume(returning: true)
        }
        guard waitsForAnswer(request) else { return result(for: request) }
        let id = nextID
        nextID += 1
        let result = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { reply in
                let timer = Task { [weak self, timeout] in
                    do { try await Task.sleep(for: timeout) } catch { return }
                    guard let self, let index = self.held.firstIndex(where: { $0.id == id }) else { return }
                    Issue.record("Fake decoder reply not released: \(request)")
                    self.held.remove(at: index).answer.resume(throwing: URLError(.timedOut))
                }
                held.append((id, request, reply, timer))
            }
        } onCancel: {
            Task { @MainActor in self.drop(id) }
        }
        if Task.isCancelled { cancelled.append(request.keys) }
        return result
    }

    /// The keys of each request for what the open list adds; those answer at once with nothing.
    private(set) var moreRequests: [String] = []

    func more(_ keys: [Tap], after: DecodeResult.Word?, final: Bool, limit: Int) async throws -> [DecodeResult.Candidate] {
        moreRequests.append(keys.map(\.key).joined())
        return []
    }

    private func drop(_ id: Int) {
        guard dropsCancelled, let index = held.firstIndex(where: { $0.id == id }) else { return }
        let request = held.remove(at: index)
        request.timer.cancel()
        request.answer.resume(throwing: CancellationError())
    }

    /// Returns whether the composer sent the expected requests before the test deadline.
    @discardableResult
    func sent(_ count: Int) async -> Bool {
        guard requests.count < count else { return true }
        let id = UUID()
        return await withCheckedContinuation { reply in
            let timer = Task { [weak self, timeout] in
                do { try await Task.sleep(for: timeout) } catch { return }
                guard let self, let waiter = self.waiters.removeValue(forKey: id) else { return }
                Issue.record("Expected \(count) fake decoder requests, got \(self.requests.count)")
                waiter.reply.resume(returning: false)
            }
            waiters[id] = (count, reply, timer)
        }
    }

    func waiting(_ only: (Request) -> Bool = { _ in true }) -> Int { held.count { only($0.request) } }

    /// Answers every request waiting so far, or those `only` picks, oldest first unless
    /// `newestFirst`, and no more than `limit` of them.
    func release(newestFirst: Bool = false, limit: Int = .max, only: (Request) -> Bool = { _ in true }) {
        let picked = held.filter { only($0.request) }
        let answers = (newestFirst ? Array(picked.reversed()) : picked).prefix(limit)
        held.removeAll { item in answers.contains { $0.id == item.id } }
        for (_, request, answer, timer) in answers {
            timer.cancel()
            if fails {
                answer.resume(throwing: URLError(.notConnectedToInternet))
            } else {
                answer.resume(returning: result(for: request))
            }
        }
    }

    private func result(for request: Request) -> DecodeResult {
        if let reply { return reply(request) }
        let surfaces = surfaces ?? [request.keys.uppercased() + (request.final ? "?" : "")]
        let candidate = { (text: String) in
            DecodeResult.Candidate(surface: text, reading: self.candidateReading ?? request.keys, corrected: self.corrected.contains(text),
                                   learn: text, lastWord: nil, english: self.english.contains(text), pending: self.candidatePending)
        }
        return DecodeResult(
            preedit: request.keys, pending: pending, baseline: baseline.map(candidate),
            candidates: surfaces.map(candidate),
            autoApply: false, commit: request.commit && sendsCommit ? request.keys + "!" : nil,
            commitLearn: request.commit && sendsCommit ? request.keys + "!" : nil,
            commitLastWord: request.commit && sendsCommit ? commitLastWord : nil, textGap: nil,
            stripBaseline: nil, finalReading: finalReading,
            front: request.final ? [] : fronts.enumerated().filter { $1.keys < request.keys.count }.map { index, front in
                .init(surface: front.surface, keys: front.keys, learn: front.surface, picked: index > 0, lastWord: nil)
            }, completion: completion, extraCompletion: extraCompletion
        )
    }

    nonisolated func learn(_ token: String, picked: Bool) {
        lessons.add(picked ? "picked \(token)" : "committed \(token)")
    }

    nonisolated func learn(reading: String, surface: String, gap: Int64) {
        lessons.add("\(reading) as \(surface), gap \(String(describing: gap))")
    }

    nonisolated func learn(sentence tokens: [String], keys: [Tap], after: DecodeResult.Word?) {
        lessons.add("sentence \(tokens.joined(separator: " + ")) of \(keys.map(\.key).joined())")
    }
}

@MainActor
private func type(_ keys: String, into composer: Composer) {
    for key in keys {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
}

/// Releases the waiting answers and returns once the composer has taken in every one of them,
/// whether it kept or dropped it.
@MainActor
private func answer(
    _ fake: FakeDecoder, to composer: Composer, newestFirst: Bool = false, limit: Int = .max,
    only: @escaping (FakeDecoder.Request) -> Bool = { _ in true }
) async {
    let count = min(fake.waiting(only), limit)
    guard count > 0 else { return }
    var taken = 0
    await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
        composer.onChange = {
            taken += 1
            if taken == count {
                composer.onChange = {}
                done.resume()
            }
        }
        fake.release(newestFirst: newestFirst, limit: limit, only: only)
    }
}

@MainActor
@Test func enterInsertsTheCommitTextTheAnswerAlreadyCarries() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("ka", into: composer)
    await fake.sent(2)
    await answer(fake, to: composer)
    #expect(await composer.commit() == "ka!")
    #expect(!fake.requests.contains { $0.final })
}

@MainActor
@Test func settledEnterRecordsThePickWithoutApplyingIt() async {
    let client = FakeDecoder()
    client.surfaces = ["棚"]
    client.candidateReading = "たな"
    client.finalReading = .init(reading: "たんな", tailCompletion: false, rivalGap: nil)
    let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
    type("tana", into: composer)
    await answerAll(client, composer)

    let pick = await composer.settledEnter()
    #expect(composer.markedText == "棚")
    #expect(composer.markedReading == "たな")
    #expect(composer.isComposing)
    #expect(client.lessons.all.isEmpty)
    #expect(pick.reading == "たんな")
    #expect(await composer.commit() == pick.text)
    #expect(client.lessons.all == ["committed tana!"])
}

@MainActor
@Test func settledEnterPreservesTheLastWordWhenTheNextCompositionIsErased() async {
    let word = DecodeResult.Word(reading: "たな", surface: "tana!")
    for probe in [false, true] {
        let fake = FakeDecoder()
        fake.commitLastWord = word
        var host = ""
        let composer = Composer(client: fake, table: bundledTable, textBefore: { host })
        type("tana", into: composer)
        await answerAll(fake, composer)
        host += await composer.commit()

        type("ka", into: composer)
        await answerAll(fake, composer)
        if probe { _ = await composer.settledEnter() }
        composer.backspace()
        #expect(!composer.isComposing)
        type("h", into: composer)
        await answerAll(fake, composer)
        #expect(fake.requestContexts.last == .some(word))
    }
}

@MainActor
@Test func enterTakesTheRequestOnItsWayWhenItAnswersFirst() async {
    let fake = FakeDecoder()
    fake.dropsCancelled = true
    let composer = Composer(client: fake, table: bundledTable)
    type("ka", into: composer)
    await fake.sent(2)
    let commit = Task { await composer.commit() }
    await fake.sent(3)
    #expect(fake.requests.last == .init(keys: "ka", final: true, commit: false))
    fake.release { $0 == .init(keys: "ka", final: false, commit: true) }
    #expect(await commit.value == "ka!")
    #expect(fake.requests.count == 3)
}

@MainActor
@Test func enterTakesTheFinalPickWhenItComesBeforeTheRequestOnItsWay() async {
    let fake = FakeDecoder()
    fake.dropsCancelled = true
    let composer = Composer(client: fake, table: bundledTable)
    type("ka", into: composer)
    await fake.sent(2)
    let commit = Task { await composer.commit() }
    await fake.sent(3)
    fake.release { $0.final }
    #expect(await commit.value == "KA?")
    #expect(fake.requests.count == 3)
}

@MainActor
@Test func enterCancelsTheRequestsForFewerKeysAndSendsNoMore() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("kanji", into: composer)
    await fake.sent(3)
    let commit = Task { await composer.commit() }
    await fake.sent(4)
    #expect(fake.requests.last == .init(keys: "kanji", final: true, commit: false))
    await answer(fake, to: composer) { !$0.final }
    #expect(fake.cancelled.sorted() == ["k", "ka", "kan"])
    fake.release()
    #expect(await commit.value == "KANJI?")
    #expect(fake.requests.count == 4)
}

@MainActor
@Test func aKeyIsSentWithoutWaitingForTheAnswerBeforeIt() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("kan", into: composer)
    await fake.sent(3)
    #expect(fake.requests.map(\.keys) == ["k", "ka", "kan"])
    #expect(fake.requests.allSatisfy { $0.commit && !$0.final })
    await answer(fake, to: composer)
    #expect(composer.candidates.map(\.surface) == ["KAN"])
}

@MainActor
@Test func anAnswerForKeysThatChangedIsDropped() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("t", into: composer)
    await fake.sent(1)
    composer.backspace()
    type("s", into: composer)
    await fake.sent(2)
    await answer(fake, to: composer, newestFirst: true)
    #expect(composer.candidates.map(\.surface) == ["S"])
}

@MainActor
@Test func aRequestForKeysThatChangedMakesRoomForTheNewKeys() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("kan", into: composer)
    await fake.sent(3)
    composer.backspace()
    type("a", into: composer)
    await fake.sent(4)
    #expect(fake.requests.last?.keys == "kaa")
    await answer(fake, to: composer)
    #expect(composer.candidates.map(\.surface) == ["KAA"])
}

// On the keyboard the second "k" converts after 蚊 and the first after nothing, so the late
// answer to the first must not stand for the second though their keys are the same.
@MainActor
@Test func anAnswerToTheCompositionBeforeIsNotTakenByTheNext() async throws {
    let fake = FakeDecoder()
    fake.surfaces = ["蚊"]
    let composer = Composer(client: fake, table: bundledTable)
    type("ka", into: composer)
    await fake.sent(2)
    await answer(fake, to: composer) { $0.keys == "ka" }
    composer.nextCandidate()
    var committed: [String] = []
    composer.type(Tap(key: "k", x: 0, y: 0)) { committed.append($0) }
    #expect(committed == ["蚊"])
    await fake.sent(3)
    fake.surfaces = ["前の候補"]
    await answer(fake, to: composer, limit: 1)
    #expect(fake.cancelled == ["k"])
    try #require(composer.current == nil)
    fake.surfaces = ["次の候補"]
    await answer(fake, to: composer)
    #expect(composer.candidates.map(\.surface) == ["次の候補"])
}

@MainActor
@Test func anAnswerToKeysBackspacedAwayIsNotTakenByTheSameKeysTypedAgain() async throws {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("t", into: composer)
    await fake.sent(1)
    composer.backspace()
    #expect(!composer.isComposing)
    fake.surfaces = ["前の候補"]
    type("t", into: composer)
    await answer(fake, to: composer, limit: 1)
    try #require(composer.current == nil)
    await fake.sent(2)
    fake.surfaces = ["次の候補"]
    await answer(fake, to: composer)
    #expect(composer.candidates.map(\.surface) == ["次の候補"])
}

@MainActor
@Test func enterAsksForTheFinalPickWhenTheDecoderSendsNoCommitText() async {
    let fake = FakeDecoder()
    fake.sendsCommit = false
    let composer = Composer(client: fake, table: bundledTable)
    type("ka", into: composer)
    await fake.sent(2)
    await answer(fake, to: composer)
    let commit = Task { await composer.commit() }
    await fake.sent(3)
    fake.release()
    #expect(await commit.value == "KA?")
    #expect(fake.requests.last == .init(keys: "ka", final: true, commit: false))
}

@MainActor
@Test func withoutTheDecoderTheKeysCommitAsKana() async {
    let fake = FakeDecoder()
    fake.fails = true
    let composer = Composer(client: fake, table: bundledTable)
    type("ka", into: composer)
    await fake.sent(2)
    await answer(fake, to: composer)
    #expect(composer.error != nil)
    #expect(composer.candidates.isEmpty)
    #expect(composer.markedText == "か")
    let commit = Task { await composer.commit() }
    await fake.sent(3)
    fake.release()
    #expect(await commit.value == "か")
}

@MainActor
@Test func prewarmSendsARequestWithoutKeys() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    composer.prewarm()
    await fake.sent(1)
    #expect(fake.requests == [.init(keys: "", final: false, commit: false)])
    fake.release()
}

@MainActor
@Test func aKanaHeldByBackspaceComesBackFromTheKeysWhenTheyContinueIt() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("kitto", into: composer)
    composer.backspace()
    #expect(composer.markedText == "きっ")
    #expect(composer.candidates.isEmpty)
    type("te", into: composer)
    #expect(composer.markedText == "きって")
    await fake.sent(3)
    await answer(fake, to: composer)
    await fake.sent(4)
    #expect(fake.requests.last?.keys == "kitte")
    fake.release()
}

@MainActor
@Test func aKanaHeldByBackspaceStaysInFrontWhenTheNextKeyDoesNotContinueIt() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("kitte", into: composer)
    composer.backspace()
    type("e", into: composer)
    #expect(composer.markedText == "きっえ")
    await fake.sent(4)
    #expect(fake.requests.last?.keys == "e")
    await answer(fake, to: composer)
    #expect(composer.choices.map(\.text) == ["きっE", "きっえ", "キッエ"])
    #expect(await composer.commit() == "きっe!")
}

@MainActor
@Test func enterAfterABackspaceToAHeldKanaDoesNotAskTheDecoder() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("kanka", into: composer)
    composer.backspace()
    #expect(await composer.commit() == "かん")
    #expect(!fake.requests.contains { $0.final })
    await fake.sent(3)
    await answer(fake, to: composer)
}

@MainActor
@Test func backspaceRemovesTheKanaInFrontOfTheKeysOneAtATime() async {
    let composer = Composer(client: nil, table: bundledTable)
    type("kitte", into: composer)
    composer.backspace()
    type("e", into: composer)
    for left in ["きっ", "き", ""] {
        composer.backspace()
        #expect(composer.markedText == left)
    }
    #expect(!composer.isComposing)
}

@MainActor
@Test func aLocalCandidateCanBeChosenBeforeTheDecoderAnswers() async {
    let fake = FakeDecoder()
    let composer = Composer(client: fake, table: bundledTable)
    type("ka", into: composer)
    await fake.sent(2)
    await answer(fake, to: composer)
    type("n", into: composer)
    #expect(composer.choices.map(\.enabled) == [false, true, true, true, true])
    composer.nextCandidate()
    #expect(composer.selected == -1)
    #expect(composer.choose(0) == nil)
    #expect(composer.choose(2) == "カン")
    await fake.sent(3)
    await answer(fake, to: composer)
}

@MainActor
@Test func leavesOutLocalCandidatesTheDecoderGave() async {
    let fake = FakeDecoder()
    fake.surfaces = ["漢字", "かんじ"]
    let composer = Composer(client: fake, table: bundledTable)
    type("kanji", into: composer)
    await fake.sent(3)
    await answer(fake, to: composer)
    await fake.sent(4)
    await answer(fake, to: composer)
    #expect(composer.choices.map(\.text) == ["漢字", "かんじ", "カンジ", "ｋａｎｊｉ", "kanji"])
}

@MainActor
@Test func anEnglishCandidateGoesInWithoutThePendingKeys() async {
    let fake = FakeDecoder()
    fake.surfaces = ["ぞお", "zoom"]
    fake.english = ["zoom"]
    fake.pending = "m"
    let composer = Composer(client: fake, table: bundledTable)
    type("zoom", into: composer)
    await fake.sent(3)
    await answer(fake, to: composer)
    await fake.sent(4)
    await answer(fake, to: composer)
    #expect(Array(composer.choices.map(\.text).prefix(2)) == ["ぞおm", "zoom"])
    #expect(composer.choose(1) == "zoom")
}

@MainActor
private func frontsFake() async -> (FakeDecoder, Composer) {
    let fake = FakeDecoder()
    fake.surfaces = ["今日は雨", "今日は飴"]
    fake.fronts = [("今日は", 6)]
    let composer = Composer(client: fake, table: bundledTable)
    type("kyouhaame", into: composer)
    await answerAll(fake, composer)
    return (fake, composer)
}

/// Answers until the composer has a reading of every key; each answer sends the next keys.
@MainActor
private func answerAll(_ fake: FakeDecoder, _ composer: Composer) async {
    while composer.current == nil {
        if fake.waiting() == 0, !(await fake.sent(fake.requests.count + 1)) { return }
        await answer(fake, to: composer)
    }
}

@MainActor
@Test func settledEnterPreservesFrontPartsForSentenceLearning() async throws {
    func run(probe: Bool) async throws -> (text: String, lessons: [String]) {
        let (fake, composer) = await frontsFake()
        let front = try #require(composer.choices.firstIndex { $0.isFront })
        let inserted = try #require(composer.choose(front))
        await answerAll(fake, composer)
        let strip = composer.choices
        let field = composer.markedText
        let preview = probe ? await composer.settledEnter().text : nil
        #expect(composer.choices == strip)
        #expect(composer.markedText == field)
        #expect(fake.lessons.all.isEmpty)
        let rest = await composer.commit()
        if let preview { #expect(preview == rest) }
        return (inserted + rest, fake.lessons.all)
    }

    let control = try await run(probe: false)
    let probed = try await run(probe: true)
    #expect(probed.text == control.text)
    #expect(probed.lessons == control.lessons)
    #expect(control.lessons == ["sentence 今日は + ame! of kyouhaame"])
}

@MainActor
@Test func theStripKeepsItsFrontPartsWhileTheNextKeyIsDecoded() async {
    let (fake, composer) = await frontsFake()
    let shown = composer.choices.map(\.text)
    #expect(Array(shown.prefix(3)) == ["今日は雨", "今日は", "今日は飴"])
    type("g", into: composer)
    #expect(Array(composer.choices.map(\.text).prefix(3)) == Array(shown.prefix(3)))
    // A part of the reading before the key cannot go in until the key is read too.
    #expect(composer.choices[1].isFront && !composer.choices[1].enabled)
    #expect(composer.choose(1) == nil)
    #expect(composer.keys.count == 10)
    await answerAll(fake, composer)
    #expect(composer.choices[1].isFront && composer.choices[1].enabled)
}

@MainActor
@Test func aCommitLetGoOfBeforeItsAnswerLearnsOnlyWhatTheFieldHolds() async {
    let (fake, composer) = await frontsFake()
    fake.dropsCancelled = true
    let sent = fake.requests.count
    #expect(composer.choose(1) == "今日は")
    await fake.sent(sent + 1)
    let commit = Task { await composer.commit() }
    await fake.sent(sent + 2)
    // The keyboard goes, leaving the keys after the part in the field as kana.
    composer.abandon()
    fake.release()
    _ = await commit.value
    #expect(fake.lessons.all == ["committed 今日は"])
}

@MainActor
@Test func aCommitLetGoOfBeforeItsAnswerStrengthensNothing() async {
    let fake = FakeDecoder()
    fake.dropsCancelled = true
    let composer = Composer(client: fake, table: bundledTable)
    type("ka", into: composer)
    await fake.sent(2)
    let commit = Task { await composer.commit() }
    await fake.sent(3)
    composer.abandon()
    fake.release()
    _ = await commit.value
    #expect(fake.lessons.all.isEmpty)
}

@MainActor
@Test func liveConversionUsesTheStripAndHonorsSelectionAcrossShortEventSchedules() async {
    enum Event: CaseIterable {
        case a, n, oldest, newest, backspace, space, pick, list
    }

    // Enter consumes state, so replay each short event schedule and press it at the end.
    // Three key events fit in the composer's in-flight window, even if no answer is released.
    var schedules: [[Event]] = [[]]
    for _ in 0..<4 {
        schedules = schedules.flatMap { schedule in Event.allCases.map { schedule + [$0] } }
    }
    schedules.removeAll { $0.allSatisfy { $0 == .a || $0 == .n } }
    var checked = 0
    for schedule in schedules {
        let client = FakeDecoder()
        let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
        var open = false
        for event in schedule {
            switch event {
            case .a, .n:
                let count = client.requests.count
                type(event == .a ? "a" : "n", into: composer)
                let typed = composer.keys.map(\.key).joined()
                if composer.current == nil && client.waiting({ $0.keys == typed }) == 0 {
                    await client.sent(count + 1)
                }
            case .oldest, .newest:
                await answer(client, to: composer, newestFirst: event == .newest, limit: 1)
            case .backspace:
                composer.backspace()
            case .space:
                composer.nextCandidate()
            case .pick:
                if let at = composer.choices.firstIndex(where: { $0.enabled && $0.source == .decoded(0) }) {
                    _ = composer.choose(at)
                }
            case .list:
                open.toggle()
                composer.setListOpen(open)
            }
        }
        if composer.isComposing, composer.current != nil {
            let selected = composer.selected
            let displayed = composer.markedText
            let visible = composer.choices[max(selected, 0)].text
            let commit = selected >= 0 || composer.keys.count <= 2 ? visible : composer.current?.commit
            #expect(displayed == visible, "\(schedule)")
            #expect(await composer.commit() == commit, "\(schedule)")
            checked += 1
        }
        await answer(client, to: composer)
        await answer(client, to: composer)
    }
    #expect(checked > 50)
}

@MainActor
@Test func liveConversionKeepsTheShownPrefixAndDropsStaleAnswers() async {
    let client = FakeDecoder()
    client.surfaces = ["蚊"]
    client.candidateReading = "か"
    let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
    type("k", into: composer)
    await client.sent(1)
    type("a", into: composer)
    await client.sent(2)
    let beforeAnswer = composer.markedText
    await answer(client, to: composer, limit: 1)
    #expect(composer.markedText == beforeAnswer)

    await answer(client, to: composer)
    let converted = composer.markedText
    type("n", into: composer)
    #expect(composer.markedText == converted + "n")
    await client.sent(3)

    // Backspace must publish the cached answer without waiting for the now-obsolete request.
    var shown = composer.markedText
    composer.onChange = { shown = composer.markedText }
    composer.backspace()
    #expect(shown == converted)
    type("i", into: composer)
    await client.sent(4)
    await answer(client, to: composer, newestFirst: true, limit: 1)
    let newer = composer.markedText
    await answer(client, to: composer)
    #expect(composer.markedText == newer)
    let final = composer.current?.commit
    #expect(await composer.commit() == final)
}

@MainActor
@Test func liveConversionDoesNotChangeFrontPicksOrDecodeRequests() async throws {
    var requests: [[FakeDecoder.Request]] = []
    var lessons: [[String]] = []
    for live in [false, true] {
        let client = FakeDecoder()
        client.fronts = [("前", 2)]
        let composer = Composer(client: client, table: bundledTable, liveConversion: { live })
        type("kanan", into: composer)
        await answerAll(client, composer)
        composer.setListOpen(true)
        let front = try #require(composer.choices.firstIndex { $0.isFront && $0.enabled })
        #expect(composer.choose(front) == "前")
        #expect(composer.keys.map(\.key) == ["n", "a", "n"])
        await answerAll(client, composer)
        if live { #expect(composer.markedText == composer.choices.first?.text) }
        #expect(await composer.commit() == "nan!")
        #expect(client.requests.count == 5)
        requests.append(client.requests)
        lessons.append(client.lessons.all)
    }
    #expect(requests[0] == requests[1])
    #expect(lessons[0] == lessons[1])
}


@MainActor
@Test func liveConversionUsesEvidenceBeforeCompletingPendingKeys() async {
    for body in ["ka", "amega", "kyouha"] {
        for suffix in ["s", "sh", "y", "n"] {
            for margin: Int64 in [0, 3_000, 8_000] {
                for gap in [nil, margin - 1, margin, margin + 1] {
                    for completion in [false, true] {
                        let keys = body + suffix
                        let client = FakeDecoder()
                        client.pending = suffix
                        client.surfaces = ["部分"]
                        client.finalReading = .init(reading: "確定", tailCompletion: completion, rivalGap: gap)
                        let composer = Composer(
                            client: client, table: bundledTable, liveConversion: { true }, tailCompletionMargin: margin
                        )
                        type(keys, into: composer)
                        await client.sent(min(keys.count, 3))
                        for _ in keys { await answer(client, to: composer) }
                        #expect(composer.current != nil)
                        let shown = composer.markedText
                        let wouldKeep = completion && suffix != "n" && (gap.map { $0 < margin } ?? true)
                        let entered = await composer.commit()
                        #expect(entered == (wouldKeep ? shown : keys + "!"), "\(keys), \(margin), \(String(describing: gap))")
                        if wouldKeep {
                            #expect(entered.hasSuffix(suffix), "\(keys)")
                            #expect(client.lessons.all.isEmpty)
                        } else {
                            #expect(client.lessons.all == ["committed " + keys + "!"])
                        }
                    }
                }
            }
        }
    }
}

@MainActor
@Test func liveConversionPendingEnterWaitsForTheMatchingPreview() async {
    let client = FakeDecoder()
    client.pending = "sh"
    client.surfaces = ["部分"]
    client.finalReading = .init(reading: "確定", tailCompletion: true, rivalGap: 2_999)
    let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
    type("kash", into: composer)
    await client.sent(3)
    let commit = Task { await composer.commit() }
    // Fill the window before the fourth key is requested. A commit uses one combined request.
    while !composer.committing { await Task.yield() }
    await client.sent(4)
    #expect(client.requests.last == .init(keys: "kash", final: false, commit: true))
    client.release { $0.keys == "kash" }
    #expect(await commit.value == "部分sh")
    #expect(client.lessons.all.isEmpty)
    await answer(client, to: composer)
}


@MainActor
@Test func liveConversionMovesTheBaselineToSecondOnlyWhenACorrectionLeads() async throws {
    for live in [false, true] {
        for leadingCorrection in [false, true] {
            for otherCorrections in 1...4 {
                let client = FakeDecoder()
                let lead = "先頭"
                let baseline = "打鍵"
                let corrections = (0..<otherCorrections).map { "訂正" + String($0) }
                let surfaces = [lead] + corrections + [baseline]
                client.surfaces = surfaces
                client.baseline = leadingCorrection ? baseline : lead
                client.corrected = Set(corrections + (leadingCorrection ? [lead] : []))
                let composer = Composer(client: client, table: bundledTable, liveConversion: { live })
                type("kana", into: composer)
                await client.sent(3)
                for _ in 0..<4 { await answer(client, to: composer) }
                let offered = composer.choices.map(\.text).filter { surfaces.contains($0) }
                #expect(offered == (live && leadingCorrection ? [lead, baseline] + corrections : surfaces))
                if live && leadingCorrection {
                    let second = try #require(composer.choices.dropFirst().first)
                    #expect(second.text == baseline)
                    #expect(composer.choose(1) == baseline)
                    #expect(client.lessons.all == ["picked " + baseline])
                }
            }
        }
    }
}

@MainActor
@Test func previewCommitParameterOnlyAppliesToSettledLiveInputWithNoPendingKeys() async {
    for keys in ["kana", "kan", "kash"] {
        for live in [false, true] {
            for preview in [false, true] {
                let client = FakeDecoder()
                let composer = Composer(
                    client: client, table: bundledTable, liveConversion: { live }, commitSettledPreview: preview
                )
                type(keys, into: composer)
                await client.sent(3)
                for _ in keys { await answer(client, to: composer) }
                let shown = composer.markedText
                let entered = await composer.commit()
                #expect(entered == (keys == "kana" && live && preview ? shown : keys + "!"))
            }
        }
    }
}

@MainActor
@Test func liveConversionRecomposesThePendingTailAcrossAnswers() async {
    for body in ["", "oha", "kika", "yamatta", "kit"] {
        for tail in ["k", "y", "n", "sh"] {
            let settled = bundledTable.compose(body + tail, final: false)
            guard settled.pending == tail else { continue }
            for fresh in ["a", "o", "itha", "kya", "Ai", "1ka"] {
                for releaseOlder in [false, true] {
                    let client = FakeDecoder()
                    client.pending = tail
                    let kana = settled.chunks.map(\.text).joined()
                    // A decoded word that includes a waiting n need not contain a separable ん.
                    let stem = tail == "n" || kana.isEmpty ? kana : "変換"
                    client.surfaces = [tail == "n" ? "確定語" : stem]
                    client.candidateReading = kana
                    if tail == "n" { client.candidatePending = "" }
                    let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
                    type(body + tail, into: composer)
                    await answerAll(client, composer)

                    let answered = client.requests.count
                    var added = ""
                    for key in fresh {
                        added.append(key)
                        type(String(key), into: composer)
                        let suffix = bundledTable.compose(tail + added, final: false).display
                        let expected = stem + waitingReading(body + tail + added, composed: suffix)
                        #expect(composer.markedText == expected, "\(body + tail) + \(added)")
                        if releaseOlder, added.count == 2 {
                            await client.sent(answered + 1)
                            await answer(client, to: composer) { $0.keys == body + tail + added.dropLast() }
                            #expect(composer.markedText == expected, "late reply for \(body + tail + added.dropLast())")
                        }
                    }
                    await answerAll(client, composer)
                }
            }
        }
    }
}

@MainActor
@Test(arguments: [
    ("k", "a", "", "k", false, "か"), ("ohay", "o", "おは", "y", false, "おはよ"),
    ("kikan", "a", "期間", "n", false, "きかな"), ("k", "a", "K", "k", true, "か"),
    ("kaWi-", "f", "蚊Wi-", "", false, "蚊Wi-f")
])
func liveConversionJoinsAtThePendingBoundary(
    keys: String, next: String, surface: String, pending: String, english: Bool, expected: String
) async {
    let client = FakeDecoder()
    client.surfaces = [surface]
    client.candidateReading = bundledTable.compose(keys, final: false).chunks.map(\.text).joined()
    client.pending = pending
    if pending == "n" { client.candidatePending = "" }
    if english { client.english = [surface] }
    let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
    type(keys, into: composer)
    await answerAll(client, composer)
    type(next, into: composer)
    #expect(composer.markedText == expected)
    await answerAll(client, composer)
}

@MainActor
@Test func liveConversionSpacesThroughVisibleCellsInOrder() async {
    for count in 2...6 {
        for correction in [false, true] {
            for completions in [false, true] {
                let client = spaceOrderDecoder(count: count, correction: correction, completions: completions)
                let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
                type("kat", into: composer)
                await answerAll(client, composer)
                if completions { #expect(composer.choices.contains { $0.source == .extraCompletion }) }
                let visible = composer.choices.indices.filter { composer.choices[$0].enabled && !composer.choices[$0].isFront }
                var highlighted: [Int] = []
                for _ in visible {
                    composer.nextCandidate()
                    highlighted.append(composer.selected)
                }
                #expect(highlighted == visible, "\(count), correction=\(correction), completions=\(completions)")
            }
        }
    }
}

@MainActor
@Test func withoutLiveConversionSpaceStillPassesOverTheSecondCompletion() async throws {
    let client = spaceOrderDecoder(count: 4, correction: false, completions: true)
    let composer = Composer(client: client, table: bundledTable)
    type("kat", into: composer)
    await answerAll(client, composer)
    let extra = try #require(composer.choices.firstIndex { $0.source == .extraCompletion })
    let visible = composer.choices.indices.filter { composer.choices[$0].enabled && !composer.choices[$0].isFront }
    var highlighted: [Int] = []
    for _ in visible.dropLast() {
        composer.nextCandidate()
        highlighted.append(composer.selected)
    }
    #expect(highlighted == visible.filter { $0 != extra })
}

@MainActor
private func spaceOrderDecoder(count: Int, correction: Bool, completions: Bool) -> FakeDecoder {
    let client = FakeDecoder()
    let texts = (0..<count).map { "候補\($0)" } + ["原文"]
    client.surfaces = texts
    client.corrected = correction ? Set(texts.dropLast()) : []
    client.baseline = correction ? texts.last : texts.first
    if completions {
        client.completion = .init(surface: "肩", reading: "かた", corrected: false, learn: nil, lastWord: nil, pending: "")
        client.extraCompletion = .init(surface: "糧", reading: "かて", corrected: false, learn: nil, lastWord: nil, pending: "")
    } else {
        client.fronts = [("前", 2)]
    }
    return client
}

@MainActor
@Test func liveConversionEnterKeepsTheVisibleTextWhenDecodesFail() async {
    for live in [false, true] {
        for suffix in ["na", "sh"] {
            let client = FakeDecoder()
            client.surfaces = ["蚊"]
            client.candidateReading = "か"
            client.dropsCancelled = true
            let composer = Composer(client: client, table: bundledTable, liveConversion: { live })
            type("ka", into: composer)
            await answerAll(client, composer)
            let start = client.requests.count
            type(suffix, into: composer)
            await client.sent(start + suffix.count)
            let shown = composer.markedText

            client.fails = true
            let enter = Task { await composer.commit() }
            while !composer.committing { await Task.yield() }
            let last = start + suffix.count
            if live && suffix == "sh" {
                client.release()
            }
            await client.sent(last + 1)
            client.release()
            await client.sent(last + 2)
            client.release()

            let entered = await enter.value
            let kana = bundledTable.compose("ka" + suffix, final: true).display
            #expect(entered == (live ? shown : kana))
            #expect(!composer.isComposing)
            #expect(composer.error == nil)
            #expect(client.lessons.all.isEmpty)
        }
    }
}

private func spellingReply(_ keys: String, english: Bool = false) -> DecodeResult {
    let partial = bundledTable.compose(keys, final: false)
    let readsN = partial.pending == "n"
    let reading = bundledTable.compose(keys, final: readsN).chunks.map(\.text).joined()
    let surface = reading.applyingTransform(.hiraganaToKatakana, reverse: false) ?? reading
    let lead = DecodeResult.Candidate(
        surface: english ? keys : surface, reading: english ? keys : reading, corrected: false,
        learn: nil, lastWord: nil, english: english, pending: readsN ? "" : nil
    )
    return DecodeResult(
        preedit: partial.display, pending: partial.pending, baseline: nil, candidates: [lead], autoApply: false,
        commit: nil, commitLearn: nil, commitLastWord: nil, textGap: nil
    )
}

@MainActor
@Test(arguments: [0, 1, 2])
func liveConversionKeepsTheAnsweredHeadWhenNIsPending(delay: Int) async throws {
    var presses = 0
    var rewrites = 0
    var affected = 0
    for start in ["kyouha", "kinoukara", "watashiha", "kika", "hontouni"] {
        for phrase in ["nihongonohanashi", "nanikawakaranaidesu", "minnanitotanoshinde"] {
            for end in ["imasu", "kudasai", "ne"] {
                let input = start + phrase + end
                let client = FakeDecoder()
                client.reply = { spellingReply($0.keys) }
                let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
                var head = ""
                var previousPending = ""
                var typed = ""
                var sentenceRewrites = 0
                for (offset, key) in input.enumerated() {
                    let settled = composer.markedText
                    let settlesN = composer.current?.pending == "n"
                        && !"aiueoy".contains(key)
                    typed.append(key)
                    type(String(key), into: composer)
                    let field = composer.markedText
                    if settlesN {
                        let suffix = key == "n" ? "" : bundledTable.compose(String(key), final: false).display
                        #expect(field == settled + suffix, "\(typed)")
                    }
                    let expected = bundledTable.compose(typed, final: false).display
                    #expect(field.applyingTransform(.hiraganaToKatakana, reverse: true) == expected)
                    if previousPending == "n" {
                        presses += 1
                        if !field.hasPrefix(head) { sentenceRewrites += 1 }
                    }
                    let count = offset + 1
                    await client.sent(count)
                    if count > delay {
                        let keys = String(input.prefix(count - delay))
                        let result = spellingReply(keys)
                        previousPending = result.pending
                        if result.pending != "n" {
                            head = try #require(result.candidates.first?.surface)
                        }
                        await answer(client, to: composer, limit: 1)
                    }
                }
                await answerAll(client, composer)
                rewrites += sentenceRewrites
                if sentenceRewrites > 0 { affected += 1 }
            }
        }
    }
    print("N-HEAD delay=\(delay) presses=\(presses) rewritten=\(rewrites) sentences=45 affected=\(affected)")
    #expect(presses > 0)
    #expect(rewrites == 0)
}

@MainActor
@Test func liveConversionKeepsEveryKeyAcrossGeneratedEditsAndReplies() async throws {
    var random: UInt64 = 71
    func draw(_ bound: Int) -> Int {
        random = random &* 6364136223846793005 &+ 1442695040888963407
        return Int((random >> 32) % UInt64(bound))
    }
    var waitingChecks = 0
    var settledChecks = 0
    for seed in 0..<300 {
        let client = FakeDecoder()
        client.reply = { spellingReply($0.keys) }
        let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
        var events: [String] = []

        func checkField() throws {
            guard composer.keysCoverComposition else { return }
            let keys = composer.keys.map(\.key).joined()
            if let response = composer.current {
                settledChecks += 1
                let lead = try #require(response.candidates.first)
                let expected = waitingReading(keys, composed: lead.text(pending: response.pending))
                #expect(composer.markedText == expected, "\(seed): \(events)")
                #expect(composer.markedText == composer.choices.first?.text)
            } else {
                waitingChecks += 1
                let raw = waitingReading(keys, composed: bundledTable.compose(keys, final: false).display)
                // Keep the long vowel mark as typed; ICU transliteration expands it.
                let hiragana = String(String.UnicodeScalarView(composer.markedText.unicodeScalars.map { scalar in
                    (0x30A1...0x30F6).contains(scalar.value) ? UnicodeScalar(scalar.value - 0x60)! : scalar
                }))
                #expect(hiragana == raw, "\(seed): \(events), keys=\(keys)")
            }
        }

        // Type a burst to leave a hole in the cached prefixes, then delete past the displayed head.
        let stem = ["kanamakata", "watashihana", "hontounika"][draw(3)]
        type(stem, into: composer)
        await answerAll(client, composer)
        events.append(stem)
        type("t", into: composer)
        events.append("t")
        for _ in 0..<2 {
            composer.backspace()
            events.append("delete")
            try checkField()
        }
        #expect(composer.current == nil)

        let keys = Array("aiounkstNAT-、2")
        for _ in 0..<18 {
            switch draw(10) {
            case 0...4:
                let key = String(keys[draw(keys.count)])
                type(key, into: composer)
                events.append(key)
            case 5:
                composer.backspace()
                events.append("delete")
            case 6:
                let choices = composer.choices
                if !choices.isEmpty {
                    let index = draw(choices.count)
                    _ = composer.choose(index)
                    events.append("pick \(index)")
                }
            default:
                let newest = draw(2) == 0
                await answer(client, to: composer, newestFirst: newest, limit: 1)
                events.append(newest ? "newest reply" : "oldest reply")
            }
            await Task.yield()
            try checkField()
        }
        if composer.isComposing, composer.keysCoverComposition {
            await answerAll(client, composer)
            try checkField()
        }
        _ = composer.choices.indices.first { composer.choices[$0].enabled }.flatMap(composer.choose)
        for _ in 0..<3 { await answer(client, to: composer) }
    }
    print("KEYS waiting=\(waitingChecks) settled=\(settledChecks)")
    #expect(waitingChecks > 1_000)
    #expect(settledChecks >= 300)
}

@MainActor
@Test func liveConversionRecomposesAllKeysAfterAnEnglishLead() async {
    for stem in ["ma", "ne", "kata", "bas", "kikan"] {
        for suffix in ["i", "iko", "Ai"] {
            let client = FakeDecoder()
            client.reply = { spellingReply($0.keys, english: $0.keys == stem) }
            let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
            for key in stem {
                type(String(key), into: composer)
                await answerAll(client, composer)
            }
            #expect(composer.markedText == stem)
            var typed = stem
            for key in suffix {
                type(String(key), into: composer)
                typed.append(key)
                #expect(composer.markedText == bundledTable.compose(typed, final: false).display)
            }
            await answerAll(client, composer)
            #expect(composer.markedText == composer.choices.first?.text)
        }
    }
}

/// An unfinished doubled consonant in a short composition is still spelled with its two letters.
private func waitingReading(_ keys: String, composed: String) -> String {
    keys.count == 2 && keys.first == keys.last && (composed.hasPrefix("っ") || composed.hasPrefix("ッ"))
        ? keys : composed
}

@MainActor
@Test func shortLiveConversionPreservesCorrectionsAfterAFrontPart() async throws {
    for remainder in ["ka", "ne", "no", "de"] {
        let exact = bundledTable.compose(remainder, final: true).display
        let corrections = ["訂正一", "訂正二", "補完"]
        for action in ["enter", "space", "tap"] {
            let client = FakeDecoder()
            client.fronts = [("前", 4)]
            let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
            type("kana" + remainder, into: composer)
            await answerAll(client, composer)
            let front = try #require(composer.choices.firstIndex { $0.isFront && $0.enabled })
            let frontRequests = client.requests.count
            #expect(composer.choose(front) == "前")
            #expect(composer.keys.map(\.key).joined() == remainder)
            #expect(composer.markedText == exact)

            client.reply = { request in
                let exactChoice = DecodeResult.Candidate(surface: exact, reading: exact, corrected: false,
                                                         learn: exact, lastWord: nil)
                let alternatives = corrections.map {
                    DecodeResult.Candidate(surface: $0, reading: "べつ", corrected: true, learn: $0, lastWord: nil)
                }
                return DecodeResult(
                    preedit: exact, pending: "", baseline: exactChoice, candidates: alternatives + [exactChoice],
                    autoApply: request.final, commit: corrections[0], commitLearn: corrections[0],
                    commitLastWord: nil, textGap: nil
                )
            }
            if action == "enter" {
                await client.sent(frontRequests + 1)
                let enter = Task { await composer.commit() }
                while !composer.committing { await Task.yield() }
                client.release { $0.keys == remainder }
                #expect(await enter.value == exact)
            } else {
                await answerAll(client, composer)
                #expect(Array(composer.choices.prefix(4).map(\.text)) == [exact] + corrections)
                if action == "space" {
                    composer.nextCandidate()
                    composer.nextCandidate()
                    #expect(composer.markedText == corrections[0])
                    #expect(await composer.commit() == corrections[0])
                } else {
                    #expect(composer.choose(2) == corrections[1])
                }
            }
        }
    }
}

@MainActor
@Test func liveConversionKeepsKonbanBeforeAConsonant() async {
    let client = FakeDecoder()
    client.reply = { request in
        var reply = spellingReply(request.keys)
        if request.keys == "konban" {
            reply = DecodeResult(
                preedit: reply.preedit, pending: "n", baseline: nil,
                candidates: [.init(surface: "今晩", reading: "こんばん", corrected: false,
                                   learn: nil, lastWord: nil, pending: "")],
                autoApply: false, commit: nil, commitLearn: nil, commitLastWord: nil, textGap: nil
            )
        }
        return reply
    }
    let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
    type("konban", into: composer)
    await answerAll(client, composer)
    type("h", into: composer)
    #expect(composer.markedText == "今晩h")
    await answerAll(client, composer)
}

@MainActor
@Test func liveConversionUsesTheVisibleShortHeadBeforeTheThirdReply() async {
    let client = FakeDecoder()
    client.reply = { request in
        let reply = spellingReply(request.keys)
        let candidate: DecodeResult.Candidate
        switch request.keys {
        case "e":
            candidate = .init(surface: "得", reading: "え", corrected: false, learn: nil, lastWord: nil)
        case "eu":
            candidate = .init(surface: "会う", reading: "あう", corrected: true, learn: nil, lastWord: nil)
        default:
            return reply
        }
        let english = DecodeResult.Candidate(surface: "eu", reading: "eu", corrected: false,
                                              learn: nil, lastWord: nil, english: true)
        return DecodeResult(
            preedit: reply.preedit, pending: reply.pending, baseline: nil,
            candidates: request.keys == "eu" ? [candidate, english] : [candidate],
            autoApply: false, commit: nil, commitLearn: nil, commitLastWord: nil, textGap: nil
        )
    }
    let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
    for key in ["e", "u"] {
        type(key, into: composer)
        await answerAll(client, composer)
    }
    #expect(composer.markedText == "eu")
    type("i", into: composer)
    #expect(composer.markedText == bundledTable.compose("eui", final: false).display)
    await answerAll(client, composer)
}

@MainActor
@Test func aShortNonHeadChoiceStillCountsAsAPick() async throws {
    for (keys, reading) in [("ka", "か"), ("ne", "ね"), ("no", "の")] {
        let client = FakeDecoder()
        client.reply = { request in
            let exact = DecodeResult.Candidate(surface: reading, reading: reading, corrected: false,
                                               learn: "exact", lastWord: nil)
            let correction = DecodeResult.Candidate(surface: "訂正", reading: "べつ", corrected: true,
                                                    learn: "correction", lastWord: nil)
            return DecodeResult(
                preedit: request.keys, pending: "", baseline: exact, candidates: [correction, exact],
                autoApply: false, commit: nil, commitLearn: nil, commitLastWord: nil, textGap: nil
            )
        }
        let composer = Composer(client: client, table: bundledTable, liveConversion: { true })
        type(keys, into: composer)
        await answerAll(client, composer)
        #expect(composer.choices.first?.text == reading)
        let at = try #require(composer.choices.firstIndex { $0.source == .decoded(0) })
        #expect(composer.recordedChoice(at) == at)
        #expect(composer.choose(at) == "訂正")
        #expect(client.lessons.all == ["picked correction"])
    }
}

@MainActor
@Test(arguments: [false, true])
func aPendingNDoesNotKeepACorrectedOrEnglishHead(english: Bool) async throws {
    for stem in ["kon", "hon", "shiken"] {
        let fake = FakeDecoder()
        fake.reply = { request in
            let spelling = bundledTable.compose(request.keys, final: request.keys == stem)
            let lead = DecodeResult.Candidate(surface: "別表記", reading: spelling.display,
                                               corrected: !english, learn: nil, lastWord: nil,
                                               english: english, pending: "")
            return .init(preedit: spelling.display, pending: request.keys == stem ? "n" : "", baseline: nil,
                         candidates: request.keys == stem ? [lead] : [], autoApply: false,
                         commit: nil, commitLearn: nil, commitLastWord: nil, textGap: nil)
        }
        let composer = Composer(client: fake, table: bundledTable, liveConversion: { true })
        for key in stem {
            type(String(key), into: composer)
            await answerAll(fake, composer)
        }
        #expect(composer.markedText == "別表記")
        type("s", into: composer)
        #expect(composer.markedText == bundledTable.compose(stem + "s", final: false).display)
        await answerAll(fake, composer)
    }
}

@MainActor
@Test func aSettledSingleNCanKeepItsShownHeadWhileTheSecondKeyWaits() async {
    let fake = FakeDecoder()
    fake.reply = { request in
        let lead = DecodeResult.Candidate(surface: "撥音", reading: "ん", corrected: false,
                                           learn: nil, lastWord: nil, pending: "")
        return .init(preedit: request.keys, pending: request.keys == "n" ? "n" : "", baseline: nil,
                     candidates: request.keys == "n" ? [lead] : [], autoApply: false,
                     commit: nil, commitLearn: nil, commitLastWord: nil, textGap: nil)
    }
    let composer = Composer(client: fake, table: bundledTable, liveConversion: { true })
    type("n", into: composer)
    await answerAll(fake, composer)
    #expect(composer.markedText == "撥音")
    type("s", into: composer)
    #expect(composer.markedText == "撥音s")
    await answerAll(fake, composer)
}

@MainActor
@Test func theThirdKeyDoesNotWaitBehindAnUnshownPendingHead() async {
    let fake = FakeDecoder()
    fake.reply = { request in
        let hidden = DecodeResult.Candidate(surface: "未表示", reading: "", corrected: false,
                                             learn: nil, lastWord: nil, pending: "ks")
        let visible = DecodeResult.Candidate(surface: "ks", reading: "ks", corrected: false,
                                              learn: nil, lastWord: nil, english: true)
        return .init(preedit: request.keys, pending: request.keys == "ks" ? "ks" : "", baseline: nil,
                     candidates: request.keys == "ks" ? [hidden, visible] : [], autoApply: false,
                     commit: nil, commitLearn: nil, commitLastWord: nil, textGap: nil)
    }
    let composer = Composer(client: fake, table: bundledTable, liveConversion: { true })
    type("ks", into: composer)
    await answerAll(fake, composer)
    #expect(composer.markedText == "ks")
    type("a", into: composer)
    #expect(composer.markedText == bundledTable.compose("ksa", final: false).display)
    await answerAll(fake, composer)
}

@MainActor
@Test func autoSymbolCommitUsesEnterLearning() async throws {
    for body in ["kaa", "soukaa", "n", "ohay"] {
        for mark in ["、", "。", "!"] {
            var first: (String?, [String])?
            for automatic in [false, true] {
                let fake = FakeDecoder(closesTrailingSymbols: true)
                let composer = Composer(client: fake, table: bundledTable, liveConversion: { true })
                for key in body + mark {
                    type(String(key), into: composer)
                    await answerAll(fake, composer)
                }
                let next = Tap(key: "a", x: 0, y: 0)
                let committed = automatic ? await composer.commitBeforeTyping(next) : await composer.commit()
                if let first {
                    #expect(committed == first.0)
                    #expect(fake.lessons.all == first.1)
                } else {
                    first = (committed, fake.lessons.all)
                    if body == "kaa" { #expect(!fake.lessons.all.isEmpty) }
                }
            }
        }
    }
}

@MainActor
@Test func digitsAndShiftLiteralDoNotCommitAfterSymbol() async throws {
    let fake = FakeDecoder(closesTrailingSymbols: true)
    let composer = Composer(client: fake, table: bundledTable, liveConversion: { true })
    for key in "kaa、" {
        type(String(key), into: composer)
        await answerAll(fake, composer)
    }
    var shift = ShiftKey()
    shift.tapJapanese(at: 1)
    let capital = shift.japaneseKey("a", onLetters: true, committingSelection: false)
    #expect(capital == "A")
    for key in ["0", "1", "9", capital, "。", ","] {
        let tap = Tap(key: key, x: 0, y: 0)
        #expect(await composer.commitBeforeTyping(tap) == nil)
        #expect(composer.keys.map(\.key).joined() == "kaa、")
    }
    #expect(shift.state == .off)
}

@MainActor
@Test func autoSymbolCommitHonorsSpaceChoice() async throws {
    let fake = FakeDecoder(closesTrailingSymbols: true)
    fake.surfaces = ["第一、", "第二、"]
    let composer = Composer(client: fake, table: bundledTable, liveConversion: { true })
    for key in "kaa、" {
        type(String(key), into: composer)
        await answerAll(fake, composer)
    }
    composer.nextCandidate()
    composer.nextCandidate()
    #expect(composer.markedText == "第二、")
    let next = Tap(key: "a", x: 0, y: 0)
    #expect(await composer.commitBeforeTyping(next) == nil)
    var inserted: String?
    composer.type(next) { inserted = $0 }
    #expect(inserted == "第二、")
    #expect(fake.lessons.all == ["picked 第二、"])
    await answerAll(fake, composer)
}

@MainActor
@Test func autoSymbolCommitWaitsLikeEnterEvenWhenRepliesAreReordered() async throws {
    for body in ["kaa", "n", "ohay"] {
        for fails in [false, true] {
            var direct: String?
            for late in [false, true] {
                let fake = FakeDecoder(closesTrailingSymbols: true)
                let composer = Composer(client: fake, table: bundledTable, liveConversion: { true })
                for key in body.dropLast() {
                    type(String(key), into: composer)
                    await answerAll(fake, composer)
                }
                let oldCount = fake.requests.count
                type(String(body.last!), into: composer)
                type("、", into: composer)
                await fake.sent(oldCount + 2)
                let next = Tap(key: "a", x: 0, y: 0)
                if !late && !fails {
                    await answerAll(fake, composer)
                    direct = await composer.commit()
                    continue
                }
                let commit = Task { await composer.commitBeforeTyping(next) }
                let deadline = ContinuousClock.now + .seconds(1)
                while !composer.committing && .now < deadline { await Task.yield() }
                #expect(composer.committing)
                #expect(composer.keys.map(\.key).joined() == body + "、")
                #expect(fake.lessons.all.isEmpty)
                if late && body == "kaa" && !fails {
                    try await Task.sleep(for: .milliseconds(320))
                    #expect(composer.committing)
                }
                fake.fails = fails
                fake.release(newestFirst: late)
                let inserted = await commit.value
                if late { #expect(inserted == direct) } else { direct = inserted }
                if fails { #expect(fake.lessons.all.isEmpty) }
            }
        }
    }
}

@MainActor
@Test func markedEnterCarriesTheSameContextWithOrWithout3d() async throws {
    struct Continuation: Equatable {
        let prefix: String
        let field: String
        let lead: String?
        let final: String
        let keys: [Tap]
        let contexts: [DecodeResult.Word?]
        let lessons: [String]
    }
    let token = #"{"words":[["カア","かあ",1851,1851,7980]],"gap":0,"letters":false}"#
    for head in ["kaa", "n", "ohay", "soukaa"] {
        for mark in ["、", "。", "！？", "」"] {
            for tail in ["sou", "a", "hon"] {
                for keepsMark in [true, false] {
                    func replay(enabled: Bool, automatic: Bool) async throws -> Continuation {
                        let client = FakeDecoder(closesTrailingSymbols: true)
                        let lastMark = DecodeResult.Word(reading: String(mark.last!), surface: String(mark.last!))
                        var host = ""
                        let composer = Composer(client: client, table: bundledTable, liveConversion: { true },
                                                autoCommitSymbols: { enabled }, textBefore: { host })
                        client.reply = { request in
                            let spelling = spellingReply(request.keys)
                            let trailing = request.keys.hasSuffix(mark)
                            let candidate = DecodeResult.Candidate(
                                surface: spelling.preedit, reading: spelling.preedit, corrected: false,
                                learn: token, lastWord: trailing ? lastMark : nil
                            )
                            return .init(preedit: spelling.preedit, pending: spelling.pending, baseline: candidate,
                                         candidates: [candidate], autoApply: false, commit: spelling.preedit,
                                         commitLearn: token, commitLastWord: candidate.lastWord, textGap: nil,
                                         finalReading: trailing && head == "ohay"
                                            ? .init(reading: spelling.preedit, tailCompletion: true, rivalGap: 0) : nil)
                        }
                        for key in head + mark {
                            type(String(key), into: composer)
                            await answerAll(client, composer)
                        }
                        let first = Tap(key: String(tail.first!), x: 0, y: 0)
                        let prefix = try #require(automatic ? await composer.commitBeforeTyping(first) : await composer.commit())
                        host = keepsMark ? prefix : prefix + "違"
                        let before = client.requests.count
                        for key in tail {
                            type(String(key), into: composer)
                            await answerAll(client, composer)
                        }
                        let contexts = Array(client.requestContexts.dropFirst(before))
                        let keys = composer.keys
                        let field = composer.markedText
                        let lead = composer.choices.first?.text
                        let final = await composer.commit()
                        return Continuation(prefix: prefix, field: field, lead: lead, final: final, keys: keys,
                                            contexts: contexts, lessons: client.lessons.all)
                    }
                    let base = try await replay(enabled: false, automatic: false)
                    let label = "\(head)\(mark) + \(tail), host ends with mark=\(keepsMark)"
                    try #require(!base.contexts.isEmpty, "\(label)")
                    let expected = keepsMark ? DecodeResult.Word(reading: String(mark.last!), surface: String(mark.last!)) : nil
                    #expect(base.contexts.allSatisfy { $0 == expected }, "\(label)")
                    for automatic in [false, true] {
                        let actual = try await replay(enabled: true, automatic: automatic)
                        try #require(actual.contexts == base.contexts, "\(label), automatic=\(automatic)")
                        #expect(actual == base, "\(label), automatic=\(automatic)")
                    }
                }
            }
        }
    }
}

@MainActor
@Test(arguments: [false, true])
func disabledSymbolCommitPreservesGeneratedEditing(live: Bool) async throws {
    enum Event { case keys(String), erase, space, pick, enter }
    struct State: Equatable {
        let text: String
        let marked: String
        let keys: [Tap]
        let choices: [Composer.Choice]
        let selected: Int
        let composing: Bool
        let error: String?
        let requests: [FakeDecoder.Request]
        let contexts: [DecodeResult.Word?]
        let lessons: [String]
    }

    var random: UInt64 = 721
    func draw(_ count: Int) -> Int {
        random = random &* 6364136223846793005 &+ 1442695040888963407
        return Int((random >> 32) % UInt64(count))
    }
    let bursts = ["ka、a", "、a", "a、", "a、5", "a、A", "a、-", "aーka", "「sou」n", "ka。to", "3、5"]
    for seed in 0..<40 {
        var events: [Event] = [.keys(bursts[seed % bursts.count]), .space, .keys("あ、na"), .enter]
        for _ in 0..<20 {
            switch draw(9) {
            case 0...4: events.append(.keys(bursts[draw(bursts.count)]))
            case 5: events.append(.erase)
            case 6: events.append(.space)
            case 7: events.append(.pick)
            default: events.append(.enter)
            }
        }
        func replay(reference: Bool) async -> [State] {
            let client = FakeDecoder(closesTrailingSymbols: true)
            var text = ""
            let composer = Composer(client: client, table: bundledTable, liveConversion: { live },
                                    autoCommitSymbols: { !reference && !live }, textBefore: { text })
            let input = CompositionInput(showShift: { _ in }, willType: {}, didType: { _ in },
                                         didInsert: { _, inserted in text += inserted }, didFinish: {})
            var log: [State] = []
            func capture() {
                log.append(.init(text: text, marked: composer.markedText, keys: composer.keys,
                                 choices: composer.choices, selected: composer.selected, composing: composer.isComposing,
                                 error: composer.error, requests: client.requests,
                                 contexts: client.requestContexts, lessons: client.lessons.all))
            }
            func drain(newestFirst: Bool) async {
                // A marked reply can wait for a reply to its unmarked prefix.
                // Deliver both without waiting for the marked reply to reach the Composer first.
                for _ in 0..<64 {
                    client.release(newestFirst: newestFirst, limit: 1)
                    await Task.yield()
                }
            }
            for (i, event) in events.enumerated() {
                switch event {
                case .keys(let keys):
                    for key in keys {
                        let tap = Tap(key: String(key), x: 1, y: 2)
                        if reference {
                            composer.type(tap) { text += $0 }
                        } else {
                            input.typeJapanese(tap, onLetters: true, into: composer)
                            if input.committing {
                                Issue.record("Disabled 3d tried to commit before \(key) in sequence \(seed), event \(i)")
                                await drain(newestFirst: false)
                                return log
                            }
                        }
                        capture()
                    }
                case .erase: composer.backspace()
                case .space: composer.nextCandidate()
                case .pick:
                    if let index = composer.choices.indices.first(where: { composer.choices[$0].enabled }),
                       let chosen = composer.choose(index) { text += chosen }
                case .enter:
                    if composer.isComposing {
                        let commit = Task { await composer.commit() }
                        await drain(newestFirst: i.isMultiple(of: 2))
                        text += await commit.value
                    }
                }
                await drain(newestFirst: i.isMultiple(of: 2))
                capture()
            }
            return log
        }
        let base = await replay(reference: true)
        let actual = await replay(reference: false)
        #expect(actual == base, "live=\(live), sequence=\(seed)")
    }
}

@MainActor
@Test func symbolCommitReplaysContinuationsAndRecordsBothCompositions() async throws {
    enum Arrival: CaseIterable { case ready, oldest, newest, failed }
    struct Result: Equatable {
        let text: [String]
        let records: [CompositionCommit]
        let typed: [Tap]
        let lessons: [String]
        let afterTrigger: ShiftKey.State
    }

    func run(automatic: Bool, arrival: Arrival, earlyKeys: Int, armed: Bool, locked: Bool) async throws -> Result {
        let fake = FakeDecoder(closesTrailingSymbols: true)
        var host = ""
        var text: [String] = []
        var records: [CompositionCommit] = []
        var typed: [Tap] = []
        let composer = Composer(client: fake, table: bundledTable, liveConversion: { true }, textBefore: { host })
        let input = CompositionInput(showShift: { _ in }, willType: {}, didType: { typed.append($0) },
                                     didInsert: { record, inserted in
            records.append(record)
            text.append(inserted)
            host += inserted
        }, didFinish: {})

        func press(_ key: String) {
            let action = { input.typeJapanese(Tap(key: key, x: 1.25, y: 2), onLetters: true, into: composer) }
            if !input.enqueueIfCommitting(action) { action() }
        }
        func waitUntil(_ ready: () -> Bool) async throws {
            let deadline = ContinuousClock.now + .seconds(2)
            while !ready(), .now < deadline { await Task.yield() }
            try #require(ready())
        }
        func waitForCommit() async throws { try await waitUntil { !input.committing } }

        for key in ["k", "a"] {
            press(key)
            await answerAll(fake, composer)
        }
        let pre = fake.requests.count
        press("a")
        press("、")
        await fake.sent(pre + 2)
        if arrival == .ready { await answerAll(fake, composer) }
        if armed { input.shift.tapJapanese(at: 1) }
        if locked { input.shift.tapJapanese(at: 1.1) }
        let trigger = armed ? "-" : "s"
        let tail = ["o", "u", "n"]
        if automatic { press(trigger) } else { input.commit(composer, japanese: true) }
        let afterTrigger = input.shift.state
        #expect(afterTrigger == (locked ? .locked : .off))
        if arrival != .ready {
            try await waitUntil { composer.committing }
            if automatic {
                for key in tail.prefix(earlyKeys) { press(key) }
            }
            #expect(typed.map(\.key).joined() == "kaa、")
            #expect(records.isEmpty)
            fake.fails = arrival == .failed
            fake.release(newestFirst: arrival == .newest)
        }
        try await waitForCommit()
        fake.fails = false
        if !automatic { press(trigger) }
        for key in tail.dropFirst(automatic && arrival != .ready ? earlyKeys : 0) { press(key) }
        await answerAll(fake, composer)
        let expected = trigger + (locked ? "OUN" : "oun")
        #expect(composer.keys.map(\.key).joined() == expected)
        input.commit(composer, japanese: true)
        try await waitForCommit()
        for _ in 0..<4 { await answer(fake, to: composer) }

        #expect(records.map(\.end) == (automatic ? [.symbol, .enter] : [.enter, .enter]))
        #expect(records.map { $0.keys.map(\.key).joined() } == ["kaa、", expected])
        #expect(typed.map(\.key).joined() == "kaa、" + expected)
        #expect(records.allSatisfy { $0.keeping.isEmpty && $0.candidate == nil })
        return .init(text: text, records: records, typed: typed, lessons: fake.lessons.all, afterTrigger: afterTrigger)
    }

    for arrival in Arrival.allCases {
        for (armed, locked) in [(false, false), (true, false), (true, true)] {
            let enter = try await run(automatic: false, arrival: arrival, earlyKeys: 0, armed: armed, locked: locked)
            for earlyKeys in arrival == .ready ? [0] : Array(0...3) {
                let automatic = try await run(automatic: true, arrival: arrival, earlyKeys: earlyKeys, armed: armed, locked: locked)
                #expect(automatic.text == enter.text)
                #expect(automatic.records.map(\.keys) == enter.records.map(\.keys))
                #expect(automatic.typed == enter.typed)
                #expect(automatic.lessons == enter.lessons)
                #expect(automatic.afterTrigger == enter.afterTrigger)
            }
        }
    }
}

@MainActor
private func waitForTestEvent(_ ready: () -> Bool) async throws {
    let deadline = ContinuousClock.now + .seconds(2)
    while !ready(), .now < deadline { await Task.yield() }
    try #require(ready())
}

@MainActor
@Test func abandonedEnterDoesNotLearnBeforeItsTaskStarts() async throws {
    for selected in [false, true] {
        let decoder = FakeDecoder()
        let composer = Composer(client: decoder, table: bundledTable)
        var inserted: [String] = []
        let input = CompositionInput(showShift: { _ in }, willType: {}, didType: { _ in },
                                     didInsert: { _, text in inserted.append(text) }, didFinish: {})
        type("ka", into: composer)
        await decoder.sent(2)
        await answer(decoder, to: composer)
        if selected {
            composer.nextCandidate()
            try #require(composer.selected >= 0)
        }

        input.commit(composer, japanese: true)
        #expect(input.committing)
        #expect(!composer.committing)
        input.finish(composer, shownText: composer.markedText, record: { _, _ in }, reset: {})
        try await waitForTestEvent { !composer.isComposing }
        #expect(inserted.isEmpty)
        #expect(decoder.lessons.all == [])
    }
}

@MainActor
@Test func anEmptyAppearanceCanEndBeforeTheNextWordIsLearned() async throws {
    let decoder = FakeDecoder()
    let composer = Composer(client: decoder, table: bundledTable)
    var inserted: [String] = []
    let input = CompositionInput(showShift: { _ in }, willType: {}, didType: { _ in },
                                 didInsert: { _, text in inserted.append(text) }, didFinish: {})
    input.finish(composer, shownText: nil, record: { _, _ in Issue.record("Empty composition recorded") },
                 reset: { Issue.record("Empty composer replaced") })
    type("ne", into: composer)
    await decoder.sent(2)
    await answer(decoder, to: composer)
    input.commit(composer, japanese: true)
    try await waitForTestEvent { !input.committing }
    #expect(inserted == ["ne!"])
    #expect(decoder.lessons.all == ["committed ne!"])
}

@MainActor
@Test func resetNoticeWaitsForTheStripToDrawAfterQueuedEnterKeys() async throws {
    for count in 0...5 {
        for emojiIndex in 0...count {
            let decoder = FakeDecoder()
            let composer = Composer(client: decoder, table: bundledTable)
            var notice = LearningResetNotice(owed: true)
            var emojiPanelOpen = false
            var applied: [Key.Kind] = []
            var acknowledgments: [Int] = []
            var field = ""
            var committed: String?
            var keys = (0..<count).map { $0.isMultiple(of: 2) ? Key.Kind.space : .backspace }
            keys.insert(.inert, at: emojiIndex)
            func updateStrip(drawn: Bool = false) -> String? {
                let update = notice.update(ifFree: !emojiPanelOpen && !composer.isComposing, drawn: drawn)
                if update.shownNow { acknowledgments.append(applied.count) }
                return update.text
            }
            composer.onChange = { _ = updateStrip() }
            let input = CompositionInput(
                showShift: { _ in }, willType: {}, didType: { _ in },
                didInsert: { _, text in
                    committed = text
                    field.append(text)
                }, didFinish: { _ = updateStrip() }
            )
            input.typeJapanese(Tap(key: "a", x: 1, y: 2), onLetters: true, into: composer)
            input.commit(composer, japanese: true)
            try await waitForTestEvent { decoder.waiting() > 0 }
            for kind in keys {
                input.press(kind) {
                    applied.append(kind)
                    switch kind {
                    case .inert: emojiPanelOpen = true
                    case .space: field.append(" ")
                    case .backspace: input.erase(composer, before: { field }, delete: { _ = field.popLast() })
                    default: Issue.record("Unexpected key")
                    }
                }
            }
            #expect(applied.isEmpty)
            decoder.waitsForAnswer = { _ in false }
            decoder.release()
            try await waitForTestEvent { applied == keys && !input.committing }
            #expect(committed.map { !$0.isEmpty && field.hasPrefix($0) } == true)
            #expect(emojiPanelOpen)
            #expect(updateStrip(drawn: true) == nil)
            #expect(acknowledgments.isEmpty)
            #expect(notice.owed)

            emojiPanelOpen = false
            #expect(updateStrip() == LearningResetNotice.text)
            #expect(acknowledgments.isEmpty)
            #expect(updateStrip(drawn: true) == LearningResetNotice.text)
            #expect(updateStrip(drawn: true) == LearningResetNotice.text)
            #expect(acknowledgments == [keys.count])
            let dismissed = notice.dismiss()
            #expect(dismissed)
            #expect(updateStrip() == nil)
        }
    }
}

@MainActor
private final class WaitingCommitRig {
    private(set) var decoder = FakeDecoder(closesTrailingSymbols: true)
    private(set) lazy var composer = makeComposer()
    private(set) var records: [CompositionCommit] = []
    private(set) var typed: [Tap] = []
    private(set) var inserted: [String] = []
    private var host = ""
    private(set) lazy var input = CompositionInput(
        showShift: { _ in }, willType: {}, didType: { [weak self] in self?.typed.append($0) },
        didInsert: { [weak self] record, text in
            guard let self else { return }
            records.append(record)
            inserted.append(text)
            host += text
        }, didFinish: {}
    )

    private func makeComposer() -> Composer {
        Composer(client: decoder, table: bundledTable, liveConversion: { true }, textBefore: { [weak self] in self?.host })
    }

    func press(_ key: Character) {
        let tap = Tap(key: String(key), x: 1, y: 2)
        input.press(.char) { [weak self] in
            guard let self else { return }
            input.typeJapanese(tap, onLetters: true, into: composer)
        }
    }

    func prepareMark(after head: String) async throws {
        for key in head {
            press(key)
            await answerAll(decoder, composer)
        }
        press("、")
        try await waitForTestEvent { decoder.waiting { $0.keys == head + "、" } > 0 }
    }

    func endField() {
        input.finish(composer, shownText: composer.markedText, record: { record, _ in
            records.append(record)
        }, reset: {
            host = ""
            decoder = FakeDecoder(closesTrailingSymbols: true)
            composer = makeComposer()
        })
    }
}

@MainActor
@Test func chainedSymbolCommitsWaitBeforeReplayingTheNextKeys() async throws {
    for beforeTrigger in [true, false] {
        for earlyKeys in 0...3 {
            for reverse in [false, true] {
                let rig = WaitingCommitRig()
                try await rig.prepareMark(after: "a")
                if beforeTrigger { await answerAll(rig.decoder, rig.composer) }
                rig.press("b")

                var layerChanges = 0
                var feedback = 0
                rig.input.press(.layer) { layerChanges += 1 }
                rig.input.choose(0, from: rig.composer, japanese: true) { feedback += 1 }
                #expect(layerChanges == 1)
                #expect(feedback == 0)
                #expect(rig.records.isEmpty)

                let tail = Array("、cd")
                for key in tail.prefix(earlyKeys) { rig.press(key) }
                rig.decoder.release(newestFirst: reverse)
                try await waitForTestEvent { !rig.records.isEmpty }
                for key in tail.dropFirst(earlyKeys) { rig.press(key) }

                var backspaces = 0
                rig.input.press(.backspace) {
                    backspaces += 1
                    rig.composer.backspace()
                }
                try await waitForTestEvent { rig.decoder.waiting { $0.keys == "b、" } > 0 }
                #expect(rig.input.committing)
                #expect(backspaces == 0)
                #expect(rig.records.map(\.end) == [.symbol])
                #expect(rig.composer.keys.map(\.key).joined() == "b、")
                #expect(rig.typed.map(\.key).joined() == "a、b、")
                rig.decoder.release(newestFirst: reverse)
                try await waitForTestEvent { !rig.input.committing }
                for _ in 0..<4 { rig.decoder.release(); await Task.yield() }

                #expect(rig.records.map(\.end) == [.symbol, .symbol])
                #expect(rig.records.map { $0.keys.map(\.key).joined() } == ["a、", "b、"])
                #expect(rig.typed.map(\.key).joined() == "a、b、cd")
                #expect(rig.composer.keys.map(\.key).joined() == "c")
                #expect(backspaces == 1)
            }
        }
    }
}

@MainActor
@Test func endingTheFieldDropsQueuedKeysAndIgnoresItsLateSymbolCommit() async throws {
    for oldReply in 0...2 {
        for queuedCount in 0...3 {
            for reverse in [false, true] {
                let rig = WaitingCommitRig()
                try await rig.prepareMark(after: "kaa")
                rig.press("s")
                try await waitForTestEvent { rig.composer.committing }
                for key in "oun".prefix(queuedCount) { rig.press(key) }
                let old = rig.composer
                let decoder = rig.decoder
                rig.endField()
                #expect(!rig.input.committing)
                #expect(!rig.composer.isComposing)
                #expect(rig.records.map(\.end) == [.abandoned])
                #expect(rig.inserted.isEmpty)

                func finishOld() async throws {
                    decoder.release(newestFirst: reverse)
                    try await waitForTestEvent { !old.committing }
                    for _ in 0..<16 { await Task.yield() }
                }

                if oldReply == 0 { try await finishOld() }
                try await rig.prepareMark(after: "sa")
                rig.press("b")
                if oldReply == 1 {
                    try await finishOld()
                    #expect(rig.input.committing)
                    #expect(rig.inserted.isEmpty)
                }
                rig.decoder.release(newestFirst: reverse)
                try await waitForTestEvent { !rig.input.committing }
                if oldReply == 2 { try await finishOld() }
                for _ in 0..<4 { rig.decoder.release(); await Task.yield() }

                #expect(rig.records.map(\.end) == [.abandoned, .symbol])
                #expect(rig.records.map { $0.keys.map(\.key).joined() } == ["kaa、", "sa、"])
                #expect(rig.inserted == ["さ、"])
                #expect(rig.composer.keys.map(\.key).joined() == "b")
                #expect(rig.typed.map(\.key).joined() == "kaa、sa、b")
            }
        }
    }
}

@MainActor
@Test func symbolCommitFollowsSettingsWithoutRecreatingTheComposer() async {
    let client = FakeDecoder(closesTrailingSymbols: true)
    var enabled = true
    let composer = Composer(client: client, table: bundledTable, liveConversion: { true },
                            autoCommitSymbols: { enabled })
    for key in "kaa、" {
        type(String(key), into: composer)
        await answerAll(client, composer)
    }
    let next = Tap(key: "s", x: 0, y: 0)
    #expect(composer.closesComposition(before: next))
    enabled = false
    #expect(!composer.closesComposition(before: next))
    enabled = true
    #expect(composer.closesComposition(before: next))
}

@MainActor
@Test func listRepliesWaitForTheTouchAndScrollToFinish() {
    let composer = Composer(client: nil, table: bundledTable)
    type("ka", into: composer)
    composer.setListOpen(true)
    composer.setListInteracting(true)
    let shown = composer.choices

    composer.deliverListReply { type("n", into: $0) }
    composer.deliverListReply { type("a", into: $0) }
    #expect(composer.choices == shown)
    #expect(composer.choose(0) == shown.first?.text)

    composer.setListInteracting(false)
    #expect(composer.keys.map(\.key).joined() == "na")
}

@MainActor
@Test func closingTheListLetsItsWaitingReplyThrough() {
    let composer = Composer(client: nil, table: bundledTable)
    composer.setListOpen(true)
    composer.setListInteracting(true)
    var answered = false
    composer.deliverListReply { _ in answered = true }
    #expect(!answered)
    composer.setListOpen(false)
    #expect(answered)
}

@MainActor
@Test(arguments: [false, true])
func ordinaryReplyKeepsTheVisiblePickUntilTouchEnds(pickDuringTouch: Bool) async throws {
    let decoder = FakeDecoder()
    let composer = Composer(client: decoder, table: bundledTable)
    type("a", into: composer)
    try #require(await decoder.sent(1))
    composer.setListOpen(true)
    composer.setListInteracting(true)
    let shown = composer.choices
    let kana = try #require(shown.firstIndex { $0.text == "あ" })

    decoder.release()
    try await waitForTestEvent { composer.pendingListReplyCount == 1 || composer.choices != shown }
    #expect(composer.choices == shown)
    if pickDuringTouch {
        #expect(composer.choose(kana) == "あ")
        composer.setListOpen(false)
        #expect(!composer.isComposing)
        #expect(composer.current == nil)
    } else {
        composer.setListInteracting(false)
        let decoded = try #require(composer.choices.firstIndex { $0.text == "A" })
        #expect(composer.choose(decoded) == "A")
    }
}

@MainActor
@Test(arguments: [false, true])
func moreReplyKeepsTheVisibleFrontPickUntilTouchEnds(pickDuringTouch: Bool) async throws {
    let decoder = StubDecoder(candidates: ["出荷時"], fronts: [("出荷", 5)],
                              frontListOnly: ["出荷": true], more: ["出荷地"])
    let composer = Composer(client: decoder, table: bundledTable)
    type("shukkaji", into: composer)
    await readAll(composer)
    composer.setListOpen(true)
    composer.setListInteracting(true)
    let shown = composer.choices
    let front = try #require(shown.firstIndex { $0.isFront && $0.text == "出荷" })

    composer.showMore()
    try await waitForTestEvent { composer.pendingListReplyCount == 1 || composer.choices != shown }
    #expect(composer.choices == shown)
    if pickDuringTouch {
        #expect(composer.choose(front) == "出荷")
        composer.setListInteracting(false)
        #expect(composer.keys.map(\.key).joined() == "aji")
        #expect(!composer.choices.contains { $0.text == "出荷地" })
    } else {
        composer.setListInteracting(false)
        #expect(composer.choices[front].text == "出荷地")
        #expect(composer.choose(front) == "出荷地")
        #expect(composer.keys.isEmpty)
    }
}

@MainActor
@Test(arguments: [false, true], [false, true])
func heldDecodeBelongsToTheRemainingComposition(fails: Bool, closesList: Bool) async throws {
    enum Edit: CaseIterable { case sameKey, anotherKey, backspace, pick }
    let steps = Edit.allCases
    let schedules: [[Edit]] = [[]] + steps.map { [$0] } + steps.flatMap { first in steps.map { [first, $0] } }

    for edits in schedules {
        let decoder = FakeDecoder()
        decoder.surfaces = ["変換結果"]
        let composer = Composer(client: decoder, table: bundledTable)
        type("1", into: composer)
        try #require(await decoder.sent(1))
        decoder.waitsForAnswer = { _ in false }
        composer.setListOpen(true)
        composer.setListInteracting(true)
        decoder.fails = fails
        decoder.release()
        try await waitForTestEvent { composer.pendingListReplyCount == 1 }
        #expect(composer.error == nil)
        #expect(composer.candidates.isEmpty)

        // Digits are one key per backspace. Track the field's input without using the
        // Composer's request bookkeeping to decide whether the original reply still belongs.
        var input = "1"
        var ended = false
        for edit in edits {
            switch edit {
            case .sameKey:
                type("1", into: composer)
                input.append("1")
            case .anotherKey:
                type("2", into: composer)
                input.append("2")
            case .backspace:
                composer.backspace()
                _ = input.popLast()
                if input.isEmpty { ended = true }
            case .pick:
                if let candidate = composer.choices.first {
                    #expect(composer.choose(0) == candidate.text)
                    input = ""
                    ended = true
                }
            }
        }
        #expect(composer.keys.map(\.key).joined() == input)
        if closesList { composer.setListOpen(false) }
        else { composer.setListInteracting(false) }

        let belongs = !ended && input.hasPrefix("1")
        let caseText = "Edits: \(edits), failed reply: \(fails), close: \(closesList)"
        #expect((composer.error != nil) == (fails && belongs), Comment(rawValue: caseText))
        #expect(composer.candidates.map(\.surface) == (!fails && belongs ? ["変換結果"] : []),
                Comment(rawValue: caseText))
    }
}

@MainActor
@Test func aHeldSuccessForErasedKeysDoesNotClearTheRemainingError() async throws {
    let decoder = FakeDecoder()
    let composer = Composer(client: decoder, table: bundledTable)
    type("12", into: composer)
    try #require(await decoder.sent(2))
    composer.setListOpen(true)
    composer.setListInteracting(true)
    decoder.fails = true
    decoder.release { $0.keys == "1" }
    try await waitForTestEvent { composer.pendingListReplyCount == 1 }
    decoder.fails = false
    decoder.release { $0.keys == "12" }
    try await waitForTestEvent { composer.pendingListReplyCount == 2 }

    composer.backspace()
    composer.setListInteracting(false)
    #expect(composer.keys.map(\.key).joined() == "1")
    #expect(composer.error == "変換できませんでした")
    #expect(composer.candidates.isEmpty)
}

private let conversionErrorInputs: [(kana: String, failures: Int)] = {
    let kana = ["ka", "ki"].flatMap { lead in
        ["tta", "tte", "nka", "nsa"].map { lead + $0 }
    }
    return ([""] + kana).flatMap { keys in (0..<4).map { (keys, $0) } }
}()

@MainActor
@Test(arguments: [false, true], conversionErrorInputs)
func conversionErrorsEndWithTheirCompositionAcrossReplyOrders(
    closeList: Bool, input: (kana: String, failures: Int)
) async throws {
    enum Editing: CaseIterable { case keepEditing, backspace, pick, commit }
    let lengths = [1, 2, 3]
    let orders = lengths.flatMap { first in
        let rest = lengths.filter { $0 != first }
        return [[first] + rest, [first] + rest.reversed()]
    }
    let error = "変換できませんでした"
    let keys = input.kana.isEmpty ? "123" : "a23"

    for order in orders {
        for editing in Editing.allCases {
            let decoder = FakeDecoder()
            let composer = Composer(client: decoder, table: bundledTable)
            let scenario = Comment(rawValue: "Input \(input), replies \(order), \(editing), close=\(closeList)")
            if !input.kana.isEmpty {
                for key in input.kana {
                    type(String(key), into: composer)
                    await answerAll(decoder, composer)
                }
                composer.backspace()
            }
            let kept = composer.markedText
            type(keys, into: composer)
            // The vowel continues the raw keys differently from the kana left by deletion.
            if !input.kana.isEmpty {
                try #require(!kept.isEmpty, scenario)
                #expect(composer.markedText == kept + "あ23", scenario)
                try #require(composer.keys.map(\.key).joined() == keys, scenario)
            }
            try await waitForTestEvent { decoder.waiting() == lengths.count }
            decoder.waitsForAnswer = { _ in false }
            composer.setListOpen(true)
            composer.setListInteracting(true)

            decoder.fails = true
            decoder.release { $0.keys.count == order[0] }
            try await waitForTestEvent { composer.pendingListReplyCount == 1 }
            #expect(composer.error == nil, scenario)
            composer.setListInteracting(false)
            #expect(composer.error == error, scenario)
            composer.setListInteracting(true)

            for (index, length) in order.dropFirst().enumerated() {
                decoder.fails = input.failures & (1 << index) != 0
                decoder.release { $0.keys.count == length }
                try await waitForTestEvent { composer.pendingListReplyCount == index + 1 }
                #expect(composer.error == error, scenario)
            }

            switch editing {
            case .keepEditing:
                type("4", into: composer)
                #expect(composer.error == error, scenario)
                composer.backspace()
                #expect(composer.error == error, scenario)
            case .backspace:
                for remaining in [2, 1, 0] {
                    composer.backspace()
                    #expect(composer.keys.count == remaining, scenario)
                    if remaining >= order[0] { #expect(composer.error == error, scenario) }
                }
                #expect(composer.markedText == kept, scenario)
                for _ in kept where composer.isComposing {
                    composer.backspace()
                }
            case .pick:
                let index = try #require(composer.choices.firstIndex { $0.enabled })
                let shown = composer.choices[index].text
                #expect(composer.choose(index) == shown, scenario)
            case .commit:
                let entered = await composer.commit()
                #expect(!entered.isEmpty, scenario)
            }

            if editing != .keepEditing {
                #expect(!composer.isComposing, scenario)
                #expect(composer.error == nil, scenario)
            }
            if closeList { composer.setListOpen(false) }
            else { composer.setListInteracting(false) }

            if editing == .keepEditing {
                #expect(composer.isComposing, scenario)
                if order.last == lengths.last {
                    #expect(composer.error == (input.failures & 2 != 0 ? error : nil), scenario)
                }
                composer.setListOpen(false)
            } else {
                #expect(composer.error == nil, scenario)
                type("1", into: composer)
                #expect(composer.isComposing, scenario)
                #expect(composer.error == nil, scenario)
            }
        }
    }
}
