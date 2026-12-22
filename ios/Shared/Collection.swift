import Foundation

/// The App Group the app and the Japanese keyboard share: "group." and the app's bundle ID. The
/// bundle ID differs between the simulator and the phone, so the group is derived from it.
enum AppGroup {
    static let liveConversionKey = "liveConversion"
    static let autoCommitSymbolsKey = "autoCommitSymbols"
    static func identifier(appBundleID: String) -> String { "group." + appBundleID }

    /// The app's bundle ID from a keyboard's, which adds ".ja" or ".en" to it.
    static func appBundleID(ofExtension id: String) -> String {
        id.lastIndex(of: ".").map { String(id[..<$0]) } ?? id
    }

    static func files(appBundleID: String) -> CollectionFiles? {
        FileManager.default
            .containerURL(forSecurityApplicationGroupIdentifier: identifier(appBundleID: appBundleID))
            .map { CollectionFiles(root: $0.appendingPathComponent("collection", isDirectory: true)) }
    }
}

/// The prompt the collection screen shows. The keyboard logs typing only while one is live.
struct CollectionSession: Codable, Equatable {
    let id: String
    let promptID: String
    /// The app moves this forward while the screen is shown, so an app that was killed does not
    /// leave logging on in other apps.
    let expires: Date
    /// Backspace does nothing inside a composition, for prompts typed without fixing mistakes.
    let blocksBackspace: Bool

    /// A timer that missed expiry cannot vouch for touches taken before the renewal.
    var resumedAt: Date? = nil

    static let lifetime: TimeInterval = 5

    enum CodingKeys: String, CodingKey {
        case id, expires
        case resumedAt = "resumed_at"
        case promptID = "prompt_id"
        case blocksBackspace = "blocks_backspace"
    }

    func isLive(at now: Date) -> Bool { now < expires }

    func renewed(at now: Date) -> Self {
        Self(id: id, promptID: promptID, expires: now + Self.lifetime, blocksBackspace: blocksBackspace,
             resumedAt: isLive(at: now) ? resumedAt : now)
    }
}

/// A letter key as the decoder takes it, in layout units.
public struct TrialTap: Codable, Equatable {
    let key: String
    let x: Double
    let y: Double

    public init(key: String, x: Double, y: Double) {
        self.key = key
        self.x = x
        self.y = y
    }

    /// Whether the key is on Typo 日本語's letter page, a to z and - (ー), the only page whose taps
    /// `typo-ime trials` and `fit` model.
    var onLetterPage: Bool {
        key.utf8.count == 1 && (("a"..."z").contains(key.lowercased()) || key == "-")
    }
}

struct TimedTap: Codable, Equatable {
    let tap: TrialTap
    /// When the key went in, which for a letter is when the finger lifted, or when the next
    /// finger landed first.
    let time: Date
}

public enum CompositionTouchKey: String, Codable {
    case enter, space
}

public struct CompositionTouch: Codable, Equatable {
    public enum Phase: String, Codable { case applied, early }
    public typealias Observation = (phase: Phase, bottomY: Double, time: Date)

    let key: CompositionTouchKey
    let phase: Phase
    let x: Double
    let y: Double
    let bottomY: Double
    let time: Date

    public init(key: CompositionTouchKey, phase: Phase, x: Double, y: Double, bottomY: Double, time: Date) {
        self.key = key
        self.phase = phase
        self.x = x
        self.y = y
        self.bottomY = bottomY
        self.time = time
    }
}

/// One composition the keyboard committed during a session.
public struct CompositionLog: Codable, Equatable {
    public enum End: String, Codable {
        /// Enter, or another key that commits as Enter does, such as punctuation.
        case enter, typed
        /// Continuing after a trailing symbol committed the preceding composition.
        case symbol
        /// A tap on the candidate strip.
        case candidate
        /// Left in the field as shown, when the cursor moved or the keyboard went away.
        case abandoned
    }

    /// The keys the commit read, those left after backspace, in order.
    var taps: [TimedTap]
    /// Keys typed, erased ones included: letters, and digits and symbols since they joined the
    /// composition.
    var typed: Int
    var backspaces: Int
    var text: String
    var end: End
    /// The strip position that went in, chosen by space or a tap; nil for the decoder's pick.
    var candidate: Int?
    /// False when kana that a backspace left stood in front of the keys, so the decoder never
    /// saw the whole composition.
    var whole: Bool
    /// What `candidate` was. Nil in logs of builds before it, and with no candidate.
    var choice: Choice? = nil
    /// Space presses while it was converting, those while the candidates were still being decoded
    /// included. Nil in logs of builds before it.
    var spaces: Int? = nil
    /// Whether the candidate list was open at some time during it, or during the composition a
    /// front part was committed from, whose rest this is. Nil in logs of builds before it.
    var openedList: Bool? = nil
    var keyTouches: [CompositionTouch]? = nil

    public enum Choice: String, Codable {
        /// A conversion of every key the decoder gave, in the strip or the open list.
        case candidate
        /// A front part, which converts the first keys only.
        case front
        /// A spelling the open list added after the decoder's candidates.
        case more
        /// The completion of a half-typed word.
        case completion
        /// One the keyboard made itself, such as the reading in katakana.
        case local
    }
}

/// What the Japanese keyboard saw during one session, rewritten whole after every change so the
/// app never reads half of it.
struct KeyboardLog: Codable, Equatable {
    struct Layout: Codable, Equatable {
        let name: String
        let version: Int
    }

    let session: String
    let layout: Layout
    var compositions: [CompositionLog] = []
    /// Every backspace press, held repeats included, in a composition or not.
    var backspaces = 0
    /// Keys of the composition still open at the last write, a commit or a backspace: once
    /// the session is over, those in no composition, as keys erased to nothing that no composition
    /// took up. Nil in logs of builds before it.
    var uncommitted: Int? = nil
    /// Keys of the number and symbol pages typed under the session, erased ones included, so a
    /// record tells it saw one whatever became of it. Nil when there were none, and in logs of
    /// builds before it.
    var offPageKeys: Int? = nil
}

/// Where collection data lives in the App Group. The app writes the session; the keyboard writes
/// one log per session and removes nothing. The app removes a log only once its session is over.
struct CollectionFiles {
    let root: URL

    var session: URL { root.appendingPathComponent("session.json") }

    func log(_ session: String) -> URL {
        root.appendingPathComponent("keyboard", isDirectory: true).appendingPathComponent("\(session).json")
    }

    func readSession() -> CollectionSession? { read(CollectionSession.self, from: session) }

    func write(_ value: CollectionSession) throws { try write(value, to: session) }

    func removeSession() { try? FileManager.default.removeItem(at: session) }

    func readLog(_ session: String) -> KeyboardLog? { read(KeyboardLog.self, from: log(session)) }

    func write(_ value: KeyboardLog) throws { try write(value, to: log(value.session)) }

    func removeLog(_ session: String) { try? FileManager.default.removeItem(at: log(session)) }

    func removeAll() { try? FileManager.default.removeItem(at: root) }

    private func read<T: Decodable>(_ type: T.Type, from url: URL) -> T? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? CollectionJSON.decoder().decode(type, from: data)
    }

    private func write(_ value: some Encodable, to url: URL) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try CollectionJSON.encoder().encode(value).write(to: url, options: .atomic)
    }
}

enum CollectionJSON {
    static func encoder() -> JSONEncoder {
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .secondsSince1970
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return encoder
    }

    static func decoder() -> JSONDecoder {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .secondsSince1970
        return decoder
    }
}
