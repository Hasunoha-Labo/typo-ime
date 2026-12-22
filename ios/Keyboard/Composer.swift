import Foundation

/// The romaji keys typed since the last commit and what the decoder made of them.
@MainActor
final class Composer {
    struct Choice: Equatable {
        let text: String
        let enabled: Bool
        var source: Source = .local

        enum Source: Equatable {
            /// The decoder's candidate at this index, which converts every key.
            case decoded(Int)
            /// The decoder's front part at this index, which converts the first keys only.
            case front(Int)
            /// What the open list added at this index, which converts every key.
            case added(Int)
            case completion
            case extraCompletion
            case local
        }
    }

    private(set) var keys: [Tap] = []
    private(set) var selected = -1
    private(set) var committing = false
    /// The keyboard let go of the composition while a commit waited for the decoder, so the field
    /// keeps the keys as kana and nothing the commit would have inserted.
    private var abandoned = false
    private(set) var error: String?
    var onChange: () -> Void = {}

    /// Kana that a backspace left but the keys cannot compose to, in chunks so each backspace
    /// removes one: once "kitte" loses て, "kit" reads きt, so きっ is held until a key makes the
    /// keys show it again, as a "t" does.
    private var held: [String]?
    /// Held kana that the next key did not continue, kept in front of the keys. The decoder sees
    /// only the keys, since no taps compose to it.
    private var prefix: [String] = []

    /// Decoder results by how many leading keys they read, using the spelling at that prefix.
    private var readings: [Int: DecodeResult] = [:]

    /// Requests on their way. Several can be out at once, so the newest keys never wait for the
    /// answer to older ones; answers that no longer match the keys are dropped.
    private var requests: [(keys: [Tap], task: Task<DecodeResult, Error>)] = []
    private static let maxRequests = 3
    /// What the open list adds after the decoder's candidates for `keys`. Asked for only once the
    /// list or the space key looks past the strip, since it costs a decode of its own.
    private var more: (keys: [Tap], candidates: [DecodeResult.Candidate])?
    private var moreRequest: (id: Int, keys: [Tap], task: Task<Void, Never>, since: ContinuousClock.Instant)?
    /// How long the space key waits on the last choice for what the list adds. The list answers in
    /// tens of milliseconds; past this the key steps as it would with nothing to add, so it is
    /// never held by an answer that does not come.
    var listWait: Duration = .milliseconds(500)
    private var moreRequests = 0
    /// Whether these keys' list was looked at, so its candidates come once the decoder has read
    /// every key.
    private var wantsMore = false
    static let moreLimit = 40
    private var client: (any Decoding)?

    func useDecoder(_ client: any Decoding) {
        settleFronts(rest: nil)
        self.client = client
    }
    private let table: RomajiTable
    private let liveConversionEnabled: () -> Bool
    private let autoCommitSymbols: () -> Bool
    private let tailCompletionMargin: Int64
    private let commitSettledPreview: Bool
    var liveConversion: Bool { liveConversionEnabled() }
    /// The conversion already shown when a key was pressed. Late answers for shorter prefixes
    /// can still serve the strip and Backspace, but cannot replace this provisional text.
    private typealias LivePrefix = (count: Int, pendingCount: Int, text: String)
    private var livePrefix: LivePrefix?
    /// The text before the cursor, as the field reports it.
    private let textBefore: () -> String?
    /// The word committed last. Keys typed next convert after it while the text before the cursor
    /// still ends with it; once that text does not, it is forgotten. It is checked against the text
    /// rather than reset in textDidChange, because iOS sends that for the keyboard's own insertText too.
    private var committed: DecodeResult.Word?
    /// The word this composition's keys convert after, settled at its first key.
    private var after: DecodeResult.Word?
    /// The front parts committed from this composition, the keys they converted and the word the
    /// first came after. They are learned once the keys after them are committed: as the sentence
    /// they make with that candidate, as if it had been picked whole, or else each on its own.
    /// Learned as each was chosen, the gap the sentence lacked to come first would sit on a short
    /// part and turn every input with its reading, as 降るので did to 旗を振るので.
    private var fixed: (after: DecodeResult.Word?, keys: [Tap], fronts: [DecodeResult.Front])?

    convenience init(
        client: (any Decoding)?, table: RomajiTable = .bundled, textBefore: @escaping () -> String? = { nil }
    ) {
        self.init(client: client, table: table, liveConversion: { false }, textBefore: textBefore)
    }

    init(
        client: (any Decoding)?, table: RomajiTable = .bundled,
        liveConversion: @escaping () -> Bool, tailCompletionMargin: Int64 = 3_000,
        commitSettledPreview: Bool = false, autoCommitSymbols: @escaping () -> Bool = { true }, textBefore: @escaping () -> String? = { nil }
    ) {
        self.client = client
        self.table = table
        self.liveConversionEnabled = liveConversion
        self.tailCompletionMargin = tailCompletionMargin
        self.commitSettledPreview = commitSettledPreview
        self.autoCommitSymbols = autoCommitSymbols
        self.textBefore = textBefore
    }

    var endsInLatin: Bool { held == nil && Literal.endsInLatin(keys.lazy.map(\.key)) }

    var isComposing: Bool { !keys.isEmpty || !prefix.isEmpty }

    var japaneseLeft: JapaneseLeft {
        guard isComposing else { return JapaneseLeft(textBefore()?.last) }
        let last = markedText.last
        switch JapaneseLeft(last) {
        case .letter where endsInLatin: return .letter
        case .digit where held == nil && keys.last?.key.first == last: return .digit
        default: return .other
        }
    }

    /// Whether the keys alone spell the composition, with no kana held or kept in front of them.
    var keysCoverComposition: Bool { prefix.isEmpty && held == nil }

    /// The reading of every typed key, once the decoder has answered for all of them. Nil while
    /// kana are held, since the reading of the keys leaves them out.
    var current: DecodeResult? { held == nil ? reading(through: keys.count) : nil }

    /// A prefix's last tap can have a different spelling when followed by another tap.
    /// Keep that prefix's result for Backspace, but do not show it over the changed spelling.
    private func reading(through count: Int) -> DecodeResult? {
        guard let result = readings[count], count <= keys.count else { return nil }
        return count == 0 || keys[count - 1] == keys[count - 1].atPrefixEnd ? result : nil
    }

    private var latest: (count: Int, result: DecodeResult)? {
        readings.compactMap { count, _ in reading(through: count).map { (count, $0) } }
            .max { $0.0 < $1.0 }
    }

    var candidates: [DecodeResult.Candidate] { held == nil ? latest?.result.candidates ?? [] : [] }

    private var added: [DecodeResult.Candidate] {
        guard current != nil, let more, more.keys == keys else { return [] }
        return more.candidates
    }

    private struct ListedChoice: Equatable {
        let choice: Choice
        var candidate: DecodeResult.Candidate?
        var front: DecodeResult.Front?
        // Outside live conversion, a completion can move a duplicate without changing its Space rank.
        var spaceRank: Int?
    }

    // Button indexes refer to this snapshot, including the token and the last word shown.
    private var listed: [ListedChoice] = []
    // Space can reach a face with the list closed, when the keys are visible. Until one is
    // selected, the closed strip ends at the same choice it would show without faces.
    private var shown: ArraySlice<ListedChoice> {
        if listed.last?.candidate?.kaomoji != true || listOpen
            || (listed.indices.contains(selected) && listed[selected].candidate?.kaomoji == true) {
            return listed[...]
        }
        return listed.prefix { $0.candidate?.kaomoji != true }
    }

    var choices: [Choice] { shown.map(\.choice) }
    var choiceReadings: [String?] { shown.map { $0.candidate?.reading } }
    struct Pin {
        var candidate: DecodeResult.Candidate
        let firstIndex: Int
        let correctionsAhead: [String]
    }

    private(set) var pinned: Pin?
    // These pins belong to the same prefixes as the cached decodes. A wrong key can clear a pin
    // on the current strip without clearing the pin of the prefix Backspace will return to.
    private var pins: [Int: Pin] = [:]
    struct AdditionalPin {
        let candidate: DecodeResult.Candidate
        let firstIndex: Int
        var paired: DecodeResult.Candidate?
        var beforePaired = false
    }

    private(set) var additionalPin: AdditionalPin?
    private var additionalHistory: [Int: AdditionalPin] = [:]
    private var listOpen = false
    private var listInteracting = false
    private var listReplies: [(Composer) -> Void] = []
    var pendingListReplyCount: Int { listReplies.count }

    func setListOpen(_ open: Bool) {
        guard open != listOpen else { return }
        listOpen = open
        refreshChoices()
        onChange()
        if !open { setListInteracting(false) }
    }

    func setListInteracting(_ active: Bool) {
        listInteracting = active
        guard !active, !listReplies.isEmpty else { return }
        let replies = listReplies
        listReplies.removeAll()
        for reply in replies { reply(self) }
    }

    // Selection and recording both use an index into listed. Hold the reply itself so the
    // view, that index and the data it commits all refer to the same candidate.
    func deliverListReply(_ apply: @escaping (Composer) -> Void) {
        if listOpen, listInteracting { listReplies.append(apply) }
        else { apply(self) }
    }

    private var symbolSegments: Bool { liveConversion && autoCommitSymbols() && client?.closesTrailingSymbols == true }

    private func leadingSymbols(in keys: some Collection<Tap>) -> (count: Int, text: String) {
        guard symbolSegments else { return (0, "") }
        let symbols = keys.prefix { Literal.isClosingSymbol($0.key) }
        guard symbols.count < keys.count else { return (0, "") }
        return (symbols.count, String(symbols.map(\.key).joined().map(Literal.text)))
    }

    private var protectsShortReading: Bool {
        liveConversion && held == nil && (1...2).contains(keys.count - leadingSymbols(in: keys).count)
            && closingSymbols(in: keys).isEmpty
    }

    private func closingSymbols(in keys: [Tap]) -> String {
        guard liveConversion, client?.closesTrailingSymbols == true else { return "" }
        return Literal.trailingSymbols(keys.map(\.key))
    }

    private func shortReading(final: Bool) -> String { shortReading(keys, final: final) }

    private func shortReading(_ keys: [Tap], final: Bool) -> String {
        let symbols = leadingSymbols(in: keys)
        let body = keys.dropFirst(symbols.count)
        let typed = composition(of: body)
        guard !typed.pending.isEmpty else { return symbols.text + typed.display }
        let finished = composition(of: body, final: true)
        // A doubled consonant with no vowel yet is still two pending letters.
        if finished.chunks.first?.text == "っ" { return String(keys.map(\.key).joined().map(Literal.text)) }
        return symbols.text + (final ? finished.display : typed.display)
    }

    /// The first whole candidate that uses only the observed keys, or the local reading if none
    /// is offered. Completions and front parts are still choices but cannot be this automatic pick.
    private func shortLead(in result: DecodeResult?, for body: [Tap]? = nil) -> (text: String, index: Int?) {
        let taps = body ?? keys
        let reading = shortReading(taps, final: true)
        guard let result else { return (reading, nil) }
        let letters = String(taps.map(\.key).joined().map(Literal.text))
        let bodyLetters = letters.dropFirst(leadingSymbols(in: taps).text.count)
        let onlyPendingLetters = reading == letters && bodyLetters.utf8.allSatisfy { (97...122).contains($0) }
        let index = result.candidates.firstIndex { candidate in
            guard !candidate.corrected else { return false }
            let pending = candidate.pending ?? result.pending
            if onlyPendingLetters, candidate.text(pending: result.pending) != letters { return false }
            // Keep exact English spellings (e.g. OK); a lone n is read as ん.
            return candidate.english ? bodyLetters != "n" && candidate.reading == letters
                : candidate.reading + pending == reading
        }
        guard let index else { return (reading, nil) }
        return (result.candidates[index].text(pending: result.pending), index)
    }

    private func refreshChoices() {
        let previous = listed.indices.contains(selected) ? listed[selected] : nil
        let ready = current != nil
        let pending = current?.pending ?? ""
        let prefix = prefix.joined()
        let text = { (candidate: DecodeResult.Candidate) in prefix + candidate.text(pending: pending) }
        let decoded = candidates
        let whole = decoded.enumerated().map {
            ListedChoice(choice: Choice(text: text($1), enabled: ready, source: .decoded($0)), candidate: $1)
        }
        let parts = frontChoices(listOnly: false, ready: ready)
        let leadingCorrections = decoded.dropFirst().prefix { $0.corrected }
        let head = 1 + leadingCorrections.count
        let locals = local.filter { item in !(ready && whole.contains { item == $0.choice.text }) }
            .map { ListedChoice(choice: Choice(text: $0, enabled: true)) }
        listed = Array(whole.prefix(head)) + parts + whole.dropFirst(head) + locals
        if !whole.isEmpty {
            putCompletion(corrections: leadingCorrections, parts: parts.count, text: text, ready: ready)
        }
        for index in listed.indices { listed[index].spaceRank = index }
        appendMore()
        if !whole.isEmpty {
            putAdditionalCompletion(parts: parts.count, text: text, ready: ready)
        }
        if protectsShortReading {
            let lead = shortLead(in: current)
            if let index = lead.index,
               let at = listed.firstIndex(where: { $0.choice.source == .decoded(index) }) {
                listed.insert(listed.remove(at: at), at: 0)
            } else {
                let text = prefix + lead.text
                if let at = listed.firstIndex(where: { $0.choice.source == .local && $0.choice.text == text }) {
                    listed.remove(at: at)
                }
                listed.insert(ListedChoice(choice: Choice(text: text, enabled: true)), at: 0)
            }
        } else if liveConversion, let current, current.candidates.first?.corrected == true,
           let baseline = current.pending == "n" ? current.stripBaseline : current.baseline,
           let index = listed.firstIndex(where: {
               $0.candidate?.reading == baseline.reading && $0.candidate?.surface == baseline.surface
           }), index > 1 {
            listed.insert(listed.remove(at: index), at: 1)
        }
        selected = previous.flatMap { shown in
            listed.firstIndex { $0.choice.text == shown.choice.text && $0.choice.source == shown.choice.source }
        } ?? -1
    }

    private func putCompletion(
        corrections: ArraySlice<DecodeResult.Candidate>, parts: Int,
        text: (DecodeResult.Candidate) -> String, ready: Bool
    ) {
        guard held == nil, fixed == nil else { return }
        // Symbols typed after the letters change nothing of the letters' completion: it is pinned
        // and let go by the letters, and shown with the symbols after it.
        let symbols = Literal.trailingSymbols(keys.map(\.key))
        if let old = pinned {
            let state = composition(of: Array(keys.dropLast(symbols.count)))
            if table.remainingKeys(for: old.candidate.reading, after: state) == nil
                || (state.pending.isEmpty && state.display == old.candidate.reading) {
                pinned = nil
            }
        }
        if let suggestion = current?.completion?.dropping(symbols) {
            let existing = listed.firstIndex {
                !$0.choice.isFront && $0.choice.text == text(suggestion.appending(symbols))
            }
            if let old = pinned {
                if old.candidate.reading == suggestion.reading && old.candidate.surface == suggestion.surface {
                    pinned?.candidate = suggestion
                }
            } else if existing != 0 {
                // With a fixed-width strip, the leading cells need to leave space for an ordinary word.
                let leading = parts == 0 ? min(corrections.count, 1) : corrections.count
                let firstIndex = min(1 + leading + parts, existing ?? listed.count)
                pinned = Pin(candidate: suggestion, firstIndex: firstIndex,
                             correctionsAhead: corrections.prefix(firstIndex - 1).map { $0.dropping(symbols).surface })
            }
        }
        if ready { pins[keys.count] = pinned }
        guard let pinned else { return }
        let retained = corrections.prefix { pinned.correctionsAhead.contains($0.dropping(symbols).surface) }.count
        let at = min(1 + retained + parts, pinned.firstIndex)
        let shown = pinned.candidate.appending(symbols)
        let title = text(shown)
        if let existing = listed.firstIndex(where: { !$0.choice.isFront && $0.choice.text == title }) {
            if existing > at { listed.insert(listed.remove(at: existing), at: at) }
        } else {
            listed.insert(ListedChoice(
                choice: Choice(text: title, enabled: ready, source: .completion), candidate: shown
            ), at: at)
        }
    }

    private func putAdditionalCompletion(parts: Int, text: (DecodeResult.Candidate) -> String, ready: Bool) {
        guard held == nil, fixed == nil,
              additionalPin != nil || current?.extraCompletion != nil else { return }
        // A long input is put right by its front parts, whose places a second completion would take.
        guard parts == 0 else {
            additionalPin = nil
            if ready { additionalHistory[keys.count] = nil }
            return
        }
        let symbols = Literal.trailingSymbols(keys.map(\.key))
        let state = composition(of: Array(keys.dropLast(symbols.count)))
        if let old = additionalPin,
           table.remainingKeys(for: old.candidate.reading, after: state) == nil
            || (state.pending.isEmpty && state.display == old.candidate.reading) {
            additionalPin = nil
        }
        let mainSecondIsCorrection = listed.dropFirst().first?.candidate?.corrected == true
        let protected = min(listed.count, mainSecondIsCorrection ? 2 : 1)
        let primary = pinned?.candidate
        let primaryIndex = primary.flatMap { word in
            listed.firstIndex { !$0.choice.isFront && $0.choice.text == text(word.appending(symbols)) }
        }
        let afterPrimary = max(protected, primaryIndex.map { $0 + 1 } ?? protected)
        if additionalPin == nil, !state.pending.isEmpty,
           let extra = current?.extraCompletion?.dropping(symbols),
           let verified = current?.completion?.dropping(symbols),
           let primary, extra.reading != verified.reading
               || (verified.reading == primary.reading && verified.surface == primary.surface),
           !listed.contains(where: { !$0.choice.isFront && $0.choice.text == text(extra.appending(symbols)) }) {
            additionalPin = AdditionalPin(candidate: extra, firstIndex: max(2, afterPrimary), paired: primary)
        }
        if let extra = additionalPin, let primary, let primaryIndex,
           extra.paired?.surface != primary.surface || extra.paired?.reading != primary.reading {
            additionalPin?.paired = primary
            additionalPin?.beforePaired = primaryIndex >= extra.firstIndex
        }
        if ready { additionalHistory[keys.count] = additionalPin }
        guard let extra = additionalPin, !listOpen || !state.pending.isEmpty else { return }
        let pairedIndex = extra.paired.flatMap { paired in primary?.surface == paired.surface ? primaryIndex : nil }
        let preferred = pairedIndex.map { extra.beforePaired ? $0 : $0 + 1 } ?? protected
        let index = min(listed.count, max(protected, min(preferred, extra.firstIndex)))
        let shown = extra.candidate.appending(symbols)
        let title = text(shown)
        if let existing = listed.firstIndex(where: { !$0.choice.isFront && $0.choice.text == title }) {
            if existing > index { listed.insert(listed.remove(at: existing), at: index) }
        } else {
            listed.insert(ListedChoice(
                choice: Choice(text: title, enabled: ready, source: .extraCompletion), candidate: shown
            ), at: index)
        }
    }

    private func frontChoices(listOnly: Bool, ready: Bool) -> [ListedChoice] {
        fronts.enumerated().compactMap { index, part in
            guard (part.listOnly == true) == listOnly else { return nil }
            return ListedChoice(
                choice: Choice(text: part.surface, enabled: ready, source: .front(index)), front: part
            )
        }
    }

    private func appendMore() {
        while listed.last?.front?.listOnly == true { listed.removeLast() }
        let pending = current?.pending ?? ""
        let prefix = prefix.joined()
        // The front part and a whole candidate with its text take different keys.
        var shown = Set(listed.filter { !$0.choice.isFront }.map(\.choice.text))
        let candidates = added.enumerated()
        for (index, candidate) in candidates where candidate.kaomoji != true {
            let text = prefix + candidate.text(pending: pending)
            let entry = ListedChoice(
                choice: Choice(text: text, enabled: true, source: .added(index)),
                candidate: candidate,
                spaceRank: listed.count + index
            )
            if shown.insert(text).inserted {
                listed.append(entry)
            } else if let extra = listed.firstIndex(where: {
                $0.choice.source == .extraCompletion && $0.choice.text == text
            }) {
                listed[extra] = entry
            }
        }
        if listOpen {
            listed.append(contentsOf: frontChoices(listOnly: true, ready: current != nil))
        }
        for (index, candidate) in candidates where candidate.kaomoji == true {
            let text = prefix + candidate.surface
            guard shown.insert(text).inserted else { continue }
            listed.append(ListedChoice(
                choice: Choice(text: text, enabled: true, source: .added(index)),
                candidate: candidate, spaceRank: listed.count + index
            ))
        }
    }

    /// Those of the latest reading, so that while the last keys are decoded the strip keeps the
    /// shape it had instead of showing a whole candidate in their place; `choices` lets them be
    /// chosen only from a reading of every key. None with kana held or in front of the keys,
    /// which no front part could leave out.
    private var fronts: [DecodeResult.Front] {
        guard prefix.isEmpty, held == nil, let latest else { return [] }
        return latest.result.front.filter { $0.keys < keys.count }
    }

    /// The reading in hiragana and katakana, and the keys as typed in full and half width, made
    /// here so they are offered before the decoder answers and when it fails.
    private var local: [String] {
        var texts = kana
        // Romaji of held kana would not spell them.
        if prefix.isEmpty, held == nil {
            let romaji = String(keys.map(\.key).joined().map(Literal.text))
            texts += [romaji.applyingTransform(.fullwidthToHalfwidth, reverse: true) ?? romaji, romaji]
        }
        return texts.reduce(into: []) { if !$0.contains($1) { $0.append($1) } }
    }

    private var kana: [String] {
        let hiragana = typed(final: true)
        return [hiragana, hiragana.applyingTransform(.hiraganaToKatakana, reverse: false) ?? hiragana]
    }

    /// The selected candidate takes precedence over the automatic preview, just as on Enter.
    var markedText: String {
        if let choice = markedChoice { return choice.choice.text }
        if liveConversion, held == nil {
            if let livePrefix {
                let boundary = livePrefix.count - livePrefix.pendingCount
                let wasLatin = Literal.endsInLatin(keys.prefix(boundary).lazy.map(\.key))
                let suffix = composition(of: keys.dropFirst(boundary), continuingLatin: wasLatin).display
                var head = livePrefix.text
                if boundary > 0, let mark = keys[boundary - 1].numberMark,
                   keys[boundary - 1].key == mark.halfWidth, head.hasSuffix(mark.rawValue) {
                    head = String(head.dropLast()) + mark.halfWidth
                }
                return prefix.joined() + head + suffix
            }
            if protectsShortReading {
                return prefix.joined() + shortReading(final: false)
            }
        }
        return typed(final: false)
    }

    private var markedChoice: ListedChoice? {
        if listed.indices.contains(selected) { return listed[selected] }
        if liveConversion, current != nil { return listed.first }
        return nil
    }

    var markedReading: String? { markedChoice?.candidate?.reading }

    private func typed(final: Bool) -> String {
        prefix.joined() + (held?.joined() ?? composition(of: keys, final: final).display)
    }

    private func composition(
        of keys: some Collection<Tap>, final: Bool = false, continuingLatin: Bool = false
    ) -> RomajiTable.Composition {
        table.compose(keys.map(\.key).joined(), final: final, continuingLatin: continuingLatin)
    }

    private func waitingHead(before next: Tap) -> LivePrefix? {
        guard !keys.isEmpty else { return nil }
        let typed = composition(of: keys)
        if let result = current, result.pending == "n", let lead = listed.first?.candidate,
           !lead.corrected, !lead.english, lead.pending == "" {
            let nextKeys = keys + [next]
            let continued = composition(of: nextKeys)
            // Another n is consumed by the same chunk. A vowel or y leaves no ん at this boundary.
            if let nasal = continued.chunks.first(where: { $0.start == keys.count - 1 && $0.text == "ん" }),
               continued.chunks.prefix(while: { $0.end <= nasal.end }).map(\.text).joined() == lead.reading {
                return (nextKeys.count, nextKeys.count - nasal.end, lead.surface)
            }
        }
        guard keys.count >= 2 else { return nil }
        for count in (1...keys.count).reversed() {
            guard let result = reading(through: count) else { continue }
            let visibleShortHead = count == keys.count && protectsShortReading
            let lead = visibleShortHead ? listed.first?.candidate : result.candidates.first
            guard let lead else {
                if visibleShortHead { return nil }
                continue
            }
            if lead.english { return nil }
            guard result.pending != "n" else { continue }
            let pendingCount = (lead.pending ?? result.pending).count
            let boundary = count - pendingCount
            let body = typed.chunks.prefix { $0.end <= boundary }
            // A correction or a reply ending mid-syllable cannot spell the already typed head.
            guard (body.last?.end ?? 0) == boundary, body.map(\.text).joined() == lead.reading else {
                if visibleShortHead { return nil }
                continue
            }
            return (count, pendingCount, lead.surface)
        }
        return nil
    }

    func closesComposition(before tap: Tap) -> Bool {
        guard symbolSegments, selected < 0, let key = tap.key.first,
              !Literal.isLiteral(key) else { return false }
        return !closingSymbols(in: keys).isEmpty
    }

    func commitBeforeTyping(_ tap: Tap) async -> String? {
        guard closesComposition(before: tap) else { return nil }
        return await commit()
    }

    /// A key typed while the space key has a candidate chosen commits that candidate first, as the
    /// built-in keyboard does, and starts the next composition after it. `commit` gets the text
    /// before the key changes the composition, so the field can take it ahead of the new keys.
    func type(_ tap: Tap, committing commit: (String) -> Void) {
        if selected >= 0, let text = choose(selected) { commit(text) }
        if !isComposing {
            // A backspace can end a composition without a reset, and its requests carry the
            // context it had.
            settleFronts(rest: nil)
            dropRequests()
            after = wordBefore()
        }
        if liveConversion, held == nil { livePrefix = waitingHead(before: tap) }
        if JapaneseLeft(tap.key.first) == .digit, let mark = keys.last?.numberMark {
            replaceNumberMark(with: mark.halfWidth)
        }
        keys.append(tap)
        if let held, !composition(of: keys).display.hasPrefix(held.joined()) {
            let kept = prefix + held
            // Resets `after` too, since the held kana now come between the word and the keys.
            reset()
            prefix = kept
            keys = [tap]
        }
        held = nil
        changed()
    }

    private func replaceNumberMark(with spelling: String) {
        let index = keys.count - 1
        keys[index] = keys[index].spelled(spelling)
    }

    /// Removes the last kana shown, all of its keys at once, so "ka" loses か and not just the
    /// "a". Romaji still pending goes one letter at a time. With a candidate chosen by the space
    /// key, the first press only goes back to the reading.
    func backspace() {
        guard isComposing else { return }
        if selected >= 0 {
            selected = -1
            onChange()
            return
        }
        guard !keys.isEmpty else {
            prefix.removeLast()
            changed()
            return
        }
        // A digit or a symbol goes as it came, one key: an n it read as ん before it waits again,
        // so the keys left read as if they had just been typed.
        if held == nil, let last = keys.last?.key, last.count == 1, Literal.isLiteral(last.first!) {
            keys.removeLast()
            if JapaneseLeft(last.first) == .digit, let mark = keys.last?.numberMark {
                replaceNumberMark(with: mark.rawValue)
            }
        } else {
            removeLastKana()
        }
        readings = readings.filter { $0.key <= keys.count }
        if let livePrefix, livePrefix.count > keys.count { self.livePrefix = nil }
        pins = pins.filter { $0.key <= keys.count }
        pinned = held == nil ? pins[keys.count] : nil
        additionalHistory = additionalHistory.filter { $0.key <= keys.count }
        additionalPin = held == nil ? additionalHistory[keys.count] : nil
        changed()
    }

    private func removeLastKana() {
        let shown = composition(of: keys)
        var chunks = held ?? shown.chunks.map(\.text)
        var pending = held == nil ? shown.pending : ""
        let end: Int
        if held != nil {
            chunks.removeLast()
            end = keys.count
        } else if pending.isEmpty {
            chunks.removeLast()
            end = shown.chunks.last?.start ?? keys.count - 1
        } else {
            pending.removeLast()
            end = keys.count - 1
        }
        let left = chunks.joined() + pending
        // Held kana can stand for fewer keys than are left: the き of a held きっ is "ki" of "kit".
        if let count = (0...end).reversed().first(where: { composition(of: keys.prefix($0)).display == left }) {
            keys.removeSubrange(count...)
            held = nil
        } else {
            keys.removeSubrange(end...)
            held = chunks + pending.map(String.init)
        }
    }

    /// Steps through the strip once no answer can still change it, on into what the list adds. It
    /// passes over the front parts, as the built-in keyboard's space key steps through
    /// conversions of the whole input.
    func nextCandidate() {
        guard current != nil || requests.isEmpty else { return }
        // On the last choice while what the list adds is on its way, a press does nothing: it
        // would wrap to the first candidate with the list about to go on. Kept to step once the
        // answer came, it chose a candidate after a backspace, an Enter or a scroll had moved on.
        if let moreRequest, moreRequest.keys == keys, selected == spaceOrder.last,
           ContinuousClock.now - moreRequest.since < listWait { return }
        step()
        onChange()
    }

    private var spaceOrder: [Int] {
        if liveConversion {
            return listed.indices.filter { listed[$0].choice.enabled && !listed[$0].choice.isFront }
        }
        return listed.indices.compactMap { index in
            listed[index].spaceRank.map { ($0, index) }
        }.sorted { $0.0 < $1.0 }.map { $0.1 }
    }

    private func step() {
        let order = spaceOrder
        let from = order.firstIndex(of: selected) ?? -1
        guard let next = order.indices.map({ order[(from + 1 + $0) % order.count] })
            .first(where: { listed[$0].choice.enabled && !listed[$0].choice.isFront })
        else { return }
        selected = next
        // Asked for on reaching the last choice, so they are there for the next press; asked for
        // sooner, a key typed after the space key would wait behind their decode.
        if next == order.last { showMore() }
    }

    /// The text of a candidate from the strip. Nil for a decoded candidate until the decoder has
    /// read every key, so a tap never commits a reading that leaves out the last keys.
    func choose(_ index: Int) -> String? {
        guard !committing else { return nil }
        guard listed.indices.contains(index) else { return nil }
        let entry = listed[index]
        guard entry.choice.enabled else { return nil }
        if let front = entry.front { return chooseFront(front) }
        if isShortDefaultChoice(index), let current {
            acceptDefault(shortPick(in: current))
        } else {
            learn(entry)
            committed = entry.candidate?.lastWord
        }
        settleFronts(rest: nil)
        reset()
        return entry.choice.text
    }

    private func isShortDefaultChoice(_ index: Int) -> Bool {
        index == 0 && protectsShortReading && current != nil && listed.first?.choice.enabled == true
    }

    func recordedChoice(_ index: Int?) -> Int? {
        index.flatMap { isShortDefaultChoice($0) ? nil : $0 }
    }

    /// The keys a choice converts, which a commit of it removes: the first ones for a front part.
    func keys(convertedBy index: Int) -> [Tap] {
        guard listed.indices.contains(index), let front = listed[index].front else { return keys }
        return Array(keys.prefix(front.keys))
    }

    /// Commits a front part and keeps converting the keys after it, after its last word, as a
    /// composition of its own.
    private func chooseFront(_ front: DecodeResult.Front) -> String {
        var fixed = fixed ?? (after, [], [])
        fixed.keys += keys.prefix(front.keys)
        fixed.fronts.append(front)
        var rest = Array(keys.dropFirst(front.keys))
        if let index = rest.indices.last, rest[index].key == rest[index].numberMark?.rawValue {
            rest[index].numberMark = nil
        }
        // The list stays open over the keys left, so it adds their candidates as it did these.
        let looked = wantsMore
        reset()
        self.fixed = fixed
        committed = front.lastWord
        after = front.lastWord
        keys = rest
        wantsMore = looked
        refreshChoices()
        // No onChange yet: the field must take the part before it shows the rest as marked.
        sync()
        return front.surface
    }

    /// Asks for what the open list adds after the decoder's candidates, as when the list opens or
    /// the strip is scrolled to its end. It comes once the decoder has read every key, and a
    /// candidate chosen meanwhile stays chosen.
    func showMore() {
        wantsMore = true
        fetchMore()
    }

#if SWIFT_PACKAGE
    func settledList() async {
        setListOpen(true)
        showMore()
        await settledMore()
    }

    func settledMore() async {
        await moreRequest?.task.value
    }
#endif

    private func fetchMore() {
        guard wantsMore, let client, !committing, current != nil, more?.keys != keys,
              moreRequest?.keys != keys else { return }
        let sent = keys
        let after = after
        let leading = leadingSymbols(in: sent)
        moreRequests += 1
        let id = moreRequests
        let task = Task {
            let added = try? await client.more(leading.count == 0 ? sent : Array(sent.dropFirst(leading.count)), after: after, final: false, limit: Self.moreLimit)
                .map { leading.count > 0 ? $0.prepending(leading.text) : $0 }
            deliverListReply { composer in
                // A request that was dropped, for other keys or a commit, answers nothing.
                guard composer.moreRequest?.id == id else { return }
                composer.moreRequest = nil
                if let added {
                    composer.more = (sent, added)
                    composer.appendMore()
                }
                composer.onChange()
            }
        }
        moreRequest = (id, sent, task, .now)
    }

    private func wordBefore() -> DecodeResult.Word? {
        if let word = committed, textBefore()?.hasSuffix(word.surface) != true {
            committed = nil
        }
        return committed
    }

    private func learn(_ entry: ListedChoice) {
        guard let client, let current, !keys.contains(where: { $0.key.first.map(Literal.startsLatin) == true }) else { return }
        if let candidate = entry.candidate {
            let token = candidate.learn
            if fixed != nil {
                settleFronts(rest: token)
            } else if let token {
                client.learn(token, picked: protectsShortReading || entry.choice.source != .decoded(0))
            }
            return
        }
        // Held kana in front or romaji left over are not in the decoder's reading.
        let kana = kana
        guard prefix.isEmpty, current.pending.isEmpty, let gap = current.textGap,
              kana.contains(entry.choice.text) else { return }
        // Symbols typed after the letters teach nothing, as the decoder's picks leave them out:
        // キカン。 picked for きかん。 teaches キカン.
        var (reading, surface) = (kana[0], entry.choice.text)
        let symbols = Literal.trailingSymbols(keys.map(\.key))
        if !symbols.isEmpty, reading.hasSuffix(symbols), surface.hasSuffix(symbols) {
            reading.removeLast(symbols.count)
            surface.removeLast(symbols.count)
        }
        let leading = leadingSymbols(in: keys).text
        if !leading.isEmpty, reading.hasPrefix(leading), surface.hasPrefix(leading) {
            reading.removeFirst(leading.count)
            surface.removeFirst(leading.count)
        }
        client.learn(reading: reading, surface: surface, gap: gap)
    }

    /// The decoder's final pick, or, on failure, the live preview or the keys as typed in kana.
    func commit() async -> String {
        await resolveCommit(applying: true).text
    }

    func commitDisplayed() -> String {
        let text = markedText
        committed = nil
        settleFronts(rest: nil)
        reset()
        return text
    }

    /// Counterfactual Enter once the strip has settled. Applying it would clear the keys and
    /// strengthen a learned pick, changing the results for the next key in the same replay.
    func settledEnter() async -> (text: String, reading: String?) {
        precondition(keys.isEmpty || held != nil || (current != nil && requests.isEmpty))
        return await resolveCommit(applying: false)
    }

#if SWIFT_PACKAGE
    var waitsForReplayReply: Bool { held == nil && !keys.isEmpty && current == nil && error == nil }
#endif

    private func resolveCommit(applying: Bool) async -> (text: String, reading: String?) {
        if applying { committing = true }
        defer { if applying { committing = false } }
        let usesSelection = selected >= 0 && !isShortDefaultChoice(selected)
        var text = usesSelection ? markedText : typed(final: true)
        var reading = usesSelection ? markedReading : nil
        if !usesSelection, protectsShortReading {
            text = prefix.joined() + shortReading(final: true)
        }
        if applying {
            committed = nil
            if !abandoned, usesSelection, listed.indices.contains(selected) {
                let entry = listed[selected]
                committed = entry.candidate?.lastWord
                learn(entry)
            }
        }
        if let client, !usesSelection, held == nil, !keys.isEmpty {
            let shownOnFailure = liveConversion && !protectsShortReading ? markedText : nil
            let prefix = prefix.joined()
            do {
                let pick = try await finalPick(client)
                text = prefix + pick.text
                reading = pick.reading
                if applying { acceptDefault(pick) }
            } catch {
                if let shownOnFailure {
                    text = shownOnFailure
                    reading = markedReading
                }
            }
        }
        if applying {
            settleFronts(rest: nil)
            reset()
        }
        return (text, reading)
    }

    private func acceptDefault(_ pick: Pick) {
        committed = pick.last
        guard !abandoned, let client else { return }
        if fixed != nil {
            settleFronts(rest: pick.learn)
        } else if let token = pick.learn {
            client.learn(token, picked: false)
        }
    }

    /// Learns the front parts this composition committed: with `rest`, the learn token of the
    /// candidate the keys after them went in as, the sentence they make together over all their
    /// keys; without, as when the rest went in as kana or the composition was let go, each part as
    /// a pick of it alone.
    private func settleFronts(rest: String?) {
        guard let fixed else { return }
        self.fixed = nil
        guard let client else { return }
        if let rest, prefix.isEmpty, held == nil {
            let all = fixed.keys + keys
            let leading = leadingSymbols(in: all)
            client.learn(sentence: fixed.fronts.map(\.learn) + [rest], keys: Array(all.dropFirst(leading.count)), after: fixed.after)
        } else {
            for front in fixed.fronts { client.learn(front.learn, picked: front.picked) }
        }
    }

    /// The input can schedule a commit before its task reaches the composer. An already
    /// running commit settles any inserted front parts when it ends.
    func abandon(commitPending: Bool = false) {
        if committing || commitPending { abandoned = true }
        if !committing { settleFronts(rest: nil) }
    }

    private struct Pick: Sendable {
        let text: String
        let reading: String?
        let learn: String?
        let last: DecodeResult.Word?
    }

    /// The final pick for the keys. Every request asks for it, so it is usually here already, or
    /// on its way with the request that carries every key.
    private func finalPick(_ client: any Decoding) async throws -> Pick {
        let sent = keys
        let leading = leadingSymbols(in: sent)
        let pending = liveConversion ? composition(of: sent).pending : ""
        let checkTail = !pending.isEmpty && pending != "n"
        let short = protectsShortReading
        if short, let result = readings[sent.count] { return shortPick(in: result) }
        if let result = readings[sent.count], let pick = Self.commit(of: result) {
            if liveConversion, commitSettledPreview, pending.isEmpty, let first = listed.first,
               first.choice.text != prefix.joined() + pick.text {
                return Pick(text: String(first.choice.text.dropFirst(prefix.joined().count)),
                            reading: first.candidate?.reading, learn: nil, last: first.candidate?.lastWord)
            }
            return checkTail ? pendingPick(pick, result: result) : pick
        }
        // The decoder works through one request at a time, so ones for fewer keys, whose answers
        // the commit has no use for, would make it wait longer.
        for request in requests where request.keys != sent { request.task.cancel() }
        requests.removeAll { $0.keys != sent }
        let request = requests.last { $0.keys == sent }?.task
        if !closingSymbols(in: sent).isEmpty {
            let reply = request ?? replyTask(client, for: sent, after: after, rest: fixed != nil)
            let result = try await reply.value
            return Self.commit(of: result) ?? Self.pick(result)
        }
        if short {
            let result: DecodeResult
            if let request {
                result = try await request.value
            } else {
                result = try await Self.decode(client, sent, leading: leading, after: after, rest: fixed != nil, final: false, commit: true)
            }
            return shortPick(in: result)
        }
        if checkTail {
            // Both answers are needed for a weak completion. Use the request already computing
            // them, even if the user pressed Enter before the strip settled.
            if let request, let result = try? await request.value, let pick = Self.commit(of: result) {
                return pendingPick(pick, result: result)
            }
            if let result = try? await Self.decode(client, sent, leading: leading, after: after, rest: fixed != nil, final: false, commit: true),
               let pick = Self.commit(of: result) {
                return pendingPick(pick, result: result)
            }
        } else if let request, let pick = await firstPick(request, or: client, for: sent, leading: leading) {
            return pick
        }
        let result = try await Self.decode(client, sent, leading: leading, after: after, rest: false, final: true, commit: false)
        let pick = Self.pick(result)
        if checkTail && rejectsTail(in: result) {
            return Pick(text: composition(of: sent).display, reading: nil, learn: nil, last: nil)
        }
        return pick
    }

    private func shortPick(in result: DecodeResult) -> Pick {
        let choice = shortCandidate(in: result, for: keys)
        return Pick(text: choice.surface, reading: choice.reading, learn: choice.learn, last: choice.lastWord)
    }

    private func shortCandidate(in result: DecodeResult, for keys: [Tap]) -> DecodeResult.Candidate {
        let lead = shortLead(in: result, for: keys)
        guard let index = lead.index else {
            return .init(surface: lead.text, reading: lead.text, corrected: false, learn: nil, lastWord: nil)
        }
        let candidate = result.candidates[index]
        let pending = candidate.english ? "" : candidate.pending ?? result.pending
        // A partial candidate's token may cover only the kana before the pending keys.
        return .init(surface: lead.text, reading: candidate.reading + pending, corrected: false,
                     learn: pending.isEmpty ? candidate.learn : nil, lastWord: pending.isEmpty ? candidate.lastWord : nil,
                     english: candidate.english)
    }

    private func rejectsTail(in result: DecodeResult) -> Bool {
        guard let final = result.finalReading, final.tailCompletion else { return false }
        return final.rivalGap.map { $0 < tailCompletionMargin } ?? true
    }

    private func pendingPick(_ pick: Pick, result: DecodeResult) -> Pick {
        guard rejectsTail(in: result) else { return pick }
        let shown = unlearnedPreview(in: result)
        return Pick(text: shown.surface, reading: shown.reading, learn: nil, last: shown.lastWord)
    }

    private func unlearnedPreview(in result: DecodeResult) -> DecodeResult.Candidate {
        guard let lead = result.candidates.first else {
            return .init(surface: result.preedit, reading: result.preedit, corrected: false, learn: nil, lastWord: nil)
        }
        let pending = lead.english ? "" : lead.pending ?? result.pending
        return .init(surface: lead.surface + pending, reading: lead.reading + pending,
                     corrected: lead.corrected, learn: nil, lastWord: lead.lastWord, english: lead.english)
    }

    private func replyTask(
        _ client: any Decoding, for keys: [Tap], after: DecodeResult.Word?, rest: Bool
    ) -> Task<DecodeResult, Error> {
        let symbols = closingSymbols(in: keys)
        let body = keys.dropLast(symbols.count)
        let leading = leadingSymbols(in: keys)
        let ready = symbols.isEmpty ? nil : reading(through: body.count)
        let inFlight = symbols.isEmpty ? nil : requests.last { $0.keys.elementsEqual(body) }?.task
        return Task {
            let marked = try await Self.decode(client, keys, leading: leading, after: after, rest: rest,
                                               final: false, commit: true)
            guard !symbols.isEmpty else { return marked }
            // The Rust reply already reads the letters as final. Enter uses a partial reply
            // instead for short readings and weak completions.
            let short = (1...2).contains(body.count - leading.count)
            let pending = composition(of: body).pending
            let weakTail = !pending.isEmpty && pending != "n" && rejectsTail(in: marked)
            let usePreview = commitSettledPreview && pending.isEmpty
            guard short || weakTail || usePreview else { return marked }
            let bodyKeys = Array(body)
            let before: DecodeResult
            if let ready {
                before = ready
            } else if let inFlight, let answer = try? await inFlight.value {
                before = answer
            } else {
                before = try await Self.decode(client, bodyKeys, leading: leading, after: after, rest: rest, final: false, commit: true)
            }
            let choice: DecodeResult.Candidate
            if short {
                choice = shortCandidate(in: before, for: bodyKeys)
            } else {
                choice = unlearnedPreview(in: before)
                if usePreview, choice.surface == before.commit { return marked }
            }
            let closed = choice.appending(symbols)
            var result = marked
            result.commit = closed.surface
            result.commitLearn = closed.learn
            result.commitLastWord = closed.lastWord
            result.candidates.removeAll { $0.surface == closed.surface }
            result.candidates.insert(closed, at: 0)
            if result.candidates.count > max(1, marked.candidates.count) { result.candidates.removeLast() }
            result.finalReading = .init(reading: closed.reading, tailCompletion: false, rivalGap: nil)
            return result
        }
    }

    private static func decode(
        _ client: any Decoding, _ keys: [Tap], leading: (count: Int, text: String),
        after: DecodeResult.Word?, rest: Bool, final: Bool, commit: Bool
    ) async throws -> DecodeResult {
        let result = try await client.decode(leading.count == 0 ? keys : Array(keys.dropFirst(leading.count)), after: after, rest: rest,
                                             final: final, commit: commit)
        return result.prependingSymbols(leading.text, keyCount: leading.count)
    }

    /// The commit text of the request on its way, or the final pick asked for beside it, whichever
    /// comes first; both are the same text.
    private func firstPick(
        _ request: Task<DecodeResult, Error>, or client: any Decoding, for keys: [Tap], leading: (count: Int, text: String)
    ) async -> Pick? {
        let after = after
        let body = leading.count == 0 ? keys : Array(keys.dropFirst(leading.count))
        return await withTaskGroup(of: Pick?.self) { group in
            group.addTask { (try? await request.value).flatMap(Self.commit(of:)) }
            group.addTask {
                (try? await client.decode(body, after: after, final: true, commit: false)).map {
                    Self.pick($0.prependingSymbols(leading.text, keyCount: leading.count))
                }
            }
            for await pick in group where pick != nil {
                request.cancel()
                group.cancelAll()
                return pick
            }
            return nil
        }
    }

    private nonisolated static func commit(of result: DecodeResult) -> Pick? {
        result.commit.map {
            Pick(text: $0, reading: result.finalReading?.reading, learn: result.commitLearn, last: result.commitLastWord)
        }
    }

    private nonisolated static func pick(_ result: DecodeResult) -> Pick {
        if let first = result.candidates.first {
            return Pick(text: first.surface, reading: first.reading, learn: first.learn, last: first.lastWord)
        }
        return Pick(text: result.baseline?.surface ?? result.preedit, reading: result.baseline?.reading, learn: nil, last: nil)
    }

    /// Readies what the first key would otherwise wait for: the ICU data behind the local
    /// candidates' katakana, a few milliseconds the first time, and the decoder's dictionary,
    /// which its first request opens.
    func prewarm() {
        Task.detached(priority: .userInitiated) { _ = "か".applyingTransform(.hiraganaToKatakana, reverse: false) }
        guard let client else { return }
        Task { _ = try? await client.decode([], final: false, commit: false) }
    }

    private func reset() {
        keys = []
        held = nil
        prefix = []
        error = nil
        after = nil
        readings = [:]
        livePrefix = nil
        listed = []
        pinned = nil
        pins = [:]
        additionalPin = nil
        additionalHistory = [:]
        selected = -1
        abandoned = false
        dropRequests()
        dropMore()
    }

    private func dropMore() {
        moreRequest?.task.cancel()
        moreRequest = nil
        more = nil
        wantsMore = false
    }

    private func dropRequests() {
        for request in requests { request.task.cancel() }
        requests = []
    }

    private func changed() {
        if isComposing {
            dropMore()
            selected = -1
            refreshChoices()
        } else {
            reset()
        }
        onChange()
        sync()
    }

    /// Compare two prefixes as they were typed. Only the last tap of the shorter one
    /// can have changed its spelling because of a tap outside it.
    private func keepsPrefix(_ sent: [Tap]) -> Bool {
        guard let last = sent.last, sent.count <= keys.count, keys.starts(with: sent.dropLast()) else { return false }
        return keys[sent.count - 1].atPrefixEnd == last
    }

    /// Sends the keys as they are now, unless a request already carries them or too many are
    /// out; then the next answer sends them. A request for keys that have since changed gives up
    /// its place, since its answer would be dropped. After a failure the next key tries again.
    /// Nothing goes out while a commit waits, since the commit drops every answer.
    private func sync() {
        guard let client, !committing, !keys.isEmpty, readings[keys.count] == nil,
              !requests.contains(where: { $0.keys == keys }) else { return }
        if requests.count >= Self.maxRequests {
            for request in requests where !keepsPrefix(request.keys) { request.task.cancel() }
            requests.removeAll { !keepsPrefix($0.keys) }
            guard requests.count < Self.maxRequests else { return }
        }
        let sent = keys
        let after = after
        let rest = fixed != nil
        let task = replyTask(client, for: sent, after: after, rest: rest)
        requests.append((sent, task))
        Task {
            let reply = await task.result
            deliverListReply { composer in
                defer { composer.onChange() }
                // A dropped request can still answer, and the keys can change while it waits.
                let registered = composer.requests.contains { $0.task == task }
                composer.requests.removeAll { $0.task == task }
                guard registered, !task.isCancelled, composer.keepsPrefix(sent) else { return }
                switch reply {
                case let .success(result):
                    composer.readings[sent.count] = result
                    composer.error = nil
                    composer.sync()
                    composer.fetchMore()
                case let .failure(error):
                    composer.error = Self.message(for: error)
                }
                composer.refreshChoices()
            }
        }
    }

    private static func message(for error: Error) -> String {
        switch error {
        case DecoderError.unavailable: "変換辞書を開けません"
        default: "変換できませんでした"
        }
    }
}

extension Composer.Choice {
    var isFront: Bool {
        if case .front = source { true } else { false }
    }
}
