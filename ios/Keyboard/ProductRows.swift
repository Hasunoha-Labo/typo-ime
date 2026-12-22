#if SWIFT_PACKAGE
import Foundation

@MainActor
package enum ProductRows {
    package static func run(input: URL, root: URL) async throws {
        let assets = try Assets(root: root)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        let decoder = JSONDecoder()
        let input = try FileHandle(forReadingFrom: input)
        defer { try? input.close() }
        var ids = Set<String>()
        var number = 0
        for try await line in input.bytes.lines {
            number += 1
            do {
                let typing = try decoder.decode(Typing.self, from: Data(line.utf8))
                guard !typing.id.isEmpty, ids.insert(typing.id).inserted else {
                    throw ReplayError("id must be nonempty and unique")
                }
                for row in try await replay(typing, assets: assets) {
                    var data = try encoder.encode(row)
                    data.append(10)
                    try FileHandle.standardOutput.write(contentsOf: data)
                }
            } catch {
                throw ReplayError("input record \(number): \(error)")
            }
        }
    }

    private static func replay(_ typing: Typing, assets: Assets) async throws -> [Row] {
        let taps = try typing.taps.map(assets.press)
        let settings = typing.settings
        let live = settings?.live_conversion ?? false
        let client = LocalDecoder(
            path: assets.dictionary.path, ngram: assets.ngram.path,
            learning: try assets.learning(typing.learning),
            english: (assets.words.path, assets.letters.path),
            settings: .init(rerank: settings?.rerank ?? false, liveConversion: live),
            kaomoji: assets.root.appending(path: "data/mozc/emoticon.tsv").path
        )
        var before = typing.before
        var waiter: CheckedContinuation<Void, Never>?
        let signal = {
            let ready = waiter
            waiter = nil
            ready?.resume()
        }
        let composer = Composer(
            client: client, table: assets.table, liveConversion: { live },
            autoCommitSymbols: { settings?.auto_commit_symbols ?? true }, textBefore: { before }
        )
        composer.onChange = signal
        let input = CompositionInput(
            showShift: { _ in }, willType: {}, didType: { _ in },
            didInsert: { _, text in before = (before ?? "") + text }, didFinish: signal
        )
        var rows = [Row(id: typing.id, prefix: 0, before: before ?? "", marked: "",
                        reading: nil, pendingRomaji: nil, strip: [], enter: .init(text: "\n", reading: nil))]
        func insert(_ text: String) { before = (before ?? "") + text }
        for (index, press) in taps.enumerated() {
            if press.shift { input.shift.tapJapanese(at: 0) }
            if press.key.kind != .shift { input.shift.separatedTap() }
            switch press.key.kind {
            case .char:
                input.typeJapanese(press.tap, onLetters: press.onLetters, into: composer)
            case .shift:
                input.shift.tapJapanese(at: Double(index) / 10)
            case .space, .enter:
                let point = CGPoint(x: press.tap.x, y: press.tap.y)
                let firing = KeyPress.Firing(key: press.key, location: .init(point: point, scaleY: 1))
                if !input.applyCompositionKey(firing, to: composer, enterEnabled: true, japanese: true,
                                              observation: nil, insertSpace: insert) {
                    insert(press.key.kind == .space ? "\u{3000}" : "\n")
                }
            case .backspace:
                input.clearJapaneseOneShotShift()
                input.erase(composer, before: { before }, delete: {
                    if before?.isEmpty == false { before?.removeLast() }
                })
            default:
                preconditionFailure("Unexpected replay key")
            }
            while input.committing || composer.waitsForReplayReply {
                await withCheckedContinuation { waiter = $0 }
            }
            if let error = composer.error { throw ReplayError("tap \(index + 1): \(error)") }
            let pick = composer.isComposing ? await composer.settledEnter() : (text: "\n", reading: nil)
            let keys = composer.keys.map(\.key)
            let symbols = Literal.trailingSymbols(keys)
            let pending = assets.table.compose(keys.dropLast(symbols.count).joined(), final: false).pending
            func pendingRomaji(in reading: String?) -> String? {
                reading.map { $0.hasSuffix(pending + symbols) ? pending : "" }
            }
            let strip = zip(composer.choices, composer.choiceReadings).map { choice, reading in
                Choice(text: choice.text, reading: reading, pendingRomaji: pendingRomaji(in: reading),
                       enabled: choice.enabled)
            }
            let reading = composer.markedReading
            let marked = composer.markedText
            var list: [Choice]?
            if settings?.open_list == true, index == taps.count - 1 {
                await composer.settledList()
                list = zip(composer.choices, composer.choiceReadings).map { choice, reading in
                    Choice(text: choice.text, reading: reading, pendingRomaji: pendingRomaji(in: reading),
                           enabled: choice.enabled)
                }
                composer.setListOpen(false)
            }
            rows.append(Row(id: typing.id, prefix: index + 1, before: before ?? "", marked: marked,
                            reading: reading, pendingRomaji: pendingRomaji(in: reading),
                            strip: strip, enter: .init(text: pick.text, reading: pick.reading), list: list))
        }
        return rows
    }

    private struct Typing: Decodable {
        let id: String
        let before: String?
        let settings: Settings?
        let learning: String?
        let taps: [KeyPress]

        struct Settings: Decodable {
            let live_conversion: Bool?
            let auto_commit_symbols: Bool?
            let rerank: Bool?
            let open_list: Bool?
        }

        struct KeyPress: Decodable {
            let key: String
            let layer: String?
            let shift: Bool?
            let x: Double?
            let y: Double?
        }
    }

    private struct Press {
        let key: Key
        let tap: Tap
        let onLetters: Bool
        let shift: Bool
    }

    private struct Assets {
        let root: URL
        let layout: KeyboardLayout
        let table: RomajiTable
        let dictionary: URL
        let ngram: URL
        let words: URL
        let letters: URL

        init(root: URL) throws {
            self.root = root
            layout = try JSONDecoder().decode(
                KeyboardLayout.self, from: Data(contentsOf: root.appending(path: "ios/Keyboard/layout.json"))
            )
            table = try RomajiTable(tsv: String(contentsOf: root.appending(path: "ios/Keyboard/romaji.tsv"), encoding: .utf8))
            dictionary = root.appending(path: "data/lexicon/mozc.tlex")
            ngram = root.appending(path: "data/ngram/tatoeba.tng")
            words = root.appending(path: "data/english/words.tew")
            letters = root.appending(path: "data/english/letters-within.tng")
            for url in [dictionary, ngram, words, letters] {
                guard FileManager.default.isReadableFile(atPath: url.path) else {
                    throw ReplayError("missing table: \(url.path)")
                }
            }
        }

        func press(_ event: Typing.KeyPress) throws -> Press {
            let layer = event.layer ?? "ja"
            let onLetters = layer == "ja"
            guard onLetters || layer == "ja-numbers" || layer == "ja-symbols",
                  let key = layout.layers[layer]?.first(where: { $0.id == event.key }),
                  [.char, .shift, .space, .enter, .backspace].contains(key.kind),
                  key.kind != .char || key.id.unicodeScalars.count == 1 else {
                throw ReplayError("unsupported key \(event.key) on layer \(layer)")
            }
            let shift = event.shift ?? false
            guard !shift || (key.kind == .char && onLetters && key.id.utf8.count == 1 && key.id.first?.isLowercase == true) else {
                throw ReplayError("shift requires a letter key")
            }
            guard (event.x == nil) == (event.y == nil) else {
                throw ReplayError("supply both x and y, or omit both")
            }
            let x = event.x ?? key.cap.x + key.cap.w / 2
            let y = event.y ?? key.cap.y + key.cap.h / 2
            let letter = onLetters ? key.id : Literal.composed(key.id)
            return Press(key: key, tap: Tap(key: letter, x: x, y: y), onLetters: onLetters, shift: shift)
        }

        func learning(_ path: String?) throws -> URL? {
            guard let path else { return nil }
            let dir = URL(filePath: path, directoryHint: .isDirectory, relativeTo: root)
            let files = FileManager.default
            guard files.isReadableFile(atPath: dir.appending(path: "learning.json").path),
                  !files.fileExists(atPath: dir.appending(path: "learning.pause").path) else {
                throw ReplayError("learning must name a saved learning directory without a pending update")
            }
            return dir
        }
    }

    private struct Row: Encodable {
        let id: String
        let prefix: Int
        let before: String
        let marked: String
        let reading: String?
        let pendingRomaji: String?
        let strip: [Choice]
        let enter: ChoiceText
        var list: [Choice]? = nil

        enum CodingKeys: String, CodingKey {
            case id, prefix, before, marked, field, field_reading, field_reading_pending_romaji, strip, enter, list
        }

        func encode(to encoder: Encoder) throws {
            var row = encoder.container(keyedBy: CodingKeys.self)
            try row.encode(id, forKey: .id)
            try row.encode(prefix, forKey: .prefix)
            try row.encode(before, forKey: .before)
            try row.encode(marked, forKey: .marked)
            try row.encode(before + marked, forKey: .field)
            try row.encode(reading, forKey: .field_reading)
            try row.encode(pendingRomaji, forKey: .field_reading_pending_romaji)
            try row.encode(strip, forKey: .strip)
            try row.encode(enter, forKey: .enter)
            try row.encodeIfPresent(list, forKey: .list)
        }
    }

    private struct Choice: Encodable {
        let text: String
        let reading: String?
        let pendingRomaji: String?
        let enabled: Bool

        enum CodingKeys: String, CodingKey { case text, reading, reading_pending_romaji, enabled }

        func encode(to encoder: Encoder) throws {
            var choice = encoder.container(keyedBy: CodingKeys.self)
            try choice.encode(text, forKey: .text)
            try choice.encode(reading, forKey: .reading)
            try choice.encode(pendingRomaji, forKey: .reading_pending_romaji)
            try choice.encode(enabled, forKey: .enabled)
        }
    }

    private struct ChoiceText: Encodable {
        let text: String
        let reading: String?

        enum CodingKeys: String, CodingKey { case text, reading }

        func encode(to encoder: Encoder) throws {
            var choice = encoder.container(keyedBy: CodingKeys.self)
            try choice.encode(text, forKey: .text)
            try choice.encode(reading, forKey: .reading)
        }
    }

    private struct ReplayError: Error, CustomStringConvertible {
        let description: String
        init(_ description: String) { self.description = description }
    }
}
#endif
