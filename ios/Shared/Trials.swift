import Foundation

struct Prompt: Equatable {
    let id: String
    let surface: String
    let reading: String

    /// eval/corpus/prompts.tsv: a header, then id, surface and reading.
    static func parse(tsv: String) -> [Prompt] {
        tsv.split(whereSeparator: \.isNewline).dropFirst().compactMap { line in
            let fields = line.split(separator: "\t", omittingEmptySubsequences: false).map(String.init)
            return fields.count >= 3 ? Prompt(id: fields[0], surface: fields[1], reading: fields[2]) : nil
        }
    }

    /// One the user has not saved yet in this setup, at random, so each keyboard meets the
    /// prompts in an order of its own.
    static func next(
        in prompts: [Prompt], saved: Set<String>, using generator: inout some RandomNumberGenerator
    ) -> Prompt? {
        prompts.filter { !saved.contains($0.id) }.randomElement(using: &generator)
    }
}

enum Grip: String, CaseIterable, Codable {
    case twoThumbs = "two-thumbs"
    case rightThumb = "right-thumb"
    case leftThumb = "left-thumb"
    case indexFinger = "index-finger"

    var label: String {
        switch self {
        case .twoThumbs: "両手の親指"
        case .rightThumb: "右手の親指"
        case .leftThumb: "左手の親指"
        case .indexFinger: "人差し指"
        }
    }
}

/// The keyboard the prompt was typed on, as the user says. Only Typo 日本語 logs taps.
enum TrialKeyboard: String, CaseIterable, Codable {
    case typo, apple, gboard, other

    var label: String {
        switch self {
        case .typo: "Typo 日本語"
        case .apple: "Apple ローマ字"
        case .gboard: "Gboard"
        case .other: "その他"
        }
    }
}

enum TrialMode: String, CaseIterable, Codable {
    /// Mistakes fixed as in everyday typing: the comparison between keyboards.
    case fix
    /// Typed straight through without backspace: what the decoder fixes on its own.
    case noFix = "no-fix"

    var label: String {
        switch self {
        case .fix: "普段どおり直す"
        case .noFix: "直さずに打つ"
        }
    }
}

/// The collection field as the app sees it, which is the same for every keyboard.
struct FieldLog: Equatable {
    private(set) var text = ""
    private(set) var first: Date?
    private(set) var last: Date?
    /// Changes that left the text a shorter start of itself, as a backspace does to committed and
    /// marked text alike. A backspace that only undoes a conversion is not one.
    private(set) var deletions = 0

    mutating func change(to new: String, at time: Date) {
        guard new != text else { return }
        if new.count < text.count, text.hasPrefix(new) { deletions += 1 }
        text = new
        if first == nil { first = time }
        last = time
    }

    /// Ends the timing at a moment the text did not change: the game's match, which may come with
    /// a commit that leaves the text as it was, or its パス.
    mutating func end(at time: Date) {
        if first != nil { last = time }
    }

    var elapsed: TimeInterval? { first.flatMap { first in last.map { $0.timeIntervalSince(first) } } }
}

/// One prompt typed on the collection screen, a line of the exported jsonl. The fields shared with
/// the records of the old web page keep their names, so tools read both.
struct TrialRecord: Codable, Equatable {
    struct Tap: Codable, Equatable {
        let key: String
        let x: Double
        let y: Double
        /// Milliseconds from the first tap. The keyboard reports a key when it goes in, so `t` and
        /// `up_t` are that moment and `down_t` is unknown.
        let t: Int
        let downT: Int?
        let upT: Int

        enum CodingKeys: String, CodingKey {
            case key, x, y, t
            case downT = "down_t"
            case upT = "up_t"
        }

        /// Writes `down_t` as null rather than leaving it out, as the old records did for `up_t`.
        func encode(to encoder: Encoder) throws {
            var container = encoder.container(keyedBy: CodingKeys.self)
            try container.encode(key, forKey: .key)
            try container.encode(x, forKey: .x)
            try container.encode(y, forKey: .y)
            try container.encode(t, forKey: .t)
            try container.encode(downT, forKey: .downT)
            try container.encode(upT, forKey: .upT)
        }
    }

    struct KeyTouch: Codable, Equatable {
        let key: CompositionTouchKey
        let phase: CompositionTouch.Phase
        let x: Double
        let y: Double
        let bottomY: Double
        let t: Int

        enum CodingKeys: String, CodingKey {
            case key, phase, x, y, t
            case bottomY = "bottom_y"
        }
    }

    struct Composition: Codable, Equatable {
        let text: String
        let end: CompositionLog.End
        let candidate: Int?
        /// How many of `taps` this composition read.
        let keys: Int
        let typed: Int
        let backspaces: Int
        let whole: Bool
        /// The three below are absent in records of builds before them.
        var choice: CompositionLog.Choice? = nil
        var spaces: Int? = nil
        var openedList: Bool? = nil
        var keyTouches: [KeyTouch]? = nil

        enum CodingKeys: String, CodingKey {
            case text, end, candidate, keys, typed, backspaces, whole, choice, spaces
            case openedList = "opened_list"
            case keyTouches = "key_touches"
        }
    }

    struct Client: Codable, Equatable {
        let model: String
        let system: String
        let build: String
    }

    let id: String
    let receivedAt: String
    let promptID: String
    let prompt: String
    let reading: String
    let grip: Grip
    let keyboard: TrialKeyboard
    let mode: TrialMode
    let rerank: Bool
    let liveConversion: Bool
    /// The field when the prompt was saved.
    let text: String
    /// From the first change of the field to its last one; in the game, to the match or the パス.
    let elapsedMs: Int?
    /// Seen by the app in the field, for any keyboard; see FieldLog.
    let deletions: Int
    let backspaceEnabled: Bool
    /// Backspace presses as Typo 日本語 counted them; nil without its log.
    let backspaces: Int?
    /// Keys Typo 日本語 saw that are in no composition; see KeyboardLog.
    let uncommitted: Int?
    /// Keys of the number and symbol pages Typo 日本語 saw, erased ones included; see KeyboardLog.
    let offPageKeys: Int?
    let taps: [Tap]
    let layout: KeyboardLog.Layout?
    let compositions: [Composition]?
    let client: Client
    /// Only in records of the typing game, which keeps them in a file of its own.
    let game: GameInfo?

    enum CodingKeys: String, CodingKey {
        case liveConversion = "live_conversion"
        case id, prompt, reading, grip, keyboard, mode, rerank, text, deletions, backspaces, uncommitted, taps, layout, compositions, client, game
        case receivedAt = "received_at"
        case promptID = "prompt_id"
        case elapsedMs = "elapsed_ms"
        case backspaceEnabled = "backspace_enabled"
        case offPageKeys = "off_page_keys"
    }

    init(
        id: String, at time: Date, prompt: Prompt, grip: Grip, keyboard: TrialKeyboard, mode: TrialMode,
        rerank: Bool = false, liveConversion: Bool = false, field: FieldLog, log: KeyboardLog?, client: Client, game: GameInfo? = nil
    ) {
        self.id = id
        receivedAt = Self.timestamp(time)
        promptID = prompt.id
        self.prompt = prompt.surface
        reading = prompt.reading
        self.grip = grip
        self.keyboard = keyboard
        self.mode = mode
        self.rerank = rerank
        self.liveConversion = liveConversion
        text = field.text
        elapsedMs = field.elapsed.map { Int(($0 * 1000).rounded()) }
        deletions = field.deletions
        backspaceEnabled = mode == .fix
        backspaces = log?.backspaces
        uncommitted = log?.uncommitted
        offPageKeys = log?.offPageKeys
        let timed = log?.compositions.flatMap(\.taps) ?? []
        let start = timed.first?.time
        taps = timed.map { tap in
            let t = start.map { Int((tap.time.timeIntervalSince($0) * 1000).rounded()) } ?? 0
            return Tap(key: tap.tap.key, x: tap.tap.x, y: tap.tap.y, t: t, downT: nil, upT: t)
        }
        let touchStart = start ?? log?.compositions.lazy.compactMap { $0.keyTouches?.first?.time }.first
        layout = log?.layout
        compositions = log?.compositions.map {
            Composition(
                text: $0.text, end: $0.end, candidate: $0.candidate, keys: $0.taps.count,
                typed: $0.typed, backspaces: $0.backspaces, whole: $0.whole,
                choice: $0.choice, spaces: $0.spaces, openedList: $0.openedList,
                keyTouches: $0.keyTouches?.map { touch in
                    KeyTouch(key: touch.key, phase: touch.phase, x: touch.x, y: touch.y, bottomY: touch.bottomY,
                             t: touchStart.map { Int((touch.time.timeIntervalSince($0) * 1000).rounded()) } ?? 0)
                }
            )
        }
        self.client = client
        let elapsedMs = elapsedMs
        self.game = game.map { info in
            var info = info
            info.measured = GameInfo.measured(elapsedMs: elapsedMs, outcome: info.outcome, mixed: info.mixed)
            return info
        }
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        receivedAt = try container.decode(String.self, forKey: .receivedAt)
        promptID = try container.decode(String.self, forKey: .promptID)
        prompt = try container.decode(String.self, forKey: .prompt)
        reading = try container.decode(String.self, forKey: .reading)
        grip = try container.decode(Grip.self, forKey: .grip)
        keyboard = try container.decode(TrialKeyboard.self, forKey: .keyboard)
        mode = try container.decode(TrialMode.self, forKey: .mode)
        // Records saved before the switch existed have no key, and they were typed with it off.
        rerank = try container.decodeIfPresent(Bool.self, forKey: .rerank) ?? false
        liveConversion = try container.decodeIfPresent(Bool.self, forKey: .liveConversion) ?? false
        text = try container.decode(String.self, forKey: .text)
        elapsedMs = try container.decodeIfPresent(Int.self, forKey: .elapsedMs)
        deletions = try container.decode(Int.self, forKey: .deletions)
        backspaceEnabled = try container.decode(Bool.self, forKey: .backspaceEnabled)
        backspaces = try container.decodeIfPresent(Int.self, forKey: .backspaces)
        uncommitted = try container.decodeIfPresent(Int.self, forKey: .uncommitted)
        offPageKeys = try container.decodeIfPresent(Int.self, forKey: .offPageKeys)
        taps = try container.decode([Tap].self, forKey: .taps)
        layout = try container.decodeIfPresent(KeyboardLog.Layout.self, forKey: .layout)
        compositions = try container.decodeIfPresent([Composition].self, forKey: .compositions)
        client = try container.decode(Client.self, forKey: .client)
        game = try container.decodeIfPresent(GameInfo.self, forKey: .game)
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(id, forKey: .id)
        try container.encode(receivedAt, forKey: .receivedAt)
        try container.encode(promptID, forKey: .promptID)
        try container.encode(prompt, forKey: .prompt)
        try container.encode(reading, forKey: .reading)
        try container.encode(grip, forKey: .grip)
        try container.encode(keyboard, forKey: .keyboard)
        try container.encode(mode, forKey: .mode)
        try container.encode(rerank, forKey: .rerank)
        try container.encode(liveConversion, forKey: .liveConversion)
        try container.encode(text, forKey: .text)
        try container.encodeIfPresent(elapsedMs, forKey: .elapsedMs)
        try container.encode(deletions, forKey: .deletions)
        try container.encode(backspaceEnabled, forKey: .backspaceEnabled)
        try container.encodeIfPresent(backspaces, forKey: .backspaces)
        try container.encodeIfPresent(uncommitted, forKey: .uncommitted)
        try container.encodeIfPresent(offPageKeys, forKey: .offPageKeys)
        try container.encode(taps, forKey: .taps)
        try container.encodeIfPresent(layout, forKey: .layout)
        try container.encodeIfPresent(compositions, forKey: .compositions)
        try container.encode(client, forKey: .client)
        try container.encodeIfPresent(game, forKey: .game)
    }

    private static func timestamp(_ time: Date) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        formatter.timeZone = .current
        return formatter.string(from: time)
    }
}

/// The saved prompts, one JSON line each, in the app's Documents so the Files app shows them too.
struct TrialStore {
    let url: URL

    func append(_ record: TrialRecord) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        var line = try encoder.encode(record)
        line.append(0x0A)
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            try handle.seekToEnd()
            try handle.write(contentsOf: line)
        } else {
            try line.write(to: url, options: .atomic)
        }
    }

    /// Lines it cannot read are skipped, so one bad line does not hide the rest.
    func records() -> [TrialRecord] {
        guard let text = try? String(contentsOf: url, encoding: .utf8) else { return [] }
        let decoder = JSONDecoder()
        return text.split(separator: "\n").compactMap { try? decoder.decode(TrialRecord.self, from: Data($0.utf8)) }
    }

    func removeAll() throws {
        if FileManager.default.fileExists(atPath: url.path) { try FileManager.default.removeItem(at: url) }
    }
}
