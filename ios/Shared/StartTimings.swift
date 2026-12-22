import Foundation
import Synchronization

/// A moment in one appearance of a keyboard, in the order they usually come.
enum StartStep: String, Codable, CaseIterable, Sendable {
    /// iOS made the keyboard's view controller for this appearance.
    case controller
    case viewLoaded
    /// A draw of the keys ended. iOS draws a keyboard before it asks to show it, sometimes long before.
    case keysDrawn
    /// iOS asked to show the keyboard.
    case willAppear
    /// The first turn of the main thread after iOS asked to show the keyboard with its keys drawn,
    /// so a touch from then on is handled at once.
    case keysReady
    case didAppear
    /// The decoder's queue began opening the dictionary, then finished each table.
    case decoderStart
    case dictionary
    case ngram
    case learning
    case english
    /// The decoder answered its first request.
    case decoderReady
    /// The first letter key of the appearance reached the keyboard, and the strip was handed the
    /// first conversion candidates of keys that still held it.
    case firstKey
    case firstCandidates
}

enum StartMemoryMoment: String, Codable, CaseIterable, Sendable {
    case appearance, emojiOpen, emojiClose
}

struct StartMemorySample: Codable, Equatable, Sendable {
    let footprintBytes: UInt64
    let availableBytes: UInt64

    var footprintMiB: Double { Double(footprintBytes) / 1_048_576 }
    var availableMiB: Double { Double(availableBytes) / 1_048_576 }
}

/// One appearance of a keyboard, by step, in milliseconds after its origin: the start of the
/// process for the first appearance in a process, else the first step of this appearance.
struct StartRecord: Codable, Equatable, Sendable {
    enum Kind: String, Codable, Sendable {
        case cold, warm
    }

    struct Mark: Codable, Equatable, Sendable {
        let step: StartStep
        let ms: Double
    }

    /// A controller made this long before iOS asked to show it was made ahead of the switch,
    /// so the time between belongs to no switch. A switch made in place takes far less.
    static let madeAheadMs: Double = 1000

    let id: UUID
    /// "ja" or "en", the keyboard that showed.
    let keyboard: String
    let kind: Kind
    let date: Date
    /// False when a cold start could not read the process start and counts from its first step.
    var fromProcessStart = true
    private(set) var marks: [Mark] = []
    /// phys_footprint in MiB at a step, where the keyboard read it.
    private(set) var footprints: [String: Double] = [:]
    private(set) var emojiDrawFailures: Int?
    private(set) var memorySamples: [String: StartMemorySample]?

    init(id: UUID = UUID(), keyboard: String, kind: Kind, date: Date) {
        self.id = id
        self.keyboard = keyboard
        self.kind = kind
        self.date = date
    }

    func ms(_ step: StartStep) -> Double? { marks.first { $0.step == step }?.ms }

    func ms(from start: StartStep, to end: StartStep) -> Double? {
        guard let start = ms(start), let end = ms(end) else { return nil }
        return end - start
    }

    func footprint(_ step: StartStep) -> Double? { footprints[step.rawValue] }

    func memory(_ moment: StartMemoryMoment) -> StartMemorySample? { memorySamples?[moment.rawValue] }

    mutating func note(memory: StartMemorySample, at moment: StartMemoryMoment, failedDraws: Int? = nil) {
        if memorySamples == nil || moment == .appearance { memorySamples = [:] }
        memorySamples?[moment.rawValue] = memory
        if let failedDraws { emojiDrawFailures = failedDraws }
    }

    /// Only the first time a step happens counts; false for the times after.
    @discardableResult
    mutating func mark(_ step: StartStep, ms: Double) -> Bool {
        guard self.ms(step) == nil else { return false }
        marks.append(Mark(step: step, ms: (ms * 10).rounded() / 10))
        return true
    }

    mutating func note(footprint: Double, at step: StartStep) { footprints[step.rawValue] = footprint }

    /// When iOS asked to show the keyboard, which a clear of the history compares with.
    var shownAt: Date? { ms(.willAppear).map { date + $0 / 1000 } }

    /// iOS made the controller well before it asked to show it.
    var madeAhead: Bool {
        guard let made = ms(from: .controller, to: .willAppear) else { return false }
        return made > Self.madeAheadMs
    }

    /// How long the drawn keys waited for iOS to ask to show them, which is iOS's time.
    var waitMs: Double {
        guard let drawn = ms(from: .keysDrawn, to: .willAppear), drawn > 0 else { return 0 }
        return drawn
    }

    /// The system's part: from the process start to the controller and the drawn keys' wait for
    /// iOS's request, for a first appearance whose process iOS started for it. Nil where the
    /// keyboard cannot see it.
    var systemMs: Double? {
        guard kind == .cold, fromProcessStart, !madeAhead, let controller = ms(.controller) else { return nil }
        return controller + waitMs
    }

    /// The keyboard's part: from where this appearance's work began, the controller or else iOS's
    /// request, to the keys taking touches, less the drawn keys' wait for the request.
    var ownMs: Double? {
        guard !madeAhead, let made = ms(from: .controller, to: .keysReady) else { return ms(from: .willAppear, to: .keysReady) }
        return made - waitMs
    }

    var firstKeyToCandidatesMs: Double? { ms(from: .firstKey, to: .firstCandidates) }

    /// One line for the log: each step and its offset, in the order they happened.
    var summary: String {
        let steps = marks.map { "\($0.step.rawValue)=\(String(format: "%.1f", $0.ms))" }
        let footprintFields = footprints.sorted { $0.key < $1.key }.map { "\($0.key)_mib=\(String(format: "%.1f", $0.value))" }
        let samples = StartMemoryMoment.allCases.compactMap { moment in
            memory(moment).map {
                String(format: "memory_%@_footprint_mib=%.1f memory_%@_available_mib=%.1f",
                       moment.rawValue, $0.footprintMiB, moment.rawValue, $0.availableMiB)
            }
        }
        let failures = emojiDrawFailures.map { ["emoji_draw_failures=\($0)"] } ?? []
        let origin = "origin=\(String(format: "%.4f", date.timeIntervalSince1970))"
        return (["keyboard=\(keyboard)", "kind=\(kind.rawValue)", "from_process_start=\(fromProcessStart)", origin] + steps + footprintFields + samples + failures).joined(separator: " ")
    }
}

/// The steps of the appearance in progress. The first appearance in a process is cold and counts
/// from the process start; each later one is warm and counts from its first step. Every step names
/// the appearance it belongs to, and is dropped unless that appearance is the open one, so work
/// begun under one appearance never marks the next.
final class StartTimeline: Sendable {
    /// A moment by the wall clock, which dates a record and places it against the process start,
    /// and by the monotonic clock, which every interval inside the process is measured on, so
    /// setting the phone's clock cannot make one negative.
    struct Now: Sendable {
        var date: Date
        var instant: ContinuousClock.Instant

        static var current: Now { Now(date: Date(), instant: .now) }
    }

    private struct Open {
        var record: StartRecord
        /// The record's origin on the monotonic clock.
        let origin: ContinuousClock.Instant
        var ended = false

        var seen: Bool { record.ms(.willAppear) != nil }
    }

    private struct State {
        var open: Open?
        var began = false
    }

    private let state = Mutex(State())
    private let keyboard: String
    private let processStart: Date?
    private let now: @Sendable () -> Now

    init(keyboard: String, processStart: Date?, now: @escaping @Sendable () -> Now = { .current }) {
        self.keyboard = keyboard
        self.processStart = processStart
        self.now = now
    }

    /// iOS made a controller, which begins an appearance unless one the user saw is still open;
    /// then the controller's own begins when iOS asks to show it. An earlier appearance that was
    /// never shown gives way.
    func controllerMade() -> UUID? {
        let now = now()
        return state.withLock { state in
            if let open = state.open, !open.ended, open.seen { return nil }
            Self.begin(&state, keyboard: keyboard, processStart: processStart, at: now)
            return Self.mark(&state, .controller, at: now)
        }
    }

    /// iOS asked to show the keyboard. It continues `appearance` while that is open, else a new
    /// appearance begins here, as when a controller is shown again.
    func willAppear(continuing appearance: UUID?) -> UUID {
        let now = now()
        return state.withLock { state in
            if state.open?.record.id != appearance || state.open?.ended != false {
                Self.begin(&state, keyboard: keyboard, processStart: processStart, at: now)
            }
            return Self.mark(&state, .willAppear, at: now)
        }
    }

    private static func begin(_ state: inout State, keyboard: String, processStart: Date?, at now: Now) {
        if state.began {
            state.open = Open(record: StartRecord(keyboard: keyboard, kind: .warm, date: now.date), origin: now.instant)
        } else {
            let start = processStart ?? now.date
            var record = StartRecord(keyboard: keyboard, kind: .cold, date: start)
            record.fromProcessStart = processStart != nil
            let since = max(0, now.date.timeIntervalSince(start))
            state.open = Open(record: record, origin: now.instant - .microseconds(Int64(since * 1_000_000)))
        }
        state.began = true
    }

    private static func mark(_ state: inout State, _ step: StartStep, at now: Now) -> UUID {
        // Every path here has just begun or found the open appearance.
        let origin = state.open!.origin
        state.open!.record.mark(step, ms: (now.instant - origin) / .milliseconds(1))
        return state.open!.record.id
    }

    /// Whether this was the first time `appearance`, still open, reached `step`.
    @discardableResult
    func mark(_ step: StartStep, in appearance: UUID) -> Bool {
        let now = now()
        return state.withLock { state in
            guard let open = state.open, open.record.id == appearance, !open.ended else { return false }
            return state.open!.record.mark(step, ms: (now.instant - open.origin) / .milliseconds(1))
        }
    }

    /// Kept apart from `mark`, so reading the memory does not count toward the step.
    func note(footprint: Double, at step: StartStep, in appearance: UUID) {
        state.withLock { state in
            guard let open = state.open, open.record.id == appearance, !open.ended, open.record.ms(step) != nil else { return }
            state.open!.record.note(footprint: footprint, at: step)
        }
    }

    func note(memory: StartMemorySample, at moment: StartMemoryMoment, failedDraws: Int? = nil, in appearance: UUID) -> StartRecord? {
        state.withLock { state in
            guard let open = state.open, open.record.id == appearance, !open.ended, open.seen else { return nil }
            state.open!.record.note(memory: memory, at: moment, failedDraws: failedDraws)
            return state.open!.record
        }
    }

    /// The keyboard went away. The record is what that appearance took, if the user saw it.
    func ended(_ appearance: UUID) -> StartRecord? {
        state.withLock { state in
            guard let open = state.open, open.record.id == appearance, !open.ended else { return nil }
            state.open!.ended = true
            return open.seen ? open.record : nil
        }
    }

    /// The record of `appearance` so far, while it is open and once the user has seen it.
    func record(of appearance: UUID) -> StartRecord? {
        state.withLock { state in
            guard let open = state.open, open.record.id == appearance, !open.ended, open.seen else { return nil }
            return open.record
        }
    }
}

/// Ties the decoder's opening, which runs on its own queue, to the appearance its controller was
/// in when the opening began, so tables that finish opening after that appearance ended do not
/// mark the next.
final class DecoderOpening: Sendable {
    private let state = Mutex<(current: UUID?, opening: UUID?)>((nil, nil))

    /// The controller's appearance changed; nil once it went away.
    func controller(isIn appearance: UUID?) {
        state.withLock { $0.current = appearance }
    }

    /// The appearance `step` of the opening belongs to.
    func appearance(of step: StartStep) -> UUID? {
        state.withLock { state in
            if step == .decoderStart { state.opening = state.current }
            return state.opening
        }
    }
}

/// The first letter key of an appearance, and the strip's first candidates for keys that still
/// hold it. If the key leaves the composition before any come, as when it is erased or the
/// composition is reset, the appearance has no such interval rather than one that runs on to a
/// later key's candidates.
struct FirstKey<Key: Equatable> {
    private enum State {
        case waiting, watching(Key), over
    }

    private var state = State.waiting

    init() {}

    /// No letter key has been typed in this appearance yet.
    var isWaiting: Bool {
        if case .waiting = state { true } else { false }
    }

    /// Takes the first letter key once it is in the composition.
    mutating func typed(_ key: Key) {
        guard isWaiting else { return }
        state = .watching(key)
    }

    /// After each change the strip shows: true once, when it was handed candidates while the
    /// composition still held the first key.
    /// `candidates` is read only while the first key is watched, so later keys pay nothing for it.
    mutating func shown(keys: [Key], candidates: @autoclosure () -> Bool) -> Bool {
        guard case .watching(let first) = state else { return false }
        guard keys.contains(first) else {
            state = .over
            return false
        }
        guard candidates() else { return false }
        state = .over
        return true
    }
}

extension StartTimeline {
    /// When this process started, from the kernel, so a cold start counts the time before any of
    /// the keyboard's code ran.
    static var processStart: Date? {
        var info = kinfo_proc()
        var size = MemoryLayout<kinfo_proc>.stride
        var name: [Int32] = [CTL_KERN, KERN_PROC, KERN_PROC_PID, getpid()]
        guard sysctl(&name, UInt32(name.count), &info, &size, nil, 0) == 0, size > 0 else { return nil }
        let start = info.kp_proc.p_un.__p_starttime
        return Date(timeIntervalSince1970: Double(start.tv_sec) + Double(start.tv_usec) / 1_000_000)
    }
}

/// The last appearances the keyboards recorded, in the App Group so the app can show them. The
/// Japanese and English keyboards are separate processes, so each record is a file of its own that
/// only its keyboard writes; no writer reads and writes back another's. Without Full Access a
/// keyboard cannot write there, and the list stays empty.
struct StartLog {
    static let limit = 20
    let directory: URL

    init(directory: URL) { self.directory = directory }

    init?(appBundleID: String) {
        guard let root = FileManager.default.containerURL(
            forSecurityApplicationGroupIdentifier: AppGroup.identifier(appBundleID: appBundleID)
        ) else { return nil }
        directory = root.appendingPathComponent("starts", isDirectory: true)
    }

    /// Holds the time of the last clear. A record of an appearance from before it is not shown,
    /// even when a keyboard that was open then writes it again afterwards.
    private var clearedFile: URL { directory.appendingPathComponent("cleared.json") }

    private var cleared: Date? {
        guard let data = try? Data(contentsOf: clearedFile) else { return nil }
        return try? CollectionJSON.decoder().decode(Date.self, from: data)
    }

    private func isCleared(_ record: StartRecord, since cleared: Date?) -> Bool {
        guard let cleared else { return false }
        return (record.shownAt ?? record.date) < cleared
    }

    private var recordFiles: [URL] {
        let files = (try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? []
        return files.filter { $0.pathExtension == "json" && $0.lastPathComponent != clearedFile.lastPathComponent }
    }

    /// Newest appearance first.
    func read() -> [StartRecord] {
        let cleared = cleared
        let decoder = CollectionJSON.decoder()
        let records = recordFiles.compactMap { file in
            (try? Data(contentsOf: file)).flatMap { try? decoder.decode(StartRecord.self, from: $0) }
        }
        return Array(records
            .filter { !isCleared($0, since: cleared) }
            .sorted { ($0.shownAt ?? $0.date) > ($1.shownAt ?? $1.date) }
            .prefix(Self.limit))
    }

    /// Writes `record` in place of an earlier copy of the same appearance, then drops the oldest
    /// files beyond the limit.
    func save(_ record: StartRecord) throws {
        guard !isCleared(record, since: cleared) else { return }
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let file = directory.appendingPathComponent("\(record.id.uuidString).json")
        try CollectionJSON.encoder().encode(record).write(to: file, options: .atomic)
        let files = recordFiles
        guard files.count > Self.limit else { return }
        // In the order the screen lists them, so a late save of an older appearance cannot push
        // out one the screen shows.
        let decoder = CollectionJSON.decoder()
        let shown = files.map { file in
            let record = (try? Data(contentsOf: file)).flatMap { try? decoder.decode(StartRecord.self, from: $0) }
            return (file: file, at: record.map { $0.shownAt ?? $0.date } ?? .distantPast)
        }
        for old in shown.sorted(by: { $0.at > $1.at }).dropFirst(Self.limit) {
            try? FileManager.default.removeItem(at: old.file)
        }
    }

    func removeAll(at date: Date = Date()) {
        try? FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try? CollectionJSON.encoder().encode(date).write(to: clearedFile, options: .atomic)
        for file in recordFiles { try? FileManager.default.removeItem(at: file) }
    }
}

/// What the app's screen and its shared text say about a set of records, by kind of appearance.
struct StartSummary: Equatable {
    struct Group: Equatable {
        var count = 0
        var system: [Double] = []
        var own: [Double] = []
        var firstKeyToCandidates: [Double] = []
    }

    enum Kind: CaseIterable {
        /// A first appearance whose process iOS started for it.
        case launched
        /// A first appearance of a keyboard iOS made well before the switch.
        case madeAhead
        /// The keyboard showed again in a process that had already shown it.
        case again
    }

    private(set) var groups: [Kind: Group] = [:]

    init(_ records: [StartRecord]) {
        for record in records {
            let kind: Kind = record.kind == .warm ? .again : record.madeAhead ? .madeAhead : .launched
            var group = groups[kind] ?? Group()
            group.count += 1
            if let ms = record.systemMs { group.system.append(ms) }
            if let ms = record.ownMs { group.own.append(ms) }
            if let ms = record.firstKeyToCandidatesMs { group.firstKeyToCandidates.append(ms) }
            groups[kind] = group
        }
    }

    static func median(_ values: [Double]) -> Double? {
        guard !values.isEmpty else { return nil }
        let sorted = values.sorted()
        let middle = sorted.count / 2
        return sorted.count.isMultiple(of: 2) ? (sorted[middle - 1] + sorted[middle]) / 2 : sorted[middle]
    }
}

extension StartSummary.Kind {
    var title: String {
        switch self {
        case .launched: "初回（切り替えでキーボードが起動）"
        case .madeAhead: "初回（iOS が先に用意していた）"
        case .again: "再表示（起動済みのキーボード）"
        }
    }

    /// What the system's row counts, or why the keyboard cannot count it.
    var systemLabel: String {
        switch self {
        case .launched: "iOS 側（起動と、表示の指示を待つ時間）"
        case .madeAhead, .again: "iOS 側（キーボードからは測れません）"
        }
    }

    var ownLabel: String {
        switch self {
        case .launched: "Typo IME 側（画面を作り始めてから打てるまで）"
        case .madeAhead: "Typo IME 側（表示の指示から打てるまで）"
        case .again: "Typo IME 側（作り始め、または表示の指示から打てるまで）"
        }
    }

    static let ownNote = "「Typo IME 側」は、iOS がキーボードの画面を作らせ始めてから、キーを打てるようになるまでです。キーを描き終えてから iOS が表示を指示するまで待った時間は除きます。それ以外の iOS の処理（画面を作らせ始めてから中身を求めるまでの待ちなど。シミュレータでは約 18 ms）は分けられないので含みます。iOS が先に用意していた回は、表示の指示から数えます。再表示では、作り始めから数える回と、表示の指示から数える回があり（iOS が画面を作り直したかどうかなどで変わります）、長さの違う2種類が混ざります。"
    static let firstKeyLabel = "最初の文字キーから、その変換候補を候補欄に渡すまで"
    static let firstKeyNote = "「\(firstKeyLabel)」は、表示のあと最初に打った日本語の文字キーをキーボードが受け取ってから（ふつうは指を離したとき）、そのキーを含む入力の変換候補を候補欄に渡すまでです。候補が画面に描かれるまでの時間は含みません。候補が出る前にその文字が入力から消えた回（消した、入力をやり直したなど）には、この値はありません。"
}

extension StartSummary {
    /// The records as plain text, for the owner to send; nothing leaves the phone otherwise.
    static func text(_ records: [StartRecord], at date: Date = Date()) -> String {
        let summary = StartSummary(records)
        let format = { (values: [Double]) in
            median(values).map { String(format: "中央値 %.0f ms（%d 回）", $0, values.count) } ?? "—"
        }
        var lines = ["Typo IME 切り替えの速さ（直近 \(records.count) 回、\(date.formatted(date: .numeric, time: .shortened)) 時点）"]
        for kind in Kind.allCases {
            guard let group = summary.groups[kind] else { continue }
            lines.append("■ \(kind.title): \(group.count) 回")
            lines.append("  \(kind.systemLabel): \(kind == .launched ? format(group.system) : "—")")
            lines.append("  \(kind.ownLabel): \(format(group.own))")
            lines.append("  \(Kind.firstKeyLabel): \(format(group.firstKeyToCandidates))")
        }
        lines.append(Kind.ownNote)
        lines.append(Kind.firstKeyNote)
        lines.append("")
        lines.append("1 回ずつの記録:")
        lines += records.map(\.summary)
        return lines.joined(separator: "\n")
    }
}
