import Foundation
import Testing
@testable import KeyboardCore

private let probeDirectory = ProcessInfo.processInfo.environment["WORD_SPLITS_SCRATCH"]
    .map { URL(fileURLWithPath: $0, isDirectory: true) }

@MainActor
private final class SplitField {
    let decoder: LocalDecoder
    let memory: URL?
    var text = ""
    var composer: Composer!
    var taps: [String: Tap] = [:]

    init(_ name: String, centers: Bool = true) throws {
        let data = testsDir.appending(path: "../../data").standardizedFileURL
        memory = probeDirectory?.appending(path: name)
        decoder = LocalDecoder(
            path: data.appending(path: "lexicon/mozc.tlex").path,
            ngram: data.appending(path: "ngram/tatoeba.tng").path,
            learning: memory,
            english: (
                data.appending(path: "english/words.tew").path,
                data.appending(path: "english/letters-within.tng").path
            )
        )
        if centers {
            let layout = try JSONDecoder().decode(KeyboardLayout.self, from: Data(contentsOf:
                testsDir.appending(path: "../Keyboard/layout.json").standardizedFileURL))
            for page in ["ja-symbols", "ja-numbers", "ja"] {
                for key in layout.layers[page] ?? [] where key.kind == .char {
                    let id = try #require(Literal.typed(key.id, language: "ja", onLetters: page == "ja"))
                    taps[id] = Tap(key: id, x: key.cap.x + key.cap.w / 2, y: key.cap.y + key.cap.h / 2)
                }
            }
        }
        freshComposer()
    }

    private func freshComposer() {
        composer = Composer(client: decoder, table: bundledTable) { [weak self] in self?.text }
    }

    func type(_ keys: String) async throws {
        for key in keys.map(String.init) {
            composer.type(taps[key] ?? Tap(key: key, x: .nan, y: .nan)) { self.text += $0 }
            try await ready()
        }
    }

    func ready() async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while composer.current == nil && composer.error == nil && .now < deadline {
            try await Task.sleep(for: .microseconds(100))
        }
        let ready = composer.current != nil
        try #require(ready, "keys=\(composer.keys.map(\.key)) \(composer.error ?? "")")
    }

    func enter() async {
        text += await composer.commit()
    }

    @discardableResult
    func choose(_ surface: String, source: ((Composer.Choice.Source) -> Bool)? = nil) throws -> Composer.Choice.Source {
        let choice = try #require(composer.choices.firstIndex {
            $0.text == surface && (source?($0.source) ?? true)
        }, "\(surface) in \(composer.choices)")
        let kind = composer.choices[choice].source
        text += try #require(composer.choose(choice))
        return kind
    }

    func hostChanged(leavesMark: Bool, chosen: Bool = false) {
        let mark = composer.markedText
        #expect(!ComposingField(before: text, marked: mark).isIntact(before: nil, hasText: false))
        composer.abandon()
        if leavesMark { text += mark }
        if chosen { #expect(composer.selected >= 0) }
        freshComposer()
    }

    func word(_ keys: String) async throws -> DecodeResult {
        try await decoder.decode(keys.map(String.init).map {
            taps[$0] ?? Tap(key: $0, x: .nan, y: .nan)
        }, final: false, commit: true)
    }

    func savedEntries() async throws -> [[String: Any]] {
        decoder.saveLearning()
        _ = try await word("a")
        let path = try #require(memory).appending(path: "learning.json")
        guard FileManager.default.fileExists(atPath: path.path) else { return [] }
        let store = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: path)) as? [String: Any])
        return try #require(store["entries"] as? [[String: Any]])
    }
}

@MainActor
@Test(.enabled(if: probeDirectory != nil))
func wordSplitCommitRoutes() async throws {
    let plain = try SplitField("plain")
    try await plain.type("arigatou")
    #expect(plain.composer.choices.first?.text == "ありがとう")
    #expect(plain.composer.current?.front.isEmpty == true)
    #expect(plain.composer.current?.candidates.allSatisfy { $0.surface != "ありが等" } == true)
    await plain.enter()
    #expect(plain.text == "ありがとう")

    for route in ["enter", "emoji", "emoji-insert", "first-strip", "space-next", "host-keeps", "host-discards", "host-selected", "tail-second"] {
        let field = try SplitField(route)
        try await field.type("ariga")
        var head = "ありが"
        switch route {
        case "host-keeps": field.hostChanged(leavesMark: true)
        case "host-discards":
            head = ""
            field.hostChanged(leavesMark: false)
        case "host-selected":
            field.composer.nextCandidate()
            field.hostChanged(leavesMark: true, chosen: true)
        case "space-next":
            field.composer.nextCandidate()
            #expect(field.text.isEmpty)
            #expect(field.composer.keys.count == 5)
        case "first-strip":
            #expect(try field.choose("ありが") == .decoded(0))
        default:
            #expect((route.hasPrefix("emoji") ? KeyboardCommitKey.emoji : .enter).action(isComposing: field.composer.isComposing) == .commit)
            await field.enter()
            if route.hasPrefix("emoji") {
                #expect(KeyboardCommitKey.emoji.action(isComposing: field.composer.isComposing) == .none)
            }
            if route == "emoji-insert" {
                field.text += "🙂"
                head += "🙂"
            }
        }
        try await field.type("tou")
        if route == "tail-second" {
            #expect(try field.choose("等") == .decoded(1))
        } else {
            await field.enter()
        }
        let after = try await field.word("arigatou")
        let records = try await field.savedEntries()
        let tail = route.hasPrefix("host") || route == "tail-second" || route == "emoji-insert" ? "等" : "当"
        #expect(field.text == head + tail)
        #expect(after.commit == "ありがとう")
        #expect(records.count == (route == "tail-second" ? 1 : 0))
        print("WORD-SPLIT route=\(route) inserted=\(field.text) next=\(after.commit ?? "") entries=\(records.compactMap { r in joinedSurface(r).map { "\($0):\(r["needed"] ?? "")" } })")
    }

    let local = try SplitField("local-before-decode")
    try await local.type("arig")
    local.composer.type(try #require(local.taps["a"])) { _ in Issue.record("unexpected commit") }
    #expect(try local.choose("ありが") == .local)
    try await local.type("tou")
    await local.enter()
    #expect(local.text == "ありが等")
    #expect(try await local.word("arigatou").commit == "ありがとう")
    #expect(try await local.savedEntries().isEmpty)
    print("WORD-SPLIT local-before-decode inserted=ありが等 entries=0")

    for (separator, expected) in [("。", "ありが。当"), ("2", "ありが2等")] {
        let field = try SplitField("literal-\(separator)")
        try await field.type("ariga" + separator + "tou")
        #expect(field.composer.keys.count == 9)
        #expect(field.text.isEmpty)
        await field.enter()
        #expect(field.text == expected)
        #expect(try await field.word("arigatou").commit == "ありがとう")
        #expect(try await field.savedEntries().isEmpty)
        print("WORD-SPLIT literal=\(separator) inserted=\(field.text)")
    }

    let selectedDigit = try SplitField("digit-after-space")
    try await selectedDigit.type("ariga")
    selectedDigit.composer.nextCandidate()
    try await selectedDigit.type("2tou")
    #expect(selectedDigit.text == "ありが")
    #expect(selectedDigit.composer.keys.map(\.key).joined() == "2tou")
    await selectedDigit.enter()
    #expect(selectedDigit.text == "ありが2等")
    #expect(try await selectedDigit.savedEntries().isEmpty)
    print("WORD-SPLIT digit-after-space inserted=ありが2等 split before the digit")

    let held = try SplitField("held")
    try await held.type("kitte")
    held.composer.backspace()
    #expect(held.composer.markedText == "きっ")
    try await held.type("saten")
    #expect(held.composer.markedText == "きっさてn")
    #expect(!held.composer.keysCoverComposition)
    await held.enter()
    #expect(held.text == "きっサテン")
    #expect(try await held.word("kissaten").commit == "喫茶店")
    #expect(try await held.savedEntries().isEmpty)
    print("WORD-SPLIT held inserted=\(held.text) next=喫茶店")
}

@MainActor
@Test(.enabled(if: probeDirectory != nil))
func wordSplitWholeSelectionAndDecay() async throws {
    let field = try SplitField("whole-selection")
    try await field.type("arigatou")
    let source = try field.choose("あり難う")
    let records = try await field.savedEntries()
    let split = try #require(records.first { record in
        let words = record["words"] as? [[Any]]
        return words?.compactMap { $0.first as? String }.joined() == "あり難う"
    })
    let after = try await field.word("arigatou")
    #expect(after.commit == "あり難う")
    #expect(split["needed"] as? Int == 3943)
    #expect(split["count"] as? Int == 1)
    print("WORD-SPLIT whole source=\(source) next=\(after.commit ?? "") needed=\(split["needed"] ?? "")")

    let file = try #require(field.memory).appending(path: "learning.json")
    let saved = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
    let updated = try #require(split["updated"] as? Int)
    for days in [31, 32] {
        let aged = try SplitField("aged-\(days)")
        let path = try #require(aged.memory)
        try FileManager.default.createDirectory(at: path, withIntermediateDirectories: true)
        var store = saved
        store["entries"] = records.map { record in
            var entry = record
            entry["updated"] = updated - days
            entry["used"] = updated - days
            return entry
        }
        try JSONSerialization.data(withJSONObject: store).write(to: path.appending(path: "learning.json"))
        let result = try await aged.word("arigatou")
        #expect(result.commit == (days == 31 ? "あり難う" : "ありがとう"))
        print("WORD-SPLIT age=\(days) next=\(result.commit ?? "")")
    }

    try await field.type("arigatou")
    _ = try field.choose("ありがとう")
    let repaired = try await field.word("arigatou")
    #expect(repaired.commit == "ありがとう")
    print("WORD-SPLIT repair-picks=1 next=\(repaired.commit ?? "") entries=\(try await field.savedEntries().compactMap { r in joinedSurface(r).map { "\($0):\(r["needed"] ?? "")" } })")

    let ended = try SplitField("whole-with-symbol")
    try await ended.type("arigatou。")
    try ended.choose("あり難う。")
    #expect(ended.text == "あり難う。")
    #expect(try await ended.word("arigatou").commit == "あり難う")
    let symbolRecords = try await ended.savedEntries()
    #expect(symbolRecords.contains { joinedSurface($0) == "あり難う" && $0["needed"] as? Int == 3943 })
    #expect(symbolRecords.allSatisfy { joinedSurface($0)?.contains("。") == false })
    print("WORD-SPLIT trailing symbol inserted=あり難う。 next=あり難う needed=3943")

    for route in ["space-enter", "space-next", "space-emoji", "host-unmark"] {
        let cycle = try SplitField("whole-\(route)")
        try await cycle.type("arigatou")
        var spaces = 0
        while cycle.composer.markedText != "あり難う" && spaces < 15 {
            cycle.composer.nextCandidate()
            spaces += 1
        }
        #expect(cycle.composer.markedText == "あり難う")
        switch route {
        case "space-enter": await cycle.enter()
        case "space-next": try await cycle.type("a")
        case "space-emoji":
            #expect(KeyboardCommitKey.emoji.action(isComposing: cycle.composer.isComposing) == .commit)
            await cycle.enter()
        default: cycle.hostChanged(leavesMark: true, chosen: true)
        }
        #expect(cycle.text == "あり難う")
        let next = try await cycle.word("arigatou")
        #expect(next.commit == (route == "host-unmark" ? "ありがとう" : "あり難う"))
        print("WORD-SPLIT whole route=\(route) spaces=\(spaces) next=\(next.commit ?? "")")
    }
}

@MainActor
@Test(.enabled(if: probeDirectory != nil))
func wordSplitFrontSequence() async throws {
    let keys = "kyouhaarigatouwoiimashita"
    let field = try SplitField("front-sequence")
    try await field.type(keys)
    #expect(field.composer.current?.commit == "今日はありがとうを言いました")
    let front: (Composer.Choice.Source) -> Bool = { if case .front = $0 { true } else { false } }
    try field.choose("今日は", source: front)
    try await field.ready()
    #expect(field.composer.keys.map(\.key).joined() == "arigatouwoiimashita")
    field.composer.setListOpen(true)
    try field.choose("ありが", source: front)
    try await field.ready()
    #expect(field.composer.keys.map(\.key).joined() == "touwoiimashita")
    await field.enter()
    #expect(field.text == "今日はありが等を言いました")
    let whole = try await field.word(keys)
    let alone = try await field.word("arigatou")
    #expect(whole.commit == field.text)
    #expect(alone.commit == "ありがとう")
    print("WORD-SPLIT front inserted=\(field.text) whole=\(whole.commit ?? "") alone=\(alone.commit ?? "")")
    let records = try await field.savedEntries()
    let full = try #require(records.first { joinedSurface($0) == field.text })
    #expect(full["needed"] as? Int == 11855)
    #expect(full["count"] as? Int == 1)
    print("WORD-SPLIT front needed=\(full["needed"] ?? "") count=\(full["count"] ?? "")")

    try await field.type(keys)
    try field.choose("今日はありがとうを言いました")
    #expect(try await field.word(keys).commit == "今日はありがとうを言いました")
    print("WORD-SPLIT front correct-picks=1")

    let discardsRest = try SplitField("front-discards-rest")
    try await discardsRest.type(keys)
    try discardsRest.choose("今日は", source: front)
    try await discardsRest.ready()
    discardsRest.composer.setListOpen(true)
    try discardsRest.choose("ありが", source: front)
    try await discardsRest.ready()
    discardsRest.hostChanged(leavesMark: false)
    #expect(try await discardsRest.word(keys).commit == "今日はありがとうを言いました")
    #expect(try await discardsRest.savedEntries().allSatisfy { joinedSurface($0) != field.text })
}

private func joinedSurface(_ record: [String: Any]) -> String? {
    (record["words"] as? [[Any]])?.compactMap { $0.first as? String }.joined()
}

@MainActor
@Test(.enabled(if: probeDirectory != nil))
func wordSplitBoundaryRepairStaysOnStrip() async throws {
    let field = try SplitField("boundary-repair")
    try await field.type("kyouhaamegafurunodekasawomotteiku")
    let front: (Composer.Choice.Source) -> Bool = { if case .front = $0 { true } else { false } }
    for part in ["今日は", "雨が"] {
        try field.choose(part, source: front)
        try await field.ready()
    }
    #expect(field.composer.current?.commit == "フルのでかさを持っていく")
    #expect(field.composer.current?.front.contains { $0.surface == "降るので" && $0.listOnly != true } == true)
    try field.choose("降るので", source: front)
    try await field.ready()
    await field.enter()
    #expect(field.text == "今日は雨が降るので傘を持っていく")
    print("FRONT-POLICY repaired on strip: \(field.text)")
}

@MainActor
@Test(.enabled(if: probeDirectory != nil))
func wordSplitComponentLesson() async throws {
    let field = try SplitField("component")
    let initial = try await field.word("itasha")
    #expect(initial.commit == "いたしゃ")
    try await field.type("sha")
    #expect(try field.choose("車") == .decoded(1))
    let next = try await field.word("itasha")
    let records = try await field.savedEntries()
    #expect(records.count == 1 && records.first.flatMap(joinedSurface) == "車")
    #expect(next.commit == "いた車")
    print("WORD-SPLIT component initially=\(initial.commit ?? "") picked=車 reading=しゃ after=\(next.commit ?? "") needed=\(records.first?["needed"] ?? "")")

    let clause = try SplitField("bunsetsu")
    let before = try await clause.word("kusakara")
    try await clause.type("kyouhaamegakusakara")
    let front: (Composer.Choice.Source) -> Bool = { if case .front = $0 { true } else { false } }
    for part in ["今日は", "雨が", "草"] {
        if part == "草" { clause.composer.setListOpen(true) }
        try clause.choose(part, source: front)
        try await clause.ready()
    }
    await clause.enter()
    let after = try await clause.word("kusakara")
    let lesson = try await clause.savedEntries()
    let bunsetsu = try #require(lesson.first { joinedSurface($0) == "草から" })
    #expect((bunsetsu["words"] as? [[Any]])?.count == 2)
    #expect(bunsetsu["needed"] as? Int == 0)
    let isolated = try SplitField("bunsetsu-only")
    let path = try #require(isolated.memory)
    try FileManager.default.createDirectory(at: path, withIntermediateDirectories: true)
    let data = try JSONSerialization.data(withJSONObject: ["version": 1, "entries": [bunsetsu]])
    try data.write(to: path.appending(path: "learning.json"))
    let isolatedTop = try await isolated.word("kusakara").commit
    print("WORD-SPLIT bunsetsu inserted=\(clause.text) before=\(before.commit ?? "") after=\(after.commit ?? "") isolated=\(isolatedTop ?? "")")
    #expect(clause.text == "今日は雨が草から")
    #expect(before.commit == "くさから")
    #expect(after.commit == "草から")
    #expect(isolatedTop == "草から")
}

@MainActor
@Test(.enabled(if: probeDirectory != nil))
func wordSplitOpenListAndUnlearnedFirst() async throws {
    let field = try SplitField("open-list")
    try await field.type("chikakara")
    field.composer.setListOpen(true)
    field.composer.showMore()
    let deadline = ContinuousClock.now + .seconds(5)
    while !field.composer.choices.contains(where: { $0.text == "邇から" }) && .now < deadline {
        try await Task.sleep(for: .microseconds(100))
    }
    let added: (Composer.Choice.Source) -> Bool = { if case .added = $0 { true } else { false } }
    try field.choose("邇から", source: added)
    let next = try await field.word("chikakara").commit
    #expect(next == "邇から")
    let entry = try #require(try await field.savedEntries().first { joinedSurface($0) == "邇から" })
    print("WORD-SPLIT open-list inserted=邇から next=\(next ?? "") needed=\(entry["needed"] ?? "")")

    let baseline = try SplitField("dictionary-first")
    try await baseline.type("oriyou")
    #expect(baseline.composer.choices.contains { $0.text == "降りよう" })
    await baseline.enter()
    #expect(baseline.text == "お利用")
    #expect(try await baseline.savedEntries().isEmpty)
    print("WORD-SPLIT cold oriyou=お利用 alternate=降りよう entries=0")
}

@MainActor
@Test(.enabled(if: probeDirectory != nil))
func wordSplitCenteredTaps() async throws {
    let field = try SplitField("centers", centers: true)
    for keys in ["arigatou", "ariga", "tou", "arigatpu", "srigatou", "arigtou", "arrigatou", "arigtaou"] {
        let result = try await field.word(keys)
        print("WORD-SPLIT centered keys=\(keys) commit=\(result.commit ?? "") strip=\(result.candidates.map(\.surface))")
        #expect(result.candidates.first?.surface == "ありがとう" || keys == "ariga" || keys == "tou")
    }
}
