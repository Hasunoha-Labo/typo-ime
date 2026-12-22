import CoreGraphics
import Foundation
import Testing
@testable import KeyboardCore

@MainActor
private final class SpacingField {
    private var committed: String
    private let reportsBefore: Bool
    private let client: (any Decoding)?
    private let live: Bool
    private(set) lazy var composer = Composer(client: client, table: bundledTable, liveConversion: { [live] in live },
                                              textBefore: { [weak self] in self?.reportsBefore == true ? self?.committed : nil })
    private(set) lazy var input = CompositionInput(
        showShift: { _ in }, willType: {}, didType: { _ in },
        didInsert: { [weak self] _, text in self?.committed += text }, didFinish: {}
    )

    init(before: String = "", reportsBefore: Bool = true, client: (any Decoding)? = nil, live: Bool = false) {
        self.committed = before
        self.reportsBefore = reportsBefore
        self.client = client
        self.live = live
    }

    var field: String { committed + composer.markedText }

    func shift(at time: Double) { input.shift.tapJapanese(at: time) }

    func type(_ key: Character, onLetters: Bool = true) {
        input.shift.separatedTap()
        let layer = bundledLayout.layers[onLetters ? "ja" : "ja-numbers"]!
        let cap = layer.first { $0.id == String(key) }!.cap
        let tap = Tap(key: String(key), x: cap.x + cap.w / 2, y: cap.y + cap.h / 2)
        input.typeJapanese(tap, onLetters: onLetters, into: composer)
    }

    func space() { press(.space, fallback: "\u{3000}") }

    private func press(_ kind: Key.Kind, fallback: String) {
        input.shift.separatedTap()
        let key = bundledLayout.layers["ja"]!.first { $0.kind == kind }!
        let firing = KeyPress.Firing(key: key, location: .init(point: .zero, scaleY: 1))
        if !input.applyCompositionKey(firing, to: composer, enterEnabled: true, japanese: true,
                                      observation: nil, insertSpace: { committed += $0 }) {
            committed += fallback
        }
    }

    func erase() {
        input.clearJapaneseOneShotShift()
        input.erase(composer, before: { reportsBefore ? committed : nil }, delete: {
            if !committed.isEmpty { committed.removeLast() }
        })
    }
}

private struct SpacingDraw {
    static let seed: UInt64 = 202612031
    var state = Self.seed

    mutating func choose<T>(_ values: [T]) -> T {
        state = state &* 6364136223846793005 &+ 1
        return values[Int(state >> 32) % values.count]
    }
}

private func spacingDecoder(live: Bool) -> LocalDecoder {
    let dictionary = testsDir.appending(path: "../../data/lexicon/mozc.tlex").standardizedFileURL
    return LocalDecoder(path: dictionary.path, settings: .init(rerank: false, liveConversion: live))
}

@MainActor
@Test func latinSpacingCommitsTheConvertedDisplayInMixedInput() async throws {
    let client = spacingDecoder(live: true)
    var draw = SpacingDraw()
    let prefixes = [("kyouha", "きょうは"), ("ashita", "あした"), ("watashiha", "わたしは")]
    for letters in [false, true] {
        for wide in [false, true] {
            let (raw, kana) = draw.choose(prefixes)
            let field = SpacingField(client: client, live: true)
            for key in raw {
                field.type(key)
                try await waitForReviewDecode(field.composer)
            }
            let alphabet = Array(letters ? "abcdefghijklmnopqrstuvwxyz" : "0123456789")
            let first = draw.choose(alphabet)
            let second = draw.choose(alphabet)
            if letters { field.shift(at: 1) }
            for key in [first, second] {
                field.type(key, onLetters: letters)
                try await waitForReviewDecode(field.composer)
            }
            let suffix = (letters ? first.uppercased() : String(first)) + String(second)
            let displayed = field.field
            try #require(displayed.hasSuffix(suffix))
            try #require(displayed != kana + suffix)
            if wide { field.shift(at: 2) }
            field.space()
            #expect(field.field == displayed + (wide ? "\u{3000}" : " "))
            #expect(!field.composer.isComposing)
        }
    }
}

@MainActor
@Test func latinSpacingCommitsTheDisplayedCompositionAndOneSpace() {
    var draw = SpacingDraw()
    for _ in 0..<16 {
        let field = SpacingField(reportsBefore: false)
        field.type("k")
        field.type("a")
        field.shift(at: 1)
        field.type(draw.choose(Array("abcdefghijklmnopqrstuvwxyz")))
        field.type(draw.choose(Array("abcdefghijklmnopqrstuvwxyz")))
        let displayed = field.field
        field.space()
        #expect(field.field == displayed + " ")
        #expect(!field.composer.isComposing)
        #expect(field.composer.choices.isEmpty)
        field.erase()
        #expect(field.field == displayed)
    }
}

@MainActor
@Test func latinSpacingRestoresThePunctuationStripOnBackspace() {
    var draw = SpacingDraw()
    for (mark, halfWidth) in [("。" as Character, "."), ("、" as Character, ",")] {
        for _ in 0..<8 {
            let first = draw.choose(Array("0123456789"))
            let second = draw.choose(Array("0123456789"))
            let field = SpacingField()
            field.type(first, onLetters: false)
            field.type(mark, onLetters: false)
            let beforeDigit = field.field
            let stripBeforeDigit = field.composer.choices
            #expect(beforeDigit == String(first) + String(mark))
            field.type(second, onLetters: false)
            #expect(field.field == String(first) + halfWidth + String(second))
            field.erase()
            #expect(field.field == beforeDigit)
            #expect(field.composer.choices == stripBeforeDigit)
        }
    }
}

@MainActor
@Test func latinSpacingUsesTheLeftCharacterForBothConsumers() {
    var draw = SpacingDraw()
    for group in [Array("azAZ"), Array("0123456789"), Array("漢あＡ１- ,．\n")] {
        for _ in 0..<24 {
            let left = draw.choose(group)
            let halfWidth = left.isASCII && (left.isLetter || left.isNumber)
            let digit = left.isASCII && left.isNumber
            for reports in [false, true] {
                let before = String(left)
                let spaced = SpacingField(before: before, reportsBefore: reports)
                let marked = SpacingField(before: before, reportsBefore: reports)
                spaced.space()
                #expect(spaced.field == before + (reports && halfWidth ? " " : "\u{3000}"))
                spaced.erase()
                #expect(spaced.field == before)
                let right = draw.choose(Array("0123456789"))
                marked.type("。", onLetters: false)
                #expect(marked.field == before + "。")
                marked.type(right, onLetters: false)
                #expect(marked.field == before + (reports && digit ? "." : "。") + String(right))
            }
        }
    }
}

@MainActor
@Test func latinSpacingUsesOnlyOneShotShiftForTheOppositeWidth() {
    var draw = SpacingDraw()
    for _ in 0..<16 {
        let lower = draw.choose(Array("abcdefghijklmnopqrstuvwxyz"))
        let digit = draw.choose(Array("0123456789"))
        for openKind in ["committed", "openLatin", "openDigit"] {
            for shifted in [false, true] {
                let field = SpacingField(before: openKind == "committed" ? String(digit) : "")
                switch openKind {
                case "openLatin":
                    field.shift(at: 1)
                    field.type(lower)
                case "openDigit": field.type(digit, onLetters: false)
                default: break
                }
                if shifted { field.shift(at: 2) }
                let displayed = field.field
                field.space()
                #expect(field.field == displayed + (shifted ? "\u{3000}" : " "))
                #expect(field.input.shift.state == .off)
                #expect(!field.composer.isComposing)
            }
        }
        let locked = SpacingField()
        locked.shift(at: 1)
        locked.shift(at: 1.1)
        locked.type(lower)
        locked.space()
        #expect(locked.field == lower.uppercased() + " ")
        #expect(locked.input.shift.state == .locked)

        let blank = SpacingField()
        blank.shift(at: 1)
        blank.space()
        #expect(blank.field == "\u{3000}")
        #expect(blank.input.shift.state == .on)
    }
}

@MainActor
@Test func latinSpacingKeepsTheCandidateActionOutsideLiteralEndings() {
    var draw = SpacingDraw()
    for _ in 0..<24 {
        let start = draw.choose(Array("abcdefghijklmnopqrstuvwxyz"))
        let ending = draw.choose(Array("aeiou-"))
        for shifted in [false, true] {
            let keys: [Character] = shifted ? [start, "-"] : [start, ending]
            let field = SpacingField()
            let control = SpacingField()
            for replay in [field, control] {
                if shifted { replay.shift(at: 1) }
                for key in keys { replay.type(key) }
                replay.shift(at: 2)
            }
            control.composer.nextCandidate()
            field.space()
            #expect(field.field == control.field)
            #expect(field.composer.isComposing)
            #expect(field.composer.selected == control.composer.selected)
            #expect(field.composer.choices == control.composer.choices)
            #expect(field.input.shift.state == .on)
        }
    }
}
