import Synchronization
@testable import KeyboardCore

/// Answers at once with fixed candidates, so tests reach the decoder's results without it. A
/// candidate's learn token and last word are its surface. `lessons` records what the decoder was
/// taught, `contexts` the word each decode of keys came after, "none" without one, `rests`
/// whether each was of keys left after a front part, "rest", or not, "fresh", and `asked` each
/// request for what the open list adds. `fronts` are front parts, offered for keys longer than
/// theirs; the first is the first candidate's own. The candidates in `corrected` are corrections.
struct StubDecoder: Decoding {
    let candidates: [String]
    var textGap: Int64?
    var fronts: [(surface: String, keys: Int)] = []
    var frontListOnly: [String: Bool] = [:]
    var corrected: Set<String> = []
    /// What the open list adds after `candidates`.
    var more: [String] = []
    var failsMore = false
    /// Leaves each request for what the list adds unanswered.
    var holdsMore = false
    /// The keys `decode` leaves waiting, and with an n waiting the candidates of the keys read in
    /// full, which the library gives in place of `candidates`, as it does for kikan. A final
    /// decode of those keys gives the same candidates and leaves nothing waiting.
    var pending = ""
    var whole: [String] = []
    var completions: [String: (surface: String, reading: String)] = [:]
    let lessons = Log()
    let contexts = Log()
    let rests = Log()
    /// The requests for what the list adds, by how many keys they carried, and the word each came after.
    let asked = Log()
    let askedAfter = Log()

    final class Log: Sendable {
        private let lines = Mutex<[String]>([])

        var all: [String] { lines.withLock { $0 } }

        func add(_ line: String) { lines.withLock { $0.append(line) } }
    }

    func decode(_ keys: [Tap], after: DecodeResult.Word?, rest: Bool, final: Bool, commit: Bool) async throws -> DecodeResult {
        if !keys.isEmpty {
            contexts.add(after?.surface ?? "none")
            rests.add(rest ? "rest" : "fresh")
        }
        let candidates = (readsInFull ? whole : candidates).map {
            DecodeResult.Candidate(
                surface: $0, reading: $0, corrected: corrected.contains($0), learn: $0,
                lastWord: .init(reading: $0, surface: $0), pending: readsInFull && !final ? "" : nil
            )
        }
        let completion = completions[keys.map(\.key).joined()].map {
            DecodeResult.Candidate(surface: $0.surface, reading: $0.reading, corrected: false, learn: $0.surface,
                                   lastWord: .init(reading: $0.reading, surface: $0.surface), pending: "")
        }
        return DecodeResult(
            preedit: "", pending: readsInFull && final ? "" : pending, baseline: nil, candidates: candidates, autoApply: false,
            commit: commit ? candidates.first?.surface : nil, commitLearn: commit ? candidates.first?.learn : nil,
            commitLastWord: commit ? candidates.first?.lastWord : nil, textGap: textGap,
            front: final ? [] : fronts.enumerated().filter { $1.keys < keys.count }.map { index, front in
                .init(surface: front.surface, keys: front.keys, learn: front.surface, picked: index > 0,
                      lastWord: .init(reading: front.surface, surface: front.surface),
                      listOnly: frontListOnly[front.surface])
            }, completion: completion
        )
    }

    func more(_ keys: [Tap], after: DecodeResult.Word?, final: Bool, limit: Int) async throws -> [DecodeResult.Candidate] {
        asked.add("more \(keys.count)")
        askedAfter.add(after?.surface ?? "none")
        if failsMore { throw CancellationError() }
        if holdsMore { try await Task.sleep(for: .seconds(3600)) }
        return Array(more.prefix(limit)).map {
            DecodeResult.Candidate(
                surface: $0, reading: $0, corrected: false, learn: $0, lastWord: .init(reading: $0, surface: $0),
                pending: readsInFull ? "" : nil
            )
        }
    }

    private var readsInFull: Bool { pending == "n" && !whole.isEmpty }

    func learn(_ token: String, picked: Bool) {
        lessons.add(picked ? "picked \(token)" : "committed \(token)")
    }

    func learn(reading: String, surface: String, gap: Int64) {
        lessons.add("\(reading) as \(surface), gap \(gap)")
    }

    func learn(sentence tokens: [String], keys: [Tap], after: DecodeResult.Word?) {
        let keys = keys.map(\.key).joined()
        lessons.add("sentence \(tokens.joined(separator: " + ")) of \(keys) after \(after?.surface ?? "none")")
    }
}
