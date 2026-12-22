import Foundation
import os
import Synchronization
import TypoIMEFFI
#if SWIFT_PACKAGE
import Trials
#endif

/// The decoder in the keyboard's own process: the Rust library over the dictionary the Japanese
/// keyboard bundles. Decodes run one at a time, since each already spreads over the cores.
final class LocalDecoder: Decoding, @unchecked Sendable {
    static let limit = 8
    private static let log = Logger(subsystem: "local.ime-poc.typoime", category: "decode")

    private let path: String
    private let ngram: String?
    private let learning: URL?
    private let english: (words: String, letters: String)?
    private let defaults: UserDefaults?
    private let settings: Settings?
    private let typedFirstSteps: UInt8
    private let queue: DispatchQueue
    private let appearances: Appearances?
    private let kaomojiPath: String?
    private let firstDecodeFinished = Atomic(false)
    var closesTrailingSymbols: Bool { typedFirstSteps != 0 }
    var isReady: Bool { firstDecodeFinished.load(ordering: .relaxed) }

    fileprivate final class State {
        var decoder: OpaquePointer?
        var opened = false
        var ready = false
        var triedKaomoji = false
        var appliedRerank: Bool?
        var appliedTypedFirst: UInt8 = 0

        deinit { if let decoder { typo_decoder_free(decoder) } }
    }

    final class Appearances: @unchecked Sendable {
        fileprivate let queue = DispatchQueue(label: "TypoIME.decoder", qos: .userInitiated)
        fileprivate let request: LearningReset
        fileprivate var current = State()

        init(request: LearningReset) { self.request = request }

        fileprivate func prepare(_ client: LocalDecoder) {
            client.state = current
            if let request = request.read(), let directory = client.learning {
                client.openDecoder()
                let previous = client.state
                guard let decoder = previous.decoder,
                      let replacement = typo_decoder_prepare_reset(decoder, directory.path, request.uuidString) else {
                    LocalDecoder.log.error("Could not reset the conversion learning directory")
                    return
                }
                if replacement != decoder {
                    let state = State()
                    state.decoder = replacement
                    state.opened = true
                    state.ready = previous.ready
                    state.triedKaomoji = previous.triedKaomoji
                    state.appliedRerank = previous.appliedRerank
                    state.appliedTypedFirst = previous.appliedTypedFirst
                    client.state = state
                }
                current = client.state
            }
        }
    }

    // Each appearance retains the decoder it bound on queue. An older controller can finish
    // and save with its own learning mark after another appearance has applied the reset.
    private var state = State()
    private var report: @Sendable (OpenStep) -> Void = { _ in }

    enum OpenStep: Sendable {
        case start, dictionary, ngram, learning, english, ready
    }

    struct Settings: Sendable {
        let rerank: Bool
        let liveConversion: Bool
    }

    /// What the decoder learns is kept in the directory `learning`; without one it lasts only as
    /// long as the decoder. With `english`, the word list and letter n-gram, it also offers keys
    /// spelled in Latin letters. Without the character n-gram at `ngram`, conversions keep the
    /// dictionary's order.
    init(
        path: String, ngram: String? = nil, learning: URL? = nil, english: (words: String, letters: String)? = nil,
        defaults: UserDefaults? = nil, typedFirstSteps: UInt8 = 31, settings: Settings? = nil,
        kaomoji: String? = nil, appearances: Appearances? = nil
    ) {
        self.appearances = appearances
        self.queue = appearances?.queue ?? DispatchQueue(label: "TypoIME.decoder", qos: .userInitiated)
        self.path = path
        self.kaomojiPath = kaomoji
        self.ngram = ngram
        self.learning = learning
        self.english = english
        self.defaults = defaults
        self.settings = settings
        self.typedFirstSteps = typedFirstSteps
    }

    // AppGroup lives in the Trials target this target cannot use, so the derivation is mirrored
    // here: the extension's bundle ID adds ".ja" or ".en" to the app's, and the group is
    // "group." plus the app's.
    static func appGroupSuiteName(bundleIdentifier: String) -> String {
        "group." + (bundleIdentifier.lastIndex(of: ".").map { String(bundleIdentifier[..<$0]) } ?? bundleIdentifier)
    }

    private var sharedDefaults: UserDefaults? {
        defaults ?? Bundle.main.bundleIdentifier.flatMap { UserDefaults(suiteName: Self.appGroupSuiteName(bundleIdentifier: $0)) }
    }

    static func fromBundle() -> LocalDecoder? { bundled?() }

    private static let bundled: (() -> LocalDecoder)? = Bundle.main.path(forResource: "mozc", ofType: "tlex").map { path in
        let id = Bundle.main.bundleIdentifier
        let appearances = Appearances(request: LearningReset(group: {
            id.flatMap {
                FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: appGroupSuiteName(bundleIdentifier: $0))
            }
        }))
        let ngram = Bundle.main.path(forResource: "tatoeba", ofType: "tng")
        let learning = LearningReset.directory()
        let english = Bundle.main.path(forResource: "words", ofType: "tew").flatMap { words in
            Bundle.main.path(forResource: "letters-within", ofType: "tng").map { (words, $0) }
        }
        let kaomoji = Bundle.main.path(forResource: "emoticon", ofType: "tsv")
        return {
            LocalDecoder(path: path, ngram: ngram, learning: learning, english: english,
                         kaomoji: kaomoji, appearances: appearances)
        }
    }

    func prepareAppearance(notice: @escaping @Sendable () -> Void = {}) {
        queue.async {
            self.appearances?.prepare(self)
            self.openDecoder()
            self.firstDecodeFinished.store(self.state.ready, ordering: .relaxed)
            if let decoder = self.state.decoder, typo_decoder_reset_notice(decoder, false) { notice() }
        }
    }

    func resetNoticeShown() {
        queue.async {
            if let decoder = self.state.decoder { _ = typo_decoder_reset_notice(decoder, true) }
        }
    }

    /// Tells `report`, on the decoder's queue, as each table opens and the first request is answered.
    func reportOpening(_ report: @escaping @Sendable (OpenStep) -> Void) {
        queue.async { self.report = report }
    }

#if SWIFT_PACKAGE && os(macOS)
    func useIndependentSearchesForTesting() async throws {
        try await onQueue {
            self.openDecoder()
            guard let decoder = self.state.decoder, typo_decoder_use_independent_searches(decoder) else {
                throw DecoderError.unavailable
            }
        }
    }
#endif

    func decode(_ keys: [Tap], after: DecodeResult.Word?, rest: Bool, final: Bool, commit: Bool) async throws -> DecodeResult {
        try await onQueue { try self.decodeNow(keys, after: after, rest: rest, final: final, commit: commit) }
    }

    func more(_ keys: [Tap], after: DecodeResult.Word?, final: Bool, limit: Int) async throws -> [DecodeResult.Candidate] {
        try await onQueue { try self.moreNow(keys, after: after, final: final, limit: limit) }
    }

    private func onQueue<T>(_ work: @escaping () throws -> T) async throws -> T {
        let cancelled = Cancelled()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                queue.async {
                    // Typing on cancels requests for keys that have changed; one still waiting
                    // here is not worth the decode.
                    if cancelled.flag.load(ordering: .relaxed) {
                        continuation.resume(throwing: CancellationError())
                    } else {
                        continuation.resume(with: Result { try work() })
                    }
                }
            }
        } onCancel: {
            cancelled.flag.store(true, ordering: .relaxed)
        }
    }

    private final class Cancelled: Sendable {
        let flag = Atomic(false)
    }

    private func openDecoder() {
        guard !state.opened else { return }
        state.opened = true
        report(.start)
        let decoder = typo_decoder_open(path)
        state.decoder = decoder
        report(.dictionary)
        if let decoder, let ngram, !typo_decoder_open_ngram(decoder, ngram) {
            Self.log.error("The character n-gram could not be read; conversions keep the dictionary's order")
        }
        report(.ngram)
        if let decoder, let learning, !typo_decoder_open_memory(decoder, learning.path) {
            Self.log.error("Learning is off: an update of its file stopped halfway and cannot be finished")
        }
        report(.learning)
        if let decoder, let english, !typo_decoder_open_english(decoder, english.words, english.letters) {
            Self.log.error("English words are off: their tables cannot be read")
        }
        report(.english)
    }

    private func decodeNow(
        _ keys: [Tap], after: DecodeResult.Word?, rest: Bool, final: Bool, commit: Bool
    ) throws -> DecodeResult {
        openDecoder()
        defer {
            if !state.ready {
                state.ready = true
                firstDecodeFinished.store(true, ordering: .relaxed)
                report(.ready)
            }
        }
        guard let decoder = state.decoder else { throw DecoderError.unavailable }
        applySettings(decoder)
        let taps = Self.taps(keys)
        var json: UnsafeMutablePointer<CChar>?
        let elapsed = ContinuousClock().measure {
            json = taps.withUnsafeBufferPointer {
                typo_decoder_decode_after(
                    decoder, after?.reading, after?.surface, rest, $0.baseAddress, $0.count, final, commit, Self.limit
                )
            }
        }
        let ms = elapsed / .milliseconds(1)
        let memory = Self.memory
        let mib = { (bytes: UInt64) in Double(bytes) / 1_048_576 }
        // Without .public a Release build on a device logs these numbers as <private>.
        Self.log.notice("""
            keys=\(taps.count, privacy: .public) final=\(final, privacy: .public) \
            commit=\(commit, privacy: .public) after=\(after != nil, privacy: .public) ms=\(ms, format: .fixed(precision: 2), privacy: .public) \
            phys_footprint_mib=\(mib(memory.phys_footprint), format: .fixed(precision: 1), privacy: .public) \
            peak_mib=\(mib(memory.peak), format: .fixed(precision: 1), privacy: .public) \
            limit_remaining_mib=\(mib(memory.limit_remaining), format: .fixed(precision: 1), privacy: .public)
            """)
        guard let json else { throw DecoderError.failed }
        defer { typo_string_free(json) }
        return try JSONDecoder().decode(DecodeResult.self, from: Data(bytes: json, count: strlen(json)))
    }

    // Asked for after a decode of the same keys, which opened the decoder.
    private func moreNow(_ keys: [Tap], after: DecodeResult.Word?, final: Bool, limit: Int) throws -> [DecodeResult.Candidate] {
        guard let decoder = state.decoder else { throw DecoderError.unavailable }
        if let kaomojiPath, !state.triedKaomoji {
            state.triedKaomoji = true
            if !typo_decoder_open_kaomoji(decoder, kaomojiPath) {
                Self.log.error("The kaomoji table could not be read")
            }
        }
        applySettings(decoder)
        let taps = Self.taps(keys)
        var json: UnsafeMutablePointer<CChar>?
        let elapsed = ContinuousClock().measure {
            json = taps.withUnsafeBufferPointer {
                typo_decoder_more(decoder, after?.reading, after?.surface, $0.baseAddress, $0.count, final, Self.limit, limit)
            }
        }
        guard let json else { throw DecoderError.failed }
        defer { typo_string_free(json) }
        let more = try JSONDecoder().decode(MoreResult.self, from: Data(bytes: json, count: strlen(json))).candidates
        let mib = Double(Self.memory.phys_footprint) / 1_048_576
        Self.log.notice("""
            more keys=\(taps.count, privacy: .public) count=\(more.count, privacy: .public) \
            ms=\(elapsed / .milliseconds(1), format: .fixed(precision: 2), privacy: .public) \
            phys_footprint_mib=\(mib, format: .fixed(precision: 1), privacy: .public)
            """)
        return more
    }

    private static func taps(_ keys: [Tap]) -> [TypoTap] {
        keys.map { TypoTap(key: $0.key.unicodeScalars.first?.value ?? 0, x: $0.x, y: $0.y) }
    }

    /// The switch is held in the app and can change while this decoder lives, so every decode
    /// re-reads it. The setter swaps in a decoder with the new parameters, so it runs only when
    /// the value moved; a failure leaves the remembered value behind, so the next decode retries.
    private func applySettings(_ decoder: OpaquePointer) {
        let defaults = settings == nil ? sharedDefaults : nil
        let rerank = settings?.rerank ?? defaults?.bool(forKey: "rerank") ?? false
        if rerank != state.appliedRerank {
            if typo_decoder_set_rerank(decoder, rerank) {
                state.appliedRerank = rerank
            } else {
                Self.log.error("The rerank setting could not be applied; conversions keep the dictionary's order")
            }
        }
        let live = settings?.liveConversion ?? defaults?.bool(forKey: "liveConversion") ?? false
        let liveSteps = live ? typedFirstSteps : 0
        if liveSteps != state.appliedTypedFirst, typo_decoder_set_typed_first(decoder, liveSteps) {
            state.appliedTypedFirst = liveSteps
        }
    }

    // A token comes from a decode, which opened the decoder.
    func learn(_ token: String, picked: Bool) {
        queue.async {
            if let decoder = self.state.decoder { typo_decoder_learn(decoder, token, picked) }
        }
    }

    func learn(reading: String, surface: String, gap: Int64) {
        queue.async {
            if let decoder = self.state.decoder { typo_decoder_learn_text(decoder, reading, surface, gap) }
        }
    }

    func learn(sentence tokens: [String], keys: [Tap], after: DecodeResult.Word?) {
        let taps = Self.taps(keys)
        guard let data = try? JSONEncoder().encode(tokens), let json = String(data: data, encoding: .utf8) else { return }
        queue.async {
            guard let decoder = self.state.decoder else { return }
            taps.withUnsafeBufferPointer {
                _ = typo_decoder_learn_sentence(decoder, after?.reading, after?.surface, $0.baseAddress, $0.count, json)
            }
        }
    }

    /// Writes what was learned since the last save, after the decodes and lessons already asked.
    func saveLearning() {
        queue.async {
            if let current = self.appearances?.current, self.state !== current { return }
            if let decoder = self.state.decoder, !typo_decoder_save(decoder) {
                Self.log.error("Could not save what the keyboard learned")
            }
        }
    }

    /// The keyboard's phys_footprint, its peak and how far it is from the limit, in bytes.
    static var memory: TypoMemory { typo_memory() }
}
