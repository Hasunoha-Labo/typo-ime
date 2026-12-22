import CoreGraphics
import Foundation
import Testing
@testable import KeyboardCore

@MainActor
private final class ReplayField {
    var committed: String
    let composer: Composer
    private(set) lazy var input = CompositionInput(
        showShift: { _ in }, willType: {}, didType: { _ in },
        didInsert: { [weak self] _, text in self?.committed += text }, didFinish: {}
    )

    init(_ decoder: any Decoding, live: Bool, before: String = "") {
        committed = before
        composer = Composer(client: decoder, table: bundledTable, liveConversion: { live }, textBefore: { before })
    }

    func type(_ key: Character, numbers: Bool = false) {
        let layout = bundledLayout.layers[numbers ? "ja-numbers" : "ja"]!
        let cap = layout.first { $0.id == String(key) }!.cap
        input.typeJapanese(Tap(key: String(key), x: cap.x + cap.w / 2, y: cap.y + cap.h / 2),
                           onLetters: !numbers, into: composer)
    }

    func erase() {
        input.erase(composer, before: { committed }, delete: { if !committed.isEmpty { committed.removeLast() } })
    }

    func press(_ kind: Key.Kind) {
        let key = bundledLayout.layers["ja"]!.first { $0.kind == kind }!
        let firing = KeyPress.Firing(key: key, location: .init(point: .zero, scaleY: 1))
        #if MAIN_REPLAY
        let consumed = input.applyCompositionKey(firing, to: composer, enterEnabled: true, japanese: true, observation: nil)
        #else
        let consumed = input.applyCompositionKey(firing, to: composer, enterEnabled: true, japanese: true, observation: nil,
                                                insertSpace: { committed += $0 })
        #endif
        if !consumed { committed += kind == .space ? "\u{3000}" : "\n" }
    }
}

private struct ReplayDraw {
    var state: UInt64 = 0x3a7e21
    mutating func pick<T>(_ choices: [T]) -> T {
        state = state &* 6_364_136_223_846_793_005 &+ 1
        return choices[Int((state >> 32) % UInt64(choices.count))]
    }
}

private struct ReplayRow: Encodable {
    struct Candidate: Encodable {
        let text: String
        let enabled: Bool
        let reading: String?
    }

    let scene: String
    let field: String
    let committed: String
    let strip: [Candidate]
    let selected: Int
    let committing: Bool

    @MainActor
    init(_ scene: String, _ field: ReplayField) {
        self.scene = scene
        committed = field.committed
        self.field = committed + field.composer.markedText
        strip = zip(field.composer.choices, field.composer.choiceReadings).map {
            Candidate(text: $0.0.text, enabled: $0.0.enabled, reading: $0.1)
        }
        selected = field.composer.selected
        committing = field.input.committing
    }
}

@MainActor
private func replayDecoder() -> FakeDecoder {
    let decoder = FakeDecoder()
    decoder.reply = { request in
        let typed = bundledTable.compose(request.keys, final: request.final)
        let reading = typed.chunks.map(\.text).joined()
        let kanji = [("やま", "山"), ("はな", "花"), ("かわ", "川"), ("そら", "空"), ("か", "科")]
        let surface = kanji.reduce(reading) { $0.replacingOccurrences(of: $1.0, with: $1.1) }
        let first = DecodeResult.Candidate(surface: surface, reading: reading, corrected: false, learn: nil, lastWord: nil)
        return DecodeResult(preedit: typed.display, pending: typed.pending, baseline: nil, candidates: [first],
                            autoApply: false, commit: request.commit ? surface + typed.pending : nil,
                            commitLearn: nil, commitLastWord: nil, textGap: nil)
    }
    return decoder
}

@MainActor
private func deliverReplay(
    _ decoder: FakeDecoder, _ composer: Composer, only: (FakeDecoder.Request) -> Bool = { _ in true }
) async throws {
    guard decoder.waiting(only) > 0 else { return }
    var delivered = false
    composer.onChange = { delivered = true }
    defer { composer.onChange = {} }
    decoder.release(limit: 1, only: only)
    let deadline = ContinuousClock.now + .seconds(2)
    while !delivered {
        try #require(.now < deadline)
        await Task.yield()
    }
}

@MainActor
private func settleReplay(_ input: ReplayField, _ decoder: FakeDecoder) async throws {
    let deadline = ContinuousClock.now + .seconds(2)
    while input.input.committing || (input.composer.isComposing && input.composer.current == nil) {
        try #require(.now < deadline)
        decoder.release()
        await Task.yield()
    }
    decoder.release()
}

@MainActor
@Test func latinSpacingReplaysMainWithLateAnswers() async throws {
    enum Next: String, CaseIterable { case space, enter, backspace }
    enum Beat: CaseIterable { case beforeDigit, beforeErase, beforeNext, afterNext }
    var draw = ReplayDraw()
    var rows: [ReplayRow] = []
    for live in [false, true] {
        for mark: Character in ["。", "、"] {
            for committed in [false, true] {
                for next in Next.allCases {
                    for markBeat in Beat.allCases {
                        let right = draw.pick(Array("0123456789"))
                        let left = draw.pick(Array("0123456789"))
                        let stem = committed ? "" : draw.pick(["", "ka", "hana", "yama"])
                        let decoder = replayDecoder()
                        let input = ReplayField(decoder, live: live, before: committed ? String(left) : "")
                        var requested = 0
                        for key in stem {
                            input.type(key)
                            requested += 1
                            try #require(await decoder.sent(requested))
                            try await deliverReplay(decoder, input.composer)
                        }
                        if !committed {
                            input.type(left, numbers: true)
                            requested += 1
                            try #require(await decoder.sent(requested))
                            try await deliverReplay(decoder, input.composer)
                        }
                        input.type(mark, numbers: true)
                        requested += 1
                        try #require(await decoder.sent(requested))
                        let markKeys = decoder.requests.last!.keys
                        let digitBeat = draw.pick([Beat.beforeErase, .beforeNext, .afterNext])
                        let digitFirst = draw.pick([false, true])
                        func deliver(_ beat: Beat) async throws {
                            if digitBeat == beat, digitFirst {
                                try await deliverReplay(decoder, input.composer) { $0.keys.last == right }
                            }
                            if markBeat == beat {
                                try await deliverReplay(decoder, input.composer) { $0.keys == markKeys && !$0.final }
                            }
                            if digitBeat == beat, !digitFirst {
                                try await deliverReplay(decoder, input.composer) { $0.keys.last == right }
                            }
                        }
                        let scene = "\(live)/\(stem)/\(left)\(mark)\(right)/\(committed)/\(next)/\(markBeat)/\(digitBeat)"
                        try await deliver(.beforeDigit)
                        input.type(right, numbers: true)
                        try #require(await decoder.sent(requested + 1))
                        try await deliver(.beforeErase)
                        input.erase()
                        rows.append(ReplayRow(scene + "/erase", input))
                        try await deliver(.beforeNext)
                        rows.append(ReplayRow(scene + "/beforeNext", input))
                        switch next {
                        case .space: input.press(.space)
                        case .enter: input.press(.enter)
                        case .backspace: input.erase()
                        }
                        rows.append(ReplayRow(scene + "/next", input))
                        if next == .space {
                            input.erase()
                            rows.append(ReplayRow(scene + "/spaceErase", input))
                        }
                        try await deliver(.afterNext)
                        decoder.waitsForAnswer = { _ in false }
                        try await settleReplay(input, decoder)
                        rows.append(ReplayRow(scene + "/final", input))
                    }
                }
            }
        }

        for _ in 0..<48 {
            let stem = draw.pick(["yama", "hana", "kawa", "sora", "kasa", "mori", "tana", "haru"])
            let first = draw.pick(Array("aiueo"))
            let last = draw.pick(Array("aiueo"))
            let reverse = draw.pick([false, true])
            let decoder = replayDecoder()
            let input = ReplayField(decoder, live: live)
            for (index, key) in stem.enumerated() {
                input.type(key)
                try #require(await decoder.sent(index + 1))
                if index < stem.count - 2 { try await deliverReplay(decoder, input.composer) }
            }
            input.type(first)
            try #require(await decoder.sent(stem.count + 1))
            for count in (reverse ? [stem.count, stem.count - 1] : [stem.count - 1, stem.count]) {
                try await deliverReplay(decoder, input.composer) { $0.keys.count == count }
            }
            input.type(last)
            try #require(await decoder.sent(stem.count + 2))
            input.erase()
            let scene = "\(live)/\(stem)\(first)\(last)/\(reverse)"
            rows.append(ReplayRow(scene + "/erase", input))
            input.press(.space)
            rows.append(ReplayRow(scene + "/space", input))
            try await deliverReplay(decoder, input.composer) { $0.keys.count == stem.count + 1 }
            decoder.waitsForAnswer = { _ in false }
            input.press(.enter)
            try await settleReplay(input, decoder)
            rows.append(ReplayRow(scene + "/enter", input))
        }

        let dictionary = testsDir.appending(path: "../../data/lexicon/mozc.tlex").standardizedFileURL
        let local = LocalDecoder(path: dictionary.path, settings: .init(rerank: false, liveConversion: live))
        let input = ReplayField(local, live: live)
        func waitForDictionary() async throws {
            let deadline = ContinuousClock.now + .seconds(2)
            while input.composer.current == nil {
                try #require(.now < deadline)
                await Task.yield()
            }
        }
        for key in "ka6。" {
            input.type(key, numbers: key == "6" || key == "。")
            try await waitForDictionary()
        }
        let stripWithoutExtras = input.composer.choices
        await input.composer.settledList()
        input.composer.setListOpen(false)
        try #require(input.composer.choices.count > stripWithoutExtras.count)
        rows.append(ReplayRow("\(live)/more", input))
        input.type("3", numbers: true)
        try await waitForDictionary()
        input.erase()
        #expect(input.composer.choices == stripWithoutExtras)
        rows.append(ReplayRow("\(live)/eraseMore", input))
    }

    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys]
    let lines = try rows.map { try encoder.encode($0) + Data([10]) }
    let output = lines.reduce(into: Data()) { $0.append($1) }
    if let path = ProcessInfo.processInfo.environment["IME_MAIN_REPLAY_OUTPUT"] {
        try output.write(to: URL(fileURLWithPath: path))
    }
    #expect(rows.count == 708)
    #if !MAIN_REPLAY
    let hash = output.reduce(UInt64(14_695_981_039_346_656_037)) { ($0 ^ UInt64($1)) &* 1_099_511_628_211 }
    #expect(hash == 0x98bd926a552ef7eb) // Recorded by this replay with MAIN_REPLAY on 1c2abd2.
    #endif
}
