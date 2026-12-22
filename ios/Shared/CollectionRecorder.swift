import Foundation

/// The Japanese keyboard's side of collection. It keeps a key only under a live session, and a
/// composition only with the keys typed under the session live at its commit, so typing in any
/// other app, or after the collection screen went away, is never written, and a prompt's
/// composition is never lost to keys left from the prompt before.
public final class CollectionRecorder {
    private let files: CollectionFiles?
    private let layout: KeyboardLog.Layout
    private let now: () -> Date
    private var log: KeyboardLog?
    private var firstSeenSession: (id: String, time: Date)?
    private var composition: (session: String, taps: [TimedTap], typed: Int, backspaces: Int, spaces: Int, openedList: Bool, keyTouches: [CompositionTouch])?
    /// A write failed. On a phone a keyboard without Full Access cannot write to the App Group.
    private(set) var failed = false

    init(files: CollectionFiles?, layout: KeyboardLog.Layout, now: @escaping () -> Date = Date.init) {
        self.files = files
        self.layout = layout
        self.now = now
    }

    private var liveSession: (session: CollectionSession, firstSeen: Date)? {
        guard let session = files?.readSession() else { return nil }
        let time = now()
        guard session.isLive(at: time) else { return nil }
        if let seen = firstSeenSession, seen.id == session.id { return (session, seen.time) }
        firstSeenSession = (session.id, time)
        return (session, time)
    }

    /// Whether a backspace inside the composition should do nothing.
    var blocksBackspace: Bool {
        guard let composition, let session = liveSession?.session else { return false }
        return session.id == composition.session && session.blocksBackspace
    }

    /// Read for every key, not only a composition's first: keys erased to nothing leave the
    /// composition open, and the next ones may come under the next prompt's session.
    func typed(_ tap: TrialTap) {
        guard let session = liveSession?.session else {
            composition = nil
            return
        }
        if composition?.session != session.id {
            composition = (session.id, [], 0, 0, 0, false, [])
        }
        composition?.taps.append(TimedTap(tap: tap, time: now()))
        composition?.typed += 1
        // Written at once, unlike the keys, so whatever ends the sentence (a match, a pass, the
        // screen going) finds it, and counted on from the log, so a keyboard started again
        // within the session adds to it. Such keys are few, so the writes are too.
        if !tap.onLetterPage {
            update(session) { $0.offPageKeys = ($0.offPageKeys ?? 0) + 1 }
        }
    }

    /// Kept with the composition and written with its commit, so a key press never waits on a
    /// file.
    public func spaced() { composition?.spaces += 1 }

    public var hasComposition: Bool { composition != nil }

    public func touched(_ touch: CompositionTouch) { composition?.keyTouches.append(touch) }

    func openedList() { composition?.openedList = true }

    func backspace(composing: Bool) {
        guard let session = liveSession?.session else { return }
        let open = composition.flatMap { $0.session == session.id ? $0 : nil }
        if composing, open != nil { composition?.backspaces += 1 }
        update(session) {
            $0.backspaces += 1
            if let open { $0.uncommitted = open.typed }
        }
    }

    /// `keys` are the composer's keys before the commit cleared them: the ones the commit read.
    /// `rest` are the keys after them that a front part's commit leaves composing; they go on as
    /// the next composition, with the times they were typed at.
    /// The list stays open over the keys a front part leaves, so they go on with it opened.
    public func committed(
        _ text: String, keys: [TrialTap], whole: Bool, end: CompositionLog.End, candidate: Int?,
        choice: CompositionLog.Choice? = nil, keeping rest: [TrialTap] = []
    ) {
        guard let started = composition else { return }
        let timed = Self.timed(keys + rest, from: started.taps)
        // Keys of the rest typed under an earlier session have no taps here, so the rest carries
        // on, and this composition hands over, only those typed under this one.
        let carried = min(rest.count, timed.count)
        let taps = Array(timed.dropLast(carried))
        composition = rest.isEmpty ? nil : (
            started.session, Array(timed.suffix(carried)), carried, 0, 0, started.openedList, []
        )
        guard let (session, firstSeen) = liveSession, session.id == started.session else { return }
        let start = max(firstSeen, session.resumedAt ?? firstSeen)
        update(session) {
            $0.compositions.append(CompositionLog(
                taps: taps,
                typed: started.typed - carried,
                backspaces: started.backspaces,
                text: text,
                end: end,
                candidate: candidate,
                whole: whole && taps.count == keys.count,
                choice: candidate == nil ? nil : choice,
                spaces: started.spaces,
                openedList: started.openedList,
                keyTouches: started.keyTouches.filter { $0.time >= start }
            ))
            $0.uncommitted = carried
        }
    }

    /// The typed taps that are still among the keys, in order. A tap that backspace erased came
    /// before every key typed after it, so matching from the end finds the keys and not an erased
    /// tap equal to one of them.
    static func timed(_ keys: [TrialTap], from typed: [TimedTap]) -> [TimedTap] {
        var end = typed.endIndex
        var matched: [TimedTap] = []
        for key in keys.reversed() {
            guard let at = typed[..<end].lastIndex(where: { $0.tap == key }) else { break }
            matched.append(typed[at])
            end = at
        }
        return matched.reversed()
    }

    private func update(_ session: CollectionSession, _ change: (inout KeyboardLog) -> Void) {
        guard let files else { return }
        var log = log.flatMap { $0.session == session.id ? $0 : nil }
            ?? files.readLog(session.id) ?? KeyboardLog(session: session.id, layout: layout)
        change(&log)
        do {
            try files.write(log)
            self.log = log
            failed = false
        } catch {
            failed = true
        }
    }
}
