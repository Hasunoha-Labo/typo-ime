import Combine
import Foundation

/// What a round needs from the app: the clock, the collection session the keyboard logs under,
/// the store and a timer. Tests drive a round through a host of their own.
@MainActor
protocol GameHost: AnyObject {
    var now: Date { get }
    var client: TrialRecord.Client { get }
    /// A fresh collection session for this scenario, kept live until `endSession`.
    func openSession(for scenario: Scenario)
    /// Typo 日本語's log under the open session, if it wrote one.
    func readLog() -> KeyboardLog?
    func endSession()
    func save(_ record: TrialRecord) throws
    func removeAll() throws
    func after(_ seconds: TimeInterval, _ work: @escaping @MainActor () -> Void)
}

/// One game screen: the setup, the round being played and its records. Every step a round
/// schedules carries the generation it was scheduled in, and quitting, leaving the front and
/// showing a scenario each start a new one, so nothing of a round outlives it.
@MainActor
final class GamePlay: ObservableObject {
    enum Phase: Equatable {
        case ready
        case playing
        case result(String)
    }

    /// A beat for the eye after a match or a pass, so a habitual Enter or a stray key does not
    /// land in the next scenario.
    static let matchPause: TimeInterval = 0.65
    static let passPause: TimeInterval = 0.35

    @Published private(set) var phase = Phase.ready
    @Published var keyboard: TrialKeyboard { didSet { course = book.nextCourse(on: keyboard, of: courses) ?? 1 } }
    @Published var grip: Grip
    @Published var course = 1
    @Published private(set) var records: [TrialRecord]
    @Published private(set) var scenario: Scenario?
    @Published private(set) var position = 0
    @Published private(set) var progress = GameMatch.Progress(matched: 0, state: .onTrack)
    /// Set while the round waits after a scenario ended.
    @Published private(set) var cleared: GameInfo.Outcome?
    /// Counts the scenarios shown. The field clears when it changes and tags its input with it,
    /// so input meant for one scenario never lands in the next.
    @Published private(set) var shown = 0
    @Published private(set) var roundStart: Date?
    @Published private(set) var notice: String?

    let scenarios: [Scenario]
    let courses: [Int]
    /// The best before the round, so the result can say a new one was set.
    private(set) var bestBefore: Int?
    private let host: GameHost
    private let rerank: Bool
    private let liveConversion: Bool
    private var order: [Scenario] = []
    private(set) var roundID = ""
    private var field = FieldLog()
    private var composing = false
    private var shownAt = Date()
    private var active = false
    private var generation = 0
    private var generator = SystemRandomNumberGenerator()

    var book: GameBook { GameBook(records) }

    init(
        host: GameHost, scenarios: [Scenario], records: [TrialRecord], keyboard: TrialKeyboard, grip: Grip,
        rerank: Bool, liveConversion: Bool = false
    ) {
        self.host = host
        self.scenarios = scenarios
        courses = GameCourse.numbers(in: scenarios)
        self.records = records
        self.keyboard = keyboard
        self.grip = grip
        self.rerank = rerank
        self.liveConversion = liveConversion
        course = book.nextCourse(on: keyboard, of: courses) ?? 1
    }

    /// The app came to the front with the screen shown.
    func activate() {
        guard !active else { return }
        active = true
        guard phase == .playing else { return }
        // The step that would have moved on was cancelled when the app left.
        if cleared != nil { advance() } else { show(scenario) }
    }

    /// The app left the front. A scenario on screen ends as interrupted, so coming back brings
    /// the next one, not a second try.
    func deactivate() {
        guard active else { return }
        active = false
        generation += 1
        if phase == .playing, cleared == nil, scenario != nil {
            field.end(at: host.now)
            finish(.interrupted)
        }
        host.endSession()
    }

    func start() {
        guard phase != .playing else { return }
        bestBefore = book.best(on: keyboard)
        order = GameCourse.round(course, of: scenarios, using: &generator)
        roundID = Self.newID()
        position = 0
        notice = nil
        roundStart = host.now
        phase = .playing
        show(order.first)
    }

    /// The field as the app saw it, with the `shown` it was cleared for.
    func observe(_ text: String, composing: Bool, shown token: Int) {
        guard token == shown, active, phase == .playing, cleared == nil, let scenario else { return }
        guard text != field.text || composing != self.composing else { return }
        // One reading of the clock for the change and the match it makes, so text that arrives
        // whole is not timed by how long this took.
        let now = host.now
        field.change(to: text, at: now)
        self.composing = composing
        let next = GameMatch.progress(field: text, target: scenario.surface, composing: composing)
        if next != progress { progress = next }
        if next.state == .done {
            field.end(at: now)
            finish(.matched)
        }
    }

    func pass() {
        guard active, phase == .playing, cleared == nil, scenario != nil else { return }
        field.end(at: host.now)
        finish(.passed)
    }

    func quit() {
        generation += 1
        host.endSession()
        scenario = nil
        cleared = nil
        phase = .ready
        course = book.nextCourse(on: keyboard, of: courses) ?? course
    }

    func again() {
        phase = .ready
        course = book.nextCourse(on: keyboard, of: courses) ?? course
    }

    func removeAll() {
        try? host.removeAll()
        records = []
        course = book.nextCourse(on: keyboard, of: courses) ?? 1
    }

    private func finish(_ outcome: GameInfo.Outcome) {
        guard let scenario else { return }
        // Read before the session ends, since ending it removes the log.
        let log = host.readLog()
        let mixed = GameKeyboardCheck.mixed(chosen: keyboard, log: log, outcome: outcome)
        let game = GameInfo(
            round: roundID, course: course, category: scenario.category, position: position + 1, outcome: outcome,
            exact: field.text == scenario.surface,
            waitMs: field.first.map { Int(($0.timeIntervalSince(shownAt) * 1000).rounded()) },
            mixed: mixed
        )
        let record = TrialRecord(
            id: Self.newID(), at: host.now,
            prompt: Prompt(id: scenario.id, surface: scenario.surface, reading: scenario.reading),
            grip: grip, keyboard: keyboard, mode: .fix, rerank: rerank, liveConversion: liveConversion, field: field, log: log, client: host.client, game: game
        )
        do {
            try host.save(record)
            records.append(record)
        } catch {
            notice = "保存できませんでした: \(error.localizedDescription)"
        }
        switch record.leftOut {
        case .mixed:
            notice = keyboard == .typo
                ? "この文には Typo 日本語の記録がないので、計測から外しました。使ったキーボードと、そのフルアクセスを確かめてください。"
                : "この文には Typo 日本語の記録があるので、計測から外しました。選んだキーボードを確かめてください。"
        case .noTime:
            notice = "この文は一度に入って時間が 0 だったので、計測から外しました。"
        case .interrupted, nil:
            break
        }
        host.endSession()
        cleared = outcome
        guard active else { return }
        let scheduled = generation
        host.after(outcome == .matched ? Self.matchPause : Self.passPause) { [weak self] in
            guard let self, self.generation == scheduled else { return }
            self.advance()
        }
    }

    private func advance() {
        cleared = nil
        position += 1
        if position < order.count {
            show(order[position])
        } else {
            scenario = nil
            phase = .result(roundID)
        }
    }

    private func show(_ next: Scenario?) {
        generation += 1
        host.endSession()
        scenario = next
        field = FieldLog()
        composing = false
        progress = GameMatch.Progress(matched: 0, state: .onTrack)
        shownAt = host.now
        shown += 1
        if active, let next { host.openSession(for: next) }
    }

    private static func newID() -> String { UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased() }
}

/// Whether Typo 日本語's log contradicts the keyboard the user chose. Typo English logs nothing,
/// so Latin words typed on it inside a Typo round are not a contradiction. A pass is judged only
/// by a log under another keyboard, since a composition left open at the pass is never logged.
enum GameKeyboardCheck {
    static func mixed(chosen: TrialKeyboard, log: KeyboardLog?, outcome: GameInfo.Outcome) -> Bool {
        if chosen != .typo { return log != nil }
        return outcome == .matched && (log?.compositions.isEmpty ?? true)
    }
}

/// The game's field takes text from the keyboard only. Of the edit menu's actions it keeps those
/// that select, copy or remove text; paste, AutoFill, Scan Text, replacement, translation, undo and
/// whatever else would put text in without the keyboard are refused.
enum GameField {
    static let allowedActions: Set<String> = ["select:", "selectAll:", "copy:", "cut:", "delete:"]

    static func allows(action: String) -> Bool { allowedActions.contains(action) }
}
