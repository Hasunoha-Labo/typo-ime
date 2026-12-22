import CoreGraphics
import Foundation

#if SWIFT_PACKAGE
import Trials
#endif

enum JapaneseLeft {
    case letter, digit, other

    init(_ character: Character?) {
        guard let character, character.isASCII, let byte = character.asciiValue else {
            self = .other
            return
        }
        switch byte {
        case 65...90, 97...122: self = .letter
        case 48...57: self = .digit
        default: self = .other
        }
    }
}

struct KeyPress {
    struct Location {
        let point: CGPoint
        let scaleY: CGFloat
    }

    struct Firing {
        let key: Key
        let location: Location
        var phase: CompositionTouch.Phase? = nil
    }

    var key: Key
    var location: Location
    var fired: Bool

    func released(at release: Location, hit: (CGPoint) -> Key?) -> Firing? {
        guard !fired else { return nil }
        let selected = hit(release.point).flatMap { $0.firesOnRelease ? $0 : nil } ?? key
        return Firing(key: selected, location: release, phase: .applied)
    }
}

final class KeyPresses<ID: Hashable> {
    private var active: [ID: KeyPress] = [:]
    private var order: [ID] = []

    subscript(id: ID) -> KeyPress? {
        get { active[id] }
        set { active[id] = newValue }
    }

    var values: Dictionary<ID, KeyPress>.Values { active.values }
    var last: KeyPress? { order.last.flatMap { active[$0] } }

    func clear(keepingOrder: Bool = false) {
        active.removeAll()
        if !keepingOrder { order.removeAll() }
    }

    func begin(_ id: ID, key: Key, at location: KeyPress.Location,
               fire: (KeyPress.Firing) -> Void, startHold: () -> Void) {
        let waits = key.firesOnRelease
        if waits {
            // A second waiting key makes the earlier ones go in before it.
            for id in order {
                guard var press = active[id], !press.fired else { continue }
                press.fired = true
                active[id] = press
                fire(.init(key: press.key, location: press.location, phase: .early))
            }
        }
        active[id] = KeyPress(key: key, location: location, fired: !waits)
        if !waits { fire(.init(key: key, location: location)) }
        startHold()
        order.append(id)
    }

    func move(_ id: ID, to location: KeyPress.Location, hit: (CGPoint) -> Key?) {
        guard var press = active[id], !press.fired else { return }
        press.location = location
        if let key = hit(location.point), key.firesOnRelease { press.key = key }
        active[id] = press
    }

    func end(_ id: ID, at location: KeyPress.Location, hit: (CGPoint) -> Key?,
             endHold: () -> Void, fire: (KeyPress.Firing) -> Void) {
        guard let press = active.removeValue(forKey: id) else { return }
        order.removeAll { $0 == id }
        endHold()
        if let firing = press.released(at: location, hit: hit) { fire(firing) }
    }

    func cancel(_ id: ID) {
        active.removeValue(forKey: id)
        order.removeAll { $0 == id }
    }
}

/// Serializes the keys that arrive while a composition is being committed.
@MainActor
final class CompositionInput {
    private var queued: [() -> Void] = []
    private var generation = 0
    private(set) var committing = false
    var shift = ShiftKey()

    private let showShift: (ShiftKey.State) -> Void
    private let willType: () -> Void
    private let didType: (Tap) -> Void
    private let didInsert: (CompositionCommit, String) -> Void
    private let didFinish: () -> Void
    private let counts: UseCountRecorder?
    private let recorder: CollectionRecorder?

    init(
        showShift: @escaping (ShiftKey.State) -> Void, willType: @escaping () -> Void,
        didType: @escaping (Tap) -> Void, didInsert: @escaping (CompositionCommit, String) -> Void,
        didFinish: @escaping () -> Void, counts: UseCountRecorder? = nil, recorder: CollectionRecorder? = nil
    ) {
        self.showShift = showShift
        self.willType = willType
        self.didType = didType
        self.didInsert = didInsert
        self.didFinish = didFinish
        self.counts = counts
        self.recorder = recorder
    }

    func prepareAppearance(_ composer: Composer, using make: () -> LocalDecoder?,
                           notice: @escaping @Sendable (LocalDecoder) -> Void) {
        if !composer.isComposing, !committing, queued.isEmpty, let client = make() {
            composer.useDecoder(client)
            client.prepareAppearance { [weak client] in
                if let client { notice(client) }
            }
        }
        composer.prewarm()
    }

    /// Layer keys act immediately so queued taps retain the layer they were made on.
    func press(_ kind: Key.Kind, apply: @escaping () -> Void) {
        if kind == .layer || !enqueueIfCommitting(apply) { apply() }
    }

    func observation(
        of firing: KeyPress.Firing, bottom: @autoclosure () -> CGFloat, now: () -> Date = Date.init
    ) -> CompositionTouch.Observation? {
        let kind = firing.key.kind
        guard kind == .enter || kind == .space, let phase = firing.phase, recorder?.hasComposition == true else {
            return nil
        }
        return (phase, bottom() / firing.location.scaleY, now())
    }

    /// Returns true when this key needs no ordinary insertion.
    func applyCompositionKey(
        _ firing: KeyPress.Firing, to composer: Composer, enterEnabled: Bool, japanese: Bool,
        observation: CompositionTouch.Observation?, insertSpace: (String) -> Void
    ) -> Bool {
        func observe(_ key: CompositionTouchKey) {
            guard let observation else { return }
            let point = firing.location.point
            recorder?.touched(CompositionTouch(key: key, phase: observation.phase, x: point.x, y: point.y,
                                              bottomY: observation.bottomY, time: observation.time))
        }
        switch firing.key.kind {
        case .enter:
            guard enterEnabled else { return true }
            guard composer.isComposing else { return false }
            observe(.enter)
            commit(composer, japanese: japanese)
        case .space:
            if composer.isComposing {
                recorder?.spaced()
                observe(.space)
            }
            if japanese, composer.japaneseLeft != .other {
                let space = shift.state == .on ? "\u{3000}" : " "
                clearJapaneseOneShotShift()
                if composer.isComposing {
                    let record = CompositionCommit(composer, end: .typed)
                    insert(record, composer.commitDisplayed())
                    didFinish()
                }
                insertSpace(space)
                return true
            }
            guard composer.isComposing else { return false }
            composer.nextCandidate()
        default:
            return false
        }
        return true
    }

    func enqueueIfCommitting(_ action: @escaping () -> Void) -> Bool {
        guard committing else { return false }
        queued.append(action)
        return true
    }

    func finish(
        _ composer: Composer, shownText: String?, record: (CompositionCommit, String) -> Void,
        reset: () -> Void
    ) {
        // The composer may still have learned front parts to settle after its last key was erased.
        composer.abandon(commitPending: committing)
        guard shownText != nil || composer.isComposing || committing else { return }
        if composer.isComposing {
            counts?.abandoned()
            record(CompositionCommit(composer, end: .abandoned), shownText ?? composer.markedText)
        }
        reset()
        queued.removeAll()
        committing = false
        generation += 1
        didFinish()
    }

    func choose(_ index: Int, from composer: Composer, japanese: Bool, feedback: () -> Void) {
        guard !committing else { return }
        let record = CompositionCommit(composer, end: .candidate, candidate: index, converting: composer.keys(convertedBy: index))
        guard let text = composer.choose(index) else { return }
        feedback()
        if japanese { clearJapaneseOneShotShift() }
        insert(record, text)
        didFinish()
    }

    func clearJapaneseOneShotShift() {
        shift.japaneseEdit()
        showShift(shift.state)
    }

    func typeJapanese(_ key: Tap, onLetters: Bool, into composer: Composer) {
        let letter = shift.japaneseKey(key.key, onLetters: onLetters, committingSelection: composer.selected >= 0)
        var tap = Tap(key: letter, x: key.x, y: key.y)
        if !onLetters, let mark = NumberMark(rawValue: letter), composer.japaneseLeft == .digit {
            tap.numberMark = mark
        }
        if composer.closesComposition(before: tap) {
            clearJapaneseOneShotShift()
            startCommit(composer, end: .symbol, continuation: tap)
        } else {
            showShift(shift.state)
            type(tap, into: composer)
        }
    }

    func commit(_ composer: Composer, japanese: Bool, then action: (() -> Void)? = nil) {
        if let action { queued.insert(action, at: 0) }
        guard !committing else { return }
        if japanese { clearJapaneseOneShotShift() }
        startCommit(composer, end: action == nil ? .enter : .typed)
    }

    private func type(_ tap: Tap, into composer: Composer) {
        let record = CompositionCommit(composer, end: .typed)
        willType()
        composer.type(tap) { insert(record, $0) }
        counts?.typed()
        didType(tap)
    }

    func erase(_ composer: Composer, before: () -> String?, delete: () -> Void) {
        if composer.isComposing {
            counts?.backspaceInComposition()
            composer.backspace()
        } else {
            counts?.backspaceOutside(before: before)
            delete()
        }
    }

    func endAppearance() { counts?.endAppearance() }

    private func insert(_ record: CompositionCommit, _ text: String) {
        didInsert(record, text)
        counts?.committed(text, candidate: record.candidate)
    }

    private func startCommit(_ composer: Composer, end: CompositionLog.End, continuation: Tap? = nil) {
        committing = true
        let generation = generation
        let record = CompositionCommit(composer, end: end)
        Task {
            let text: String?
            if let continuation {
                text = await composer.commitBeforeTyping(continuation)
            } else {
                text = await composer.commit()
            }
            guard generation == self.generation else { return }
            if let text { insert(record, text) }
            if let continuation { type(continuation, into: composer) }
            committing = false
            didFinish()
            while !queued.isEmpty, !committing { queued.removeFirst()() }
        }
    }
}

/// A commit's log fields before the composer clears the converted keys.
struct CompositionCommit: Equatable {
    let keys: [Tap]
    let keeping: [Tap]
    let whole: Bool
    let end: CompositionLog.End
    let candidate: Int?
    let choice: CompositionLog.Choice?

    @MainActor
    init(_ composer: Composer, end: CompositionLog.End, candidate index: Int? = nil, converting: [Tap]? = nil) {
        let all = composer.keys
        let count = converting?.count ?? all.count
        keys = Array(all.prefix(count))
        keeping = Array(all.dropFirst(count))
        whole = composer.keysCoverComposition
        let selection = index ?? (composer.selected >= 0 ? composer.selected : nil)
        candidate = composer.recordedChoice(selection)
        self.end = end == .candidate && selection != nil && candidate == nil ? .enter : end
        choice = candidate.flatMap {
            guard composer.choices.indices.contains($0) else { return nil }
            return switch composer.choices[$0].source {
            case .decoded: .candidate
            case .front: .front
            case .added: .more
            case .completion, .extraCompletion: .completion
            case .local: .local
            }
        }
    }

    @MainActor
    func record(_ text: String, in recorder: CollectionRecorder?) {
        recorder?.committed(text, keys: keys.map(\.trialTap), whole: whole, end: end,
                            candidate: candidate, choice: choice, keeping: keeping.map(\.trialTap))
    }
}

extension Tap {
    var trialTap: TrialTap {
        TrialTap(key: numberMark?.rawValue ?? key, x: x, y: y)
    }
}

struct LearningResetNotice {
    static let text = "日本語の変換学習をリセットしました。"

    var owed = false
    private(set) var shown = false

    mutating func update(ifFree free: Bool, drawn: Bool = false) -> (text: String?, shownNow: Bool) {
        guard free else { return (nil, false) }
        let shownNow = owed && drawn
        if shownNow {
            owed = false
            shown = true
        }
        return (owed || shown ? Self.text : nil, shownNow)
    }

    mutating func dismiss() -> Bool {
        defer { shown = false }
        return shown
    }
}
