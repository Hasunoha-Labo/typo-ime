import Foundation

enum NumberMark: String {
    case period = "。"
    case comma = "、"

    var halfWidth: String { self == .period ? "." : "," }
}

/// One key press as the decoder takes it: the key and the tap point in layout units.
struct Tap: Equatable {
    let key: String
    let x: Double
    let y: Double
    var numberMark: NumberMark?

    init(key: String, x: Double, y: Double) {
        self.key = key
        self.x = (x * 1000).rounded() / 1000
        self.y = (y * 1000).rounded() / 1000
    }

    var atPrefixEnd: Tap {
        guard let numberMark, key != numberMark.rawValue else { return self }
        return spelled(numberMark.rawValue)
    }

    func spelled(_ spelling: String) -> Tap {
        var tap = Tap(key: spelling, x: x, y: y)
        tap.numberMark = numberMark
        return tap
    }
}

struct DecodeResult: Decodable {
    /// A word of a conversion, as the decoder reads and spells it.
    struct Word: Decodable, Equatable, Sendable {
        let reading: String
        let surface: String
    }

    struct Candidate: Decodable, Equatable {
        let surface: String
        let reading: String
        let corrected: Bool
        /// What `Decoding.learn` takes to teach the decoder this candidate.
        let learn: String?
        /// The word the candidate ends with, which keys typed after its commit are decoded after.
        let lastWord: Word?
        /// The keys spelled in Latin letters: every one of them, the pending ones too.
        let english: Bool
        /// The keys still waiting after it, when not those of the result: for keys ending on a
        /// waiting n, the strip and the open list offer what they read in full, with the n taken.
        let pending: String?
        let kaomoji: Bool?

        func text(pending: String) -> String {
            surface + (english ? "" : self.pending ?? pending)
        }

        init(
            surface: String, reading: String, corrected: Bool, learn: String?, lastWord: Word?, english: Bool = false,
            pending: String? = nil, kaomoji: Bool? = nil
        ) {
            self.surface = surface
            self.reading = reading
            self.corrected = corrected
            self.learn = learn
            self.lastWord = lastWord
            self.english = english
            self.pending = pending
            self.kaomoji = kaomoji
        }

        enum CodingKeys: String, CodingKey {
            case surface, reading, corrected, learn, english, pending, kaomoji
            case lastWord = "last_word"
        }
    }

    /// A conversion of the front of the keys, which commits it and leaves the keys after it in the
    /// composition.
    struct Front: Decodable, Equatable {
        let surface: String
        /// How many keys it converts, counted from the first.
        let keys: Int
        /// What `Decoding.learn(sentence:keys:after:)` takes for this part, or `Decoding.learn` for
        /// it alone.
        let learn: String
        /// False for the first candidate's own front, which a choice only strengthens.
        let picked: Bool
        let lastWord: Word?
        let listOnly: Bool?

        init(surface: String, keys: Int, learn: String, picked: Bool, lastWord: Word?, listOnly: Bool? = nil) {
            self.surface = surface
            self.keys = keys
            self.learn = learn
            self.picked = picked
            self.lastWord = lastWord
            self.listOnly = listOnly
        }

        enum CodingKeys: String, CodingKey {
            case surface, keys, learn, picked
            case listOnly = "list_only"
            case lastWord = "last_word"
        }
    }

    let preedit: String
    let pending: String
    let baseline: Candidate?
    var candidates: [Candidate]
    let autoApply: Bool
    /// What a commit of the same keys inserts, when the request asked for it.
    var commit: String?
    /// The `learn` and `lastWord` of the candidate that `commit` inserts.
    var commitLearn: String?
    var commitLastWord: Word?
    /// What `Decoding.learn(reading:surface:gap:)` takes for a conversion of the reading that the
    /// candidates leave out.
    let textGap: Int64?
    /// The baseline of the full decode shown while a lone n waits.
    var stripBaseline: Candidate? = nil
    var finalReading: FinalReading? = nil

    struct FinalReading: Decodable {
        let reading: String
        let tailCompletion: Bool
        let rivalGap: Int64?

        enum CodingKeys: String, CodingKey {
            case reading
            case tailCompletion = "tail_completion"
            case rivalGap = "rival_gap"
        }
    }
    var front: [Front] = []
    var completion: Candidate? = nil
    var extraCompletion: Candidate? = nil

    enum CodingKeys: String, CodingKey {
        case preedit, pending, baseline, candidates, commit, front, completion
        case extraCompletion = "extra_completion"
        case autoApply = "auto_apply"
        case commitLearn = "commit_learn"
        case commitLastWord = "commit_last_word"
        case textGap = "text_gap"
        case stripBaseline = "strip_baseline"
        case finalReading = "final_reading"
    }
}

extension DecodeResult {
    func prependingSymbols(_ symbols: String, keyCount: Int) -> Self {
        guard keyCount > 0 else { return self }
        return Self(
            preedit: symbols + preedit, pending: pending, baseline: baseline?.prepending(symbols),
            candidates: candidates.map { $0.prepending(symbols) }, autoApply: autoApply,
            commit: commit.map { symbols + $0 }, commitLearn: commitLearn, commitLastWord: commitLastWord,
            textGap: textGap, stripBaseline: stripBaseline?.prepending(symbols),
            finalReading: finalReading.map {
                .init(reading: symbols + $0.reading, tailCompletion: $0.tailCompletion, rivalGap: $0.rivalGap)
            },
            front: front.map {
                .init(surface: symbols + $0.surface, keys: keyCount + $0.keys, learn: $0.learn,
                      picked: $0.picked, lastWord: $0.lastWord, listOnly: $0.listOnly)
            },
            completion: completion?.prepending(symbols), extraCompletion: extraCompletion?.prepending(symbols)
        )
    }
}

/// What `typo_decoder_more` returns.
struct MoreResult: Decodable {
    let candidates: [DecodeResult.Candidate]
}

enum DecoderError: Error {
    /// The dictionary is missing from the keyboard or cannot be read.
    case unavailable
    case failed
}

/// What Composer asks of the decoder, so tests can answer in its place.
protocol Decoding: Sendable {
    /// Enables the typed-first Enter rules before a trailing symbol when live conversion is on.
    var closesTrailingSymbols: Bool { get }
    /// With `commit`, the decoder also decodes the keys with final=true and returns the text
    /// that a commit inserts, so Enter need not ask again. With `after`, the keys were typed right
    /// after that word was committed, and their first word converts as it would after it. With
    /// `rest`, they are what is left of a composition a front part was committed from, and offer
    /// front parts down to the last bunsetsu.
    func decode(_ keys: [Tap], after: DecodeResult.Word?, rest: Bool, final: Bool, commit: Bool) async throws -> DecodeResult
    /// The candidates the open list adds after those `decode` gives for the same keys: the other
    /// spellings the dictionary has of the readings they show, every one for a reading typed as it
    /// is or the first candidate's, and at most `limit` of the rest.
    func more(_ keys: [Tap], after: DecodeResult.Word?, final: Bool, limit: Int) async throws -> [DecodeResult.Candidate]
    /// Teaches the decoder a candidate by its `learn`. One the user chose, `picked`, comes first
    /// the next time its keys are typed; one committed as the first only strengthens what earlier
    /// picks taught.
    func learn(_ token: String, picked: Bool)
    /// Teaches the decoder `surface` for `reading`, a conversion it did not offer, with the
    /// `textGap` of the result the user chose it from.
    func learn(reading: String, surface: String, gap: Int64)
    /// Teaches the decoder a sentence committed a part at a time, as one candidate of `keys` typed
    /// after `after`: `tokens` are the `learn` of each front part in turn and then of the
    /// candidate the keys after them went in as.
    func learn(sentence tokens: [String], keys: [Tap], after: DecodeResult.Word?)
}

extension Decoding {
    var closesTrailingSymbols: Bool { false }

    func decode(_ keys: [Tap], after: DecodeResult.Word?, final: Bool, commit: Bool) async throws -> DecodeResult {
        try await decode(keys, after: after, rest: false, final: final, commit: commit)
    }

    func decode(_ keys: [Tap], final: Bool, commit: Bool) async throws -> DecodeResult {
        try await decode(keys, after: nil, final: final, commit: commit)
    }
}

extension DecodeResult.Candidate {
    func prepending(_ symbols: String) -> Self {
        Self(surface: symbols + surface, reading: symbols + reading, corrected: corrected, learn: learn,
             lastWord: lastWord, english: english, pending: pending, kaomoji: kaomoji)
    }

    /// The candidate with `symbols`, typed after its letters, after it: it teaches what it does
    /// without them, and keys typed after its commit convert after the last symbol.
    func appending(_ symbols: String) -> Self {
        guard let last = symbols.last else { return self }
        return Self(
            surface: surface + symbols, reading: reading + symbols, corrected: corrected, learn: learn,
            lastWord: .init(reading: String(last), surface: String(last)), english: english, pending: pending
        )
    }

    /// The text of the candidate as the letters before `symbols` offer it; `appending` sets its
    /// last word again.
    func dropping(_ symbols: String) -> Self {
        guard !symbols.isEmpty, surface.hasSuffix(symbols), reading.hasSuffix(symbols) else { return self }
        return Self(
            surface: String(surface.dropLast(symbols.count)), reading: String(reading.dropLast(symbols.count)),
            corrected: corrected, learn: learn, lastWord: lastWord, english: english, pending: pending
        )
    }
}
