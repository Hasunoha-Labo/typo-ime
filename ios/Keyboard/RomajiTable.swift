import Foundation

/// Mozc's romaji table composed the way the decoder's `romaji.rs` does, so the field shows the
/// same kana as its preedit without waiting for it. Keep it in step with `RomajiTable::compose`
/// there.
struct RomajiTable {
    private struct Rule {
        let output: String
        let pending: String
    }

    private let rules: [String: Rule]
    private let prefixes: Set<String>
    private let extendable: Set<String>
    private let byKana: [Character: [(keys: String, rule: Rule)]]

    init(tsv: String) {
        var rules: [String: Rule] = [:]
        for line in tsv.components(separatedBy: "\n") {
            let cols = line.components(separatedBy: "\t")
            guard cols.count >= 2, !cols[0].isEmpty else { continue }
            rules[cols[0]] = Rule(output: cols[1], pending: cols.count > 2 ? cols[2] : "")
        }
        self.rules = rules
        var prefixes = Set<String>()
        var extendable = Set<String>()
        for romaji in rules.keys {
            for length in 1...romaji.count {
                prefixes.insert(String(romaji.prefix(length)))
                if length < romaji.count { extendable.insert(String(romaji.prefix(length))) }
            }
        }
        self.prefixes = prefixes
        self.extendable = extendable
        var byKana: [Character: [(keys: String, rule: Rule)]] = [:]
        for (keys, rule) in rules where keys.utf8.allSatisfy({ (97...122).contains($0) || $0 == 45 }) {
            guard let first = rule.output.first else { continue }
            byKana[first, default: []].append((keys, rule))
        }
        self.byKana = byKana
    }

    static let bundled: RomajiTable = {
        guard let url = Bundle.main.url(forResource: "romaji", withExtension: "tsv"),
              let tsv = try? String(contentsOf: url, encoding: .utf8)
        else { fatalError("romaji.tsv is missing from the keyboard bundle") }
        return RomajiTable(tsv: tsv)
    }()

    /// A piece of composed text and the keys [start, end) that produced it, as in `romaji.rs`.
    struct Chunk: Equatable {
        let start: Int
        let end: Int
        let text: String
    }

    struct Composition {
        let chunks: [Chunk]
        /// The trailing romaji that has not composed yet.
        let pending: String

        var display: String { chunks.map(\.text).joined() + pending }
    }

    /// Shortest continuation of the actual composing state, across every spelling of the reading.
    func remainingKeys(for reading: String, after composition: Composition) -> Int? {
        let body = composition.chunks.map(\.text).joined()
        guard reading.hasPrefix(body) else { return nil }
        let tail = reading.dropFirst(body.count)
        let initial = composition.pending
        var best: Int?
        func search(_ rest: Substring, pending: String, added: String) {
            let count = added.count
            if let best, count >= best { return }
            guard let kana = rest.first else {
                // A rule may be a prefix of another (n, na, nn), so validate the whole continuation.
                if pending.isEmpty, compose(initial + added, final: true).display == tail {
                    best = count
                }
                return
            }
            for (keys, rule) in byKana[kana] ?? [] where keys.hasPrefix(pending) && rest.hasPrefix(rule.output) {
                search(rest.dropFirst(rule.output.count), pending: rule.pending,
                       added: added + keys.dropFirst(pending.count))
            }
        }
        search(tail, pending: initial, added: "")
        return best
    }

    /// The text an IME shows for `keys`, split into the chunks the keys composed to.
    /// With `final` the trailing romaji resolves too, as when the keys are committed.
    func compose(_ keys: String, final: Bool, continuingLatin: Bool = false) -> Composition {
        var chunks: [Chunk] = []
        var pending = ""

        func resolve(_ end: Int) {
            let start = end - pending.count
            if let rule = rules[pending], rule.pending.count < pending.count {
                let consumed = pending.count - rule.pending.count
                chunks.append(Chunk(start: start, end: start + consumed, text: rule.output))
                pending = rule.pending
                return
            }
            for (offset, ch) in pending.enumerated() {
                chunks.append(Chunk(start: start + offset, end: start + offset + 1, text: String(ch)))
            }
            pending = ""
        }

        var latin = continuingLatin
        for (i, ch) in keys.enumerated() {
            let key = String(ch)
            latin = Literal.startsLatin(ch) || (latin && Literal.continuesLatin(ch))
            // A key of the number or symbol page is never part of a romaji rule: the built-in
            // keyboard keeps . and [ as typed, where Mozc's table reads 。 and 「.
            if latin || Literal.isLiteral(ch) {
                while !pending.isEmpty { resolve(i) }
                chunks.append(Chunk(start: i, end: i + 1, text: String(Literal.text(ch))))
                continue
            }
            while !pending.isEmpty, !prefixes.contains(pending + key) { resolve(i) }
            let candidate = pending + key
            guard prefixes.contains(candidate) else {
                chunks.append(Chunk(start: i, end: i + 1, text: key))
                continue
            }
            pending = candidate
            if let rule = rules[pending], !extendable.contains(pending) {
                let start = i + 1 - pending.count
                chunks.append(Chunk(start: start, end: start + pending.count - rule.pending.count, text: rule.output))
                pending = rule.pending
            }
        }
        while final, !pending.isEmpty { resolve(keys.count) }
        return Composition(chunks: chunks, pending: pending)
    }
}

/// Keys of the number and symbol pages, which go into a composition as they are typed. Keep in
/// step with `literal.rs` in the decoder.
enum Literal {
    /// The number page's hyphen; the letter page's ー key is "-", which the romaji table reads as ー.
    static let hyphen: Character = "\u{2010}"

    static func isLiteral(_ key: Character) -> Bool {
        !(key.isASCII && (key.isLowercase || key == "-")) && !key.isWhitespace
            && !key.unicodeScalars.allSatisfy { $0.properties.generalCategory == .control }
    }

    static func text(_ key: Character) -> Character { key == hyphen ? "-" : key }

    static func startsLatin(_ key: Character) -> Bool { key.isASCII && key.isUppercase }

    static func continuesLatin(_ key: Character) -> Bool {
        (key.isASCII && key.isLetter) || key == "-" || key == hyphen
    }

    static func endsInLatin(_ keys: some BidirectionalCollection<String>) -> Bool {
        for key in keys.reversed() {
            guard key.count == 1, let ch = key.first, continuesLatin(ch) else { return false }
            if startsLatin(ch) { return true }
        }
        return false
    }

    static func isClosingSymbol(_ key: String) -> Bool {
        guard key.count == 1, let ch = key.first else { return false }
        return isLiteral(ch) && !("0"..."9").contains(ch) && !startsLatin(ch)
    }

    /// The text of the symbols typed last after other keys: the number and symbol pages' keys
    /// other than digits. Only the keys tell them, since the letter page types symbols too (zl
    /// reads →). Empty when every key is one.
    static func trailingSymbols(_ keys: [String]) -> String {
        let symbols = keys.reversed().prefix(while: isClosingSymbol)
        guard symbols.count < keys.count else { return "" }
        return String(symbols.reversed().joined().map(text))
    }

    /// What a press of a character key puts in the composition, or nil when it goes into the text
    /// as it is. On the Japanese keyboard the number and symbol pages' keys join the composition,
    /// as the built-in keyboard's do, and convert with the kana around them.
    static func typed(_ id: String, language: String, onLetters: Bool) -> String? {
        guard language == "ja" else { return nil }
        return onLetters ? id : composed(id)
    }

    /// The key a press on the number or symbol page puts in the composition. ? and ! go in in
    /// full width beside the 。 and 、 of the same row, as the built-in keyboard types them.
    static func composed(_ id: String) -> String {
        switch id {
        case "-": String(hyphen)
        case "?": "？"
        case "!": "！"
        default: id
        }
    }
}
