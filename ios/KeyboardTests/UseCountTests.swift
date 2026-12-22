import Foundation
import Testing
@testable import KeyboardCore
@testable import Trials

@MainActor
private final class CountedField {
    var text = ""
    var key = UseCountKey(build: "1", live: false, autoCommit: true, day: "2026-11-29")
    var date = Date(timeIntervalSince1970: 0)
    let writer: UseCountWriter
    let recorder: CollectionRecorder?
    let counting: Bool
    var decoder: (any Decoding)?
    lazy var composer = makeComposer()
    lazy var input = CompositionInput(
        showShift: { _ in }, willType: {},
        didType: { [unowned self] tap in recorder?.typed(tap.trialTap) },
        didInsert: { [unowned self] record, inserted in
            record.record(inserted, in: recorder)
            text += inserted
        }, didFinish: {},
        counts: counting ? UseCountRecorder { [unowned self] delta in
            writer.enqueue(UseCountRow(key: key, counts: delta), at: date)
        } : nil,
        recorder: recorder
    )

    init(store: UseCountStore, counting: Bool = true, recorder: CollectionRecorder? = nil,
         taskIsLive: @escaping @Sendable (Date) -> Bool = { $0.timeIntervalSince1970 == 1 }) {
        self.counting = counting
        self.recorder = recorder
        writer = UseCountWriter(store: { store }, taskIsLive: taskIsLive)
    }

    private func makeComposer() -> Composer {
        Composer(client: decoder, table: bundledTable, textBefore: { [unowned self] in text })
    }

    func type(_ keys: String, onLetters: Bool = true) {
        for key in keys {
            input.press(.char) { [unowned self] in
                input.typeJapanese(Tap(key: String(key), x: 0, y: 0), onLetters: onLetters, into: composer)
            }
        }
    }

    func erase() {
        input.clearJapaneseOneShotShift()
        if composer.isComposing, recorder?.blocksBackspace == true { return }
        recorder?.backspace(composing: composer.isComposing)
        input.erase(composer, before: { text }) { if !text.isEmpty { text.removeLast() } }
    }

    func enter() async {
        input.commit(composer, japanese: true)
        while input.committing { await Task.yield() }
    }

    func choose(_ index: Int) {
        input.choose(index, from: composer, japanese: true, feedback: {})
    }

    func finish() {
        input.finish(composer, shownText: composer.isComposing ? composer.markedText : nil, record: { _, _ in },
                     reset: { composer = makeComposer() })
    }
}

private struct CountSequence: RandomNumberGenerator {
    var state: UInt64
    mutating func next() -> UInt64 {
        state = state &* 6_364_136_223_846_793_005 &+ 1
        return state >> 32
    }
}

@MainActor
@Test func useCountRowsMatchGeneratedCompositionActions() async throws {
    let root = URL.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: root) }
    let store = UseCountStore(root: root)
    let field = CountedField(store: store)
    let first = field.key
    let second = UseCountKey(build: "1", live: false, autoCommit: false, day: "2026-11-30")
    let seed: UInt64 = 0x2026_1129
    var rng = CountSequence(state: seed)
    var expected = [first: UseCounts(), second: UseCounts()]

    for _ in 0..<96 {
        let kind = rng.next() % 12
        let word = ["ka", "kikan", "asita", "kyou"][Int(rng.next() % 4)]
        field.key = rng.next() % 2 == 0 ? first : second
        let typedRow = field.key
        field.type(word)
        expected[typedRow]?.keys += word.count

        if kind == 0 {
            field.key = typedRow == first ? second : first
            field.finish()
            expected[field.key]?.left += 1
            field.input.endAppearance()
            continue
        }
        if kind == 1 {
            while field.composer.isComposing { field.erase() }
            field.type("na")
            expected[typedRow]?.keys += 2
        } else if kind == 2 {
            field.type("q")
            field.erase()
            expected[typedRow]?.keys += 1
        }

        switch kind {
        case 3:
            field.choose(1)
        case 4, 5:
            field.composer.nextCandidate()
            if kind == 5 { field.composer.nextCandidate() }
            await field.enter()
        case 6, 7:
            field.composer.nextCandidate()
            if kind == 7 { field.composer.nextCandidate() }
            field.type("na")
            await field.enter()
            expected[typedRow]?.keys += 2
            expected[typedRow]?.commits += 1
        default:
            await field.enter()
        }
        #expect(!field.composer.isComposing)
        expected[typedRow]?.commits += 1
        if [3, 5, 7].contains(kind) { expected[typedRow]?.pickedLater += 1 }
        if [1, 2].contains(kind) { expected[typedRow]?.erasedBefore += 1 }

        switch kind {
        case 8:
            field.key = typedRow == first ? second : first
            field.text += "　"
            field.erase()
            field.erase()
            field.erase()
            expected[field.key]?.erasedAfter += 1
        case 9:
            field.input.endAppearance()
            field.erase()
        case 10:
            field.erase()
            field.erase()
            expected[typedRow]?.erasedAfter += 1
        default:
            break
        }
        field.input.endAppearance()
    }

    await field.writer.drain()
    let observed = Dictionary(uniqueKeysWithValues: store.read().map { ($0.key, $0.counts) })
    #expect(observed == expected, "Seed \(seed)")

    let files = try FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
    let columns = Set(UseCountRow.shareText([]).split(separator: "\t").map(String.init))
    #expect(columns.count == 11)
    #expect(files.count == expected.count)
    for file in files {
        let fields = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
        #expect(Set(fields.keys) == columns)
    }
}

@MainActor
@Test func useCountTaskEventsLeaveNoRows() async {
    let root = URL.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: root) }
    let store = UseCountStore(root: root)
    let field = CountedField(store: store)
    field.date = Date(timeIntervalSince1970: 1)
    field.type("ka")
    field.composer.nextCandidate()
    field.composer.nextCandidate()
    await field.enter()
    field.erase()
    field.type("na")
    field.finish()
    await field.writer.drain()
    #expect(!FileManager.default.fileExists(atPath: root.path))
}

@MainActor
@Test func useCountLaterCompletionAndFrontPartUseDisplayedPosition() async throws {
    let root = URL.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: root) }
    let store = UseCountStore(root: root)
    let field = CountedField(store: store)
    field.decoder = StubDecoder(candidates: ["ねk", "寝k"], completions: ["nek": ("寝かせ", "ねかせ")])
    field.type("nek")
    await readAll(field.composer)
    try #require(field.composer.choices.dropFirst().first?.text == "寝かせ")
    field.choose(1)
    #expect(field.text == "寝かせ")

    field.decoder = StubDecoder(candidates: ["今日は雨がフルの", "今日は雨が古野"], fronts: [("今日は", 6)])
    field.type("na")
    field.finish()
    field.type("kyouhaamegafuruno")
    await readAll(field.composer)
    try #require(field.composer.choices.dropFirst().first?.text == "今日は")
    field.choose(1)
    #expect(field.text == "寝かせ今日は")
    #expect(field.composer.isComposing)
    await field.enter()

    await field.writer.drain()
    let row = try #require(store.read().first)
    #expect(row.counts == UseCounts(commits: 3, pickedLater: 2, left: 1, keys: 22))
}

private struct ConversionSequence {
    let choiceKeys: String
    let laterRank: Int
    let enterKeys: String
    let eraseAfterEnter: Bool

    init(rng: inout CountSequence) {
        choiceKeys = ["kikansha", "kanji", "kouensuru", "shinbunshi", "asita", "kyou"][Int(rng.next() % 6)]
        laterRank = Int(rng.next() % 8)
        enterKeys = ["hon", "2hon", "tan", "yakuni", "taberu"][Int(rng.next() % 5)]
        eraseAfterEnter = rng.next() % 2 == 0
    }
}

private struct ConversionReplay: Equatable {
    struct Step: Equatable {
        let strip: [Composer.Choice]
        let field: String
    }

    var steps: [Step] = []
    var choicePositions: [Int] = []
    var erasesBefore = 0
    var erasesAfter = 0
    var counts: [UseCountRow] = []
    var log: KeyboardLog?
}

private enum ConversionSearch {
    case independent
    case reuse(choices: [Int])
}

@MainActor
private func replayConversions(
    _ sequences: [ConversionSequence],
    at root: URL,
    counting: Bool,
    collecting: Bool,
    search: ConversionSearch
) async throws -> ConversionReplay {
    let data = URL(filePath: #filePath).deletingLastPathComponent().appending(path: "../../data")
    let decoder = LocalDecoder(
        path: data.appending(path: "lexicon/mozc.tlex").path,
        english: (data.appending(path: "english/words.tew").path, data.appending(path: "english/letters-within.tng").path),
        settings: .init(rerank: false, liveConversion: false)
    )
    if case .independent = search { try await decoder.useIndependentSearchesForTesting() }

    let clock = Date(timeIntervalSince1970: 1_800_000_000)
    let session = CollectionSession(id: "generated-replay", promptID: "synthetic",
                                    expires: clock + 1, blocksBackspace: false)
    let files = CollectionFiles(root: root.appendingPathComponent("collection"))
    if collecting { try files.write(session) }
    let recorder = CollectionRecorder(files: files, layout: .init(name: "generated", version: 1), now: { clock })
    let store = UseCountStore(root: root.appendingPathComponent("counts"))
    let field = CountedField(store: store, counting: counting, recorder: recorder) {
        files.readSession()?.isLive(at: $0) == true
    }
    field.date = clock
    field.key = UseCountKey(build: "1", live: false, autoCommit: true, day: UseCountKey.day(at: clock, in: .gmt))
    field.decoder = decoder

    var replay = ConversionReplay()
    func observe() {
        replay.steps.append(.init(strip: field.composer.choices, field: field.text))
    }
    for (turn, sequence) in sequences.enumerated() {
        for key in sequence.choiceKeys + "q" {
            field.type(String(key))
            try await waitForReviewDecode(field.composer)
            observe()
        }

        let keysBeforeErase = field.composer.keys.count
        field.erase()
        try #require(field.composer.keys.count < keysBeforeErase)
        replay.erasesBefore += 1
        try await waitForReviewDecode(field.composer)
        observe()

        let strip = field.composer.choices
        let later = strip.indices.dropFirst().filter { index in
            let choice = strip[index]
            if case .decoded = choice.source {
                return choice.enabled && choice.text != strip[0].text
            }
            return false
        }
        try #require(!later.isEmpty, "No later decoder candidate for \(sequence.choiceKeys)")
        let index = switch search {
        case .independent: later[sequence.laterRank % later.count]
        case .reuse(let choices): choices[turn]
        }
        try #require(later.contains(index))
        let expectedField = field.text + strip[index].text
        field.choose(index)
        try #require(field.text == expectedField, "Choice \(index) for \(sequence.choiceKeys) must insert the chosen text")
        try #require(!field.composer.isComposing)
        replay.choicePositions.append(index)
        observe()

        for key in sequence.enterKeys {
            field.type(String(key))
            try await waitForReviewDecode(field.composer)
            observe()
        }
        let beforeEnter = field.text
        await field.enter()
        try #require(field.text.count > beforeEnter.count && !field.composer.isComposing)
        observe()
        if sequence.eraseAfterEnter {
            let length = field.text.count
            field.erase()
            try #require(field.text.count == length - 1)
            replay.erasesAfter += 1
            observe()
        }
    }
    await field.writer.drain()
    replay.counts = store.read()
    replay.log = files.readLog(session.id)
    #expect(!recorder.failed)
    return replay
}

@MainActor
@Test func generatedConversionChoicesMatchIndependentSearches() async throws {
    let root = URL.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    defer { try? FileManager.default.removeItem(at: root) }
    var rng = CountSequence(state: 0xc6a7_25d9_b419_806e)
    let sequences = (0..<12).map { _ in ConversionSequence(rng: &rng) }

    for counting in [false, true] {
        for collecting in [false, true] {
            let mode = "counting=\(counting) collecting=\(collecting)"
            let directory = root.appendingPathComponent(mode)
            let reference = try await replayConversions(sequences, at: directory.appendingPathComponent("independent"),
                                                        counting: counting, collecting: collecting, search: .independent)
            let reused = try await replayConversions(sequences, at: directory.appendingPathComponent("reuse"),
                                                     counting: counting, collecting: collecting,
                                                     search: .reuse(choices: reference.choicePositions))
            #expect(reused.steps.count == reference.steps.count, "\(mode)")
            for (step, pair) in zip(reused.steps, reference.steps).enumerated() {
                #expect(pair.0 == pair.1, "\(mode), step \(step)")
            }
            #expect(reused.choicePositions == reference.choicePositions, "\(mode)")
            #expect(reused.erasesBefore == reference.erasesBefore && reused.erasesAfter == reference.erasesAfter, "\(mode)")
            #expect(reused.counts == reference.counts, "\(mode)")
            #expect(reused.log == reference.log, "\(mode)")

            #expect(reused.choicePositions.count == sequences.count && reused.choicePositions.allSatisfy { $0 > 0 })
            #expect(reused.erasesBefore == sequences.count && reused.erasesAfter > 0)
            print("Generated \(mode): later choices \(reused.choicePositions.count), in-composition deletions \(reused.erasesBefore), post-commit deletions \(reused.erasesAfter) per path")
            if counting && !collecting {
                let row = try #require(reused.counts.first)
                #expect(reused.counts.count == 1)
                #expect(row.counts.commits == sequences.count * 2)
                #expect(row.counts.pickedLater == reused.choicePositions.count)
                #expect(row.counts.erasedBefore == reused.erasesBefore)
                #expect(row.counts.erasedAfter == reused.erasesAfter)
            } else {
                #expect(reused.counts.isEmpty)
            }
            if collecting {
                let log = try #require(reused.log)
                #expect(log.backspaces == reused.erasesBefore + reused.erasesAfter)
                #expect(log.compositions.count == sequences.count * 2)
                #expect(log.compositions.filter { $0.end == .candidate }.compactMap(\.candidate) == reused.choicePositions)
                #expect(log.compositions.filter { $0.end == .candidate }.allSatisfy { $0.choice == .candidate })
            } else {
                #expect(reused.log == nil)
            }
        }
    }
}
