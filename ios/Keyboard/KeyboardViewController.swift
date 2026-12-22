import os
import UIKit

/// One keyboard of the pair: Japanese romaji or English, set by TypoLanguage in Info.plist.
/// iOS's globe switches between them like the built-in Japanese and English keyboards.
final class KeyboardViewController: UIInputViewController {
    private let layout = KeyboardLayout.bundled
    private let language = Bundle.main.object(forInfoDictionaryKey: "TypoLanguage") as? String == "en" ? "en" : "ja"
    private lazy var keyboardView = KeyboardView(layout: layout, layer: language)
    private lazy var emojiPanel: EmojiPanelView = {
        let panel = EmojiPanelView(language: language, configureBackspace: keyboardView.connectPanelBackspace)
        panel.onInsert = { [weak self, weak panel] text in
            self?.afterCommit {
                guard let self else { return }
                self.insert(text)
                panel?.didInsert(text)
            }
        }
        panel.onFirstScreen = { [weak self] in self?.samplePanelMemory(at: .emojiOpen) }
        panel.onReturn = { [weak self] in self?.closeEmojiPanel() }
        return panel
    }()
    private var collectEmojiDiagnostics = false
    private var client: LocalDecoder?
    private var resetNotice = LearningResetNotice()
    private lazy var composer = makeComposer()
    /// Logs typing while the app's collection screen shows a prompt; the English keyboard has none.
    private lazy var recorder: CollectionRecorder? = language == "ja" ? CollectionRecorder(
        files: Bundle.main.bundleIdentifier.flatMap { AppGroup.files(appBundleID: AppGroup.appBundleID(ofExtension: $0)) },
        layout: KeyboardLog.Layout(name: layout.name, version: layout.version)
    ) : nil
    private lazy var useCounts: UseCountRecorder? = {
        guard language == "ja", let extensionID = Bundle.main.bundleIdentifier,
              let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String else { return nil }
        let appID = AppGroup.appBundleID(ofExtension: extensionID)
        let writer = UseCountWriter(store: { UseCountStore(appBundleID: appID) }, taskIsLive: { date in
            AppGroup.files(appBundleID: appID)?.readSession()?.isLive(at: date) == true
        })
        return UseCountRecorder { [weak self] delta in
            guard let self, hasFullAccess else { return }
            let date = Date()
            let row = UseCountKey(build: build, live: liveConversion, autoCommit: autoCommitSymbols,
                                  day: UseCountKey.day(at: date, in: .current))
            writer.enqueue(UseCountRow(key: row, counts: delta), at: date)
        }
    }()
    private var heightConstraint: NSLayoutConstraint?
    private lazy var input = CompositionInput(
        showShift: { [weak self] in self?.keyboardView.shift = $0 },
        willType: { [weak self] in
            if let self, firstKey.isWaiting { mark(.firstKey) }
        },
        didType: { [weak self] tap in
            guard let self else { return }
            firstKey.typed(tap)
            recorder?.typed(tap.trialTap)
        },
        didInsert: { [weak self] record, text in
            if let self { record.record(text, in: recorder) }
            self?.replaceMarkedText(with: text)
        },
        didFinish: { [weak self] in self?.render() }, counts: useCounts, recorder: recorder
    )
    private var committing: Bool { input.committing }
    private var shiftKey: ShiftKey {
        get { input.shift }
        set { input.shift = newValue }
    }
    private var shownMarkedText: String?
    private var writingMarkedText = false
    private lazy var settings = Bundle.main.bundleIdentifier.flatMap {
        UserDefaults(suiteName: AppGroup.identifier(appBundleID: AppGroup.appBundleID(ofExtension: $0)))
    }
    /// The text before the cursor when the shown composition went into the field.
    private var textBeforeComposition = ""
    /// Whether the backspace being held started inside the composition.
    private var erasingComposition = false
    private var cursorText = CursorText(before: nil, after: nil)
    /// Whether the last key typed a space, for the double-space period.
    private var spaceTyped = false
    /// Whether this controller's keys have been drawn, which iOS may do long before it shows them.
    private var keysAreDrawn = false
    private var keysAreUsable = false
    /// Between viewWillAppear and viewWillDisappear.
    private var appearing = false
    private var onScreen = false
    /// The appearance this controller's steps belong to; nil once it went away.
    private var appearance: UUID?
    private let opening = DecoderOpening()
    private var firstKey = FirstKey<Tap>()

    private nonisolated static let timeline = StartTimeline(
        keyboard: Bundle.main.object(forInfoDictionaryKey: "TypoLanguage") as? String == "en" ? "en" : "ja",
        processStart: StartTimeline.processStart
    )
    private static let startLog = Bundle.main.bundleIdentifier.flatMap { StartLog(appBundleID: AppGroup.appBundleID(ofExtension: $0)) }
    private static let startLogger = Logger(subsystem: "local.ime-poc.typoime", category: "start")
    /// Serial, so the saves of one appearance reach its file in order.
    private static let startLogQueue = DispatchQueue(label: "TypoIME.startLog", qos: .utility)

    /// iOS plays the keyboard click only for an input view that asks for it.
    private final class ClickingInputView: UIInputView, UIInputViewAudioFeedback {
        var enableInputClicksWhenVisible: Bool {
            #if targetEnvironment(simulator)
            return false
            #else
            return true
            #endif
        }
    }

    private static let layerSuffix = ["letters": "", "numbers": "-numbers", "symbols": "-symbols"]

    override init(nibName: String?, bundle: Bundle?) {
        super.init(nibName: nibName, bundle: bundle)
        appearance = Self.timeline.controllerMade()
        opening.controller(isIn: appearance)
        if let appearance { Self.timeline.note(footprint: Self.footprint, at: .controller, in: appearance) }
    }

    private func observeOpening(_ client: LocalDecoder) {
        let opening = opening
        client.reportOpening { [weak self] reached in
            let step = StartStep(reached)
            if let appearance = opening.appearance(of: step), Self.timeline.mark(step, in: appearance),
               step == .decoderReady {
                Self.timeline.note(footprint: Self.footprint, at: step, in: appearance)
            }
            if step == .decoderReady {
                DispatchQueue.main.async { [weak self] in self?.prewarmEmojiIfReady() }
            }
        }
    }

    private func mark(_ step: StartStep) {
        if let appearance { Self.timeline.mark(step, in: appearance) }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    private nonisolated static var footprint: Double { Double(LocalDecoder.memory.phys_footprint) / 1_048_576 }

    /// Logs the showing so far and keeps it for the app's screen, off the main thread.
    private static func recordStart(_ record: StartRecord?) {
        guard let record else { return }
        startLogQueue.async {
            startLogger.notice("start id=\(record.id.uuidString, privacy: .public) \(record.summary, privacy: .public)")
            try? startLog?.save(record)
        }
    }

    private nonisolated static func memorySample() -> StartMemorySample {
        StartMemorySample(footprintBytes: LocalDecoder.memory.phys_footprint, availableBytes: UInt64(os_proc_available_memory()))
    }

    private func samplePanelMemory(at moment: StartMemoryMoment) {
        guard collectEmojiDiagnostics, let appearance else { return }
        // Read at the panel event so the async write cannot sample after another transition.
        let failures = moment == .appearance ? 0 : emojiPanel.failedDraws
        Self.recordStart(Self.timeline.note(memory: Self.memorySample(), at: moment, failedDraws: failures, in: appearance))
    }

    private func closeEmojiPanel() {
        guard keyboardView.showEmojiPanel(nil) else { return }
        samplePanelMemory(at: .emojiClose)
        collectEmojiDiagnostics = false
        if resetNotice.owed { render() }
    }

    override func loadView() {
        inputView = ClickingInputView(frame: .zero, inputViewStyle: .default)
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        keyboardView.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(keyboardView)
        NSLayoutConstraint.activate([
            keyboardView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            keyboardView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            keyboardView.topAnchor.constraint(equalTo: view.topAnchor),
            keyboardView.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        // Resolve the shared container before a key can fire.
        _ = recorder
        keyboardView.onPress = { [unowned self] in press($0) }
        keyboardView.onCandidate = { [unowned self] index, point in choose(index, at: point) }
        keyboardView.onLookFurther = { [unowned self] in composer.showMore() }
        keyboardView.onListOpen = { [unowned self] open in composer.setListOpen(open) }
        keyboardView.onListInteraction = { [unowned self] active in composer.setListInteracting(active) }
        keyboardView.onRepeat = { [unowned self] _ in repeatBackspace() }
        keyboardView.onCursorDrag = { [unowned self] in startCursorDrag() }
        keyboardView.onCursorStep = { [unowned self] direction in moveCursor(direction) }
        keyboardView.onDrawn = { [weak self] in
            guard let self else { return }
            mark(.keysDrawn)
            guard !keysAreDrawn else { return }
            keysAreDrawn = true
            keysMayBeReady()
        }
        keyboardView.observeStripMessageDrawing { [weak self] text in
            if text == LearningResetNotice.text { _ = self?.resetNoticeText(drawn: true) }
        }
        keyboardView.onListOpened = { [weak self] in self?.recorder?.openedList() }
        mark(.viewLoaded)
    }

    /// The keys take touches from the first turn of the main thread after iOS asked to show them
    /// drawn. The text attributes' warm-up waits for that too, so it neither runs for a keyboard
    /// iOS only drew ahead nor competes with the first draw.
    private func keysMayBeReady() {
        guard keysAreDrawn, appearing, let shown = appearance else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self, appearing, appearance == shown, Self.timeline.mark(.keysReady, in: shown) else { return }
            keysAreUsable = true
            Self.recordStart(Self.timeline.record(of: shown))
            _ = Self.textAttributesWarmed
            prewarmEmojiIfReady()
        }
    }

    /// The first AttributeContainer made from UIKit's keys makes Foundation look up their
    /// attribute scope, which took 25 to 30 ms of the main thread at the strip's first candidate
    /// on the simulator; made first on another thread, it took the main thread 0.25 ms on the Mac.
    /// A first key that reaches the strip before this has finished may wait on part of the same
    /// lookup or repeat it on the main thread; that case was not measured.
    private static let textAttributesWarmed: Void = DispatchQueue.global(qos: .userInitiated).async {
        _ = AttributeContainer([.font: UIFont.systemFont(ofSize: 17), .foregroundColor: UIColor.label])
    }

    private var liveConversion: Bool { settings?.bool(forKey: AppGroup.liveConversionKey) ?? false }
    private var autoCommitSymbols: Bool { settings?.object(forKey: AppGroup.autoCommitSymbolsKey) as? Bool ?? true }

    private func makeComposer() -> Composer {
        let composer = Composer(
            client: client,
            liveConversion: { [weak self] in
                self?.liveConversion ?? false
            },
            autoCommitSymbols: { [weak self] in
                self?.autoCommitSymbols ?? true
            },
            textBefore: { [weak self] in self?.textDocumentProxy.documentContextBeforeInput }
        )
        // Weak, since a request can outlive the controller and the composer it replaced.
        composer.onChange = { [weak self] in self?.render() }
        return composer
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        appearance = Self.timeline.willAppear(continuing: appearance)
        opening.controller(isIn: appearance)
        firstKey = FirstKey()
        appearing = true
        if language == "ja" {
            input.prepareAppearance(composer, using: {
                guard let next = LocalDecoder.fromBundle() else { return nil }
                client = next
                resetNotice = LearningResetNotice()
                observeOpening(next)
                return next
            }, notice: { [weak self] next in
                DispatchQueue.main.async {
                    guard let self, self.client === next, self.appearing else { return }
                    self.resetNotice.owed = true
                    self.render()
                }
            })
        }
        render()
        keysMayBeReady()
    }

    // Asking for needsInputModeSwitchKey before the host has connected the text document
    // crashes inside UIKit (iOS 27.0), so it is read once the keyboard is on screen.
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        keyboardView.showsBar = needsInputModeSwitchKey
        // A field can still hold marked text from before the keyboard last went away, when the
        // host had already disconnected; nothing here knows it, so it is committed as shown.
        if shownMarkedText == nil { textDocumentProxy.unmarkText() }
        shiftKey = ShiftKey()
        if language == "ja" { keyboardView.shift = .off }
        followCapitalization()
        followAppearance()
        view.setNeedsLayout()
        render()
        mark(.didAppear)
        onScreen = true
        if resetNotice.owed { render() }
        DispatchQueue.main.async { [weak self] in self?.prewarmEmojiIfReady() }
    }

    private func prewarmEmojiIfReady() {
        if EmojiCatalog.canPrewarm(keyboardVisible: onScreen, keysReady: keysAreUsable, decoderReady: client?.isReady ?? true) {
            EmojiPanelView.prewarm()
        }
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        onScreen = false
        resetNotice = LearningResetNotice()
        keysAreUsable = false
        keyboardView.cancelHolds()
        closeEmojiPanel()
        finishComposing()
        input.endAppearance()
        client?.saveLearning()
        appearing = false
        if let appearance {
            Self.recordStart(Self.timeline.ended(appearance))
        }
        appearance = nil
        opening.controller(isIn: nil)
    }

    override func textDidChange(_ textInput: UITextInput?) {
        super.textDidChange(textInput)
        guard !writingMarkedText else { return }
        followHost()
        followMovedText()
        followAppearance()
        updateReturnKey()
    }

    override func selectionDidChange(_ textInput: UITextInput?) {
        super.selectionDidChange(textInput)
        guard !writingMarkedText else { return }
        followHost()
        followMovedText()
    }

    /// The user moved the cursor or the app changed the text, so the field no longer holds the
    /// composition where the keyboard put it.
    private func followHost() {
        guard let shownMarkedText else { return }
        let field = ComposingField(before: textBeforeComposition, marked: shownMarkedText)
        if !field.isIntact(before: textDocumentProxy.documentContextBeforeInput, hasText: textDocumentProxy.hasText) {
            finishComposing()
        }
    }

    /// Leaves the composition in the field as it is shown, without asking the decoder, and drops
    /// a decoder commit still on its way.
    private func finishComposing() {
        input.finish(composer, shownText: shownMarkedText, record: { record, text in
            record.record(text, in: recorder)
        }, reset: {
            writeMark { textDocumentProxy.unmarkText() }
            shownMarkedText = nil
            // The old composer may still be waiting for a decoder reply.
            composer = makeComposer()
        })
    }

    override func viewWillLayoutSubviews() {
        super.viewWillLayoutSubviews()
        let width = view.bounds.width
        guard width > 0 else { return }
        let height = keyboardView.height(forWidth: width)
        if let heightConstraint {
            if heightConstraint.constant != height { heightConstraint.constant = height }
        } else {
            let constraint = view.heightAnchor.constraint(equalToConstant: height)
            constraint.priority = UILayoutPriority(999)
            constraint.isActive = true
            heightConstraint = constraint
        }
    }

    // MARK: Keys

    private func press(_ firing: KeyPress.Firing) {
        if resetNotice.dismiss() { render() }
        let onLetters = keyboardView.layerName == language
        let touch = input.observation(of: firing, bottom: keyboardView.bounds.maxY)
        input.press(firing.key.kind) { [weak self] in self?.apply(firing, touch: touch, onLetters: onLetters) }
    }

    private func apply(_ firing: KeyPress.Firing, touch: CompositionTouch.Observation?, onLetters: Bool) {
        let key = firing.key
        let point = firing.location.point
        let afterSpace = spaceTyped
        spaceTyped = key.kind == .space
        if language == "ja", key.kind != .shift { shiftKey.separatedTap() }
        switch key.kind {
        case .char:
            if let typed = Literal.typed(key.id, language: language, onLetters: onLetters) {
                input.typeJapanese(Tap(key: typed, x: point.x, y: point.y), onLetters: onLetters, into: composer)
            } else {
                insert(onLetters && shiftKey.state != .off ? key.id.uppercased() : key.id)
            }
        case .backspace:
            pressBackspace()
        case .space, .enter:
            if input.applyCompositionKey(firing, to: composer, enterEnabled: keyboardView.returnKey.enabled,
                                         japanese: language == "ja", observation: touch, insertSpace: insert) { break }
            if key.kind == .enter {
                pressCommitKey(.enter)
            } else if language == "en", afterSpace,
                      EnglishText.periodReplacesSpace(before: textDocumentProxy.documentContextBeforeInput ?? "") {
                textDocumentProxy.deleteBackward()
                insert(". ")
            } else {
                insert(language == "ja" ? "\u{3000}" : " ")
            }
        case .shift:
            let now = ProcessInfo.processInfo.systemUptime
            if language == "ja" { shiftKey.tapJapanese(at: now) } else { shiftKey.tap(at: now) }
            keyboardView.shift = shiftKey.state
        case .layer:
            keyboardView.layerName = language + (Self.layerSuffix[key.id] ?? "")
        case .globe:
            finishComposing()
            advanceToNextInputMode()
        case .inert:
            if key.opensEmoji {
                pressCommitKey(.emoji)
                collectEmojiDiagnostics = hasFullAccess
                samplePanelMemory(at: .appearance)
                keyboardView.showEmojiPanel(emojiPanel)
            }
        }
    }

    private func pressCommitKey(_ key: KeyboardCommitKey) {
        switch key.action(isComposing: composer.isComposing) {
        case .commit: commit()
        case .newline: insert("\n")
        case .none: break
        }
    }

    private func afterCommit(_ action: @escaping () -> Void) {
        if !input.enqueueIfCommitting(action) { action() }
    }

    private func cancelJapaneseOneShotShift() {
        guard language == "ja" else { return }
        input.clearJapaneseOneShotShift()
    }

    private func pressBackspace() {
        cancelJapaneseOneShotShift()
        spaceTyped = false
        erasingComposition = composer.isComposing
        if composer.isComposing, recorder?.blocksBackspace == true { return }
        recorder?.backspace(composing: composer.isComposing)
        erase()
    }

    private func erase() {
        input.erase(composer, before: { textDocumentProxy.documentContextBeforeInput }) {
            textDocumentProxy.deleteBackward()
            followCapitalization()
            updateReturnKey()
        }
    }

    /// A hold that began in the composition stops once it is empty, so it never runs on into
    /// text that was already committed.
    private func repeatBackspace() -> Bool {
        if committing { return true }
        if erasingComposition, !composer.isComposing { return false }
        if composer.isComposing, recorder?.blocksBackspace == true { return false }
        recorder?.backspace(composing: composer.isComposing)
        erase()
        return true
    }

    /// The space bar moves the cursor only outside a composition, where it is not the convert key.
    private func startCursorDrag() -> Bool {
        guard !composer.isComposing, !committing else { return false }
        cursorText = CursorText(before: textDocumentProxy.documentContextBeforeInput, after: textDocumentProxy.documentContextAfterInput)
        return true
    }

    /// Once the text read when the drag began runs out, as at a line break in many apps, the
    /// field is read again, and without text a step is one UTF-16 unit.
    private func moveCursor(_ direction: Int) {
        var offset = cursorText.offset(direction)
        if offset == nil {
            cursorText = CursorText(before: textDocumentProxy.documentContextBeforeInput, after: textDocumentProxy.documentContextAfterInput)
            offset = cursorText.offset(direction)
        }
        textDocumentProxy.adjustTextPosition(byCharacterOffset: offset ?? direction)
    }

    private func insert(_ text: String) {
        if composer.isComposing {
            commit { [weak self] in self?.insert(text) }
            return
        }
        textDocumentProxy.insertText(text)
        shiftKey.typed(letter: text.first?.isLetter == true)
        followCapitalization()
        updateReturnKey()
    }

    private func choose(_ index: Int, at point: CGPoint) {
        input.choose(index, from: composer, japanese: language == "ja") {
            keyboardView.playPressFeedback(at: point)
        }
    }

    private func commit(then action: (() -> Void)? = nil) {
        input.commit(composer, japanese: language == "ja", then: action)
    }

    /// insertText replaces the marked text in one step. Setting the text as marked and then
    /// unmarking it put a key pressed right after the commit in front of it (iOS 27).
    /// The composition counts as gone before the field reports the change, since keys after a
    /// front part go on composing and must not be taken for text the host moved.
    private func replaceMarkedText(with text: String) {
        shownMarkedText = nil
        textDocumentProxy.insertText(text)
    }

    /// The cursor moved or the app changed the text, so a tapped shift and a space typed before
    /// no longer apply.
    private func followMovedText() {
        spaceTyped = false
        shiftKey.forgetChoice()
        followCapitalization()
    }

    /// Only the English keyboard capitalizes as the field asks.
    private func followCapitalization() {
        guard language == "en" else { return }
        shiftKey.follow(capitalize: EnglishText.capitalizesNext(
            type: textDocumentProxy.autocapitalizationType?.rawValue ?? UITextAutocapitalizationType.sentences.rawValue,
            before: textDocumentProxy.documentContextBeforeInput,
            hasText: textDocumentProxy.hasText
        ))
        keyboardView.shift = shiftKey.state
    }

    /// Fields report the appearance in effect, so only dark tells something the trait does not:
    /// a field that wants a dark keyboard in light mode, as the built-in keyboard honours.
    private func followAppearance() {
        view.overrideUserInterfaceStyle = textDocumentProxy.keyboardAppearance == .dark ? .dark : .unspecified
    }

    // MARK: Rendering

    /// The keyboard's own edits bring no text change from iOS, so this runs after them too.
    private func updateReturnKey() {
        keyboardView.returnKey = ReturnKeyFace(
            type: textDocumentProxy.returnKeyType?.rawValue ?? 0,
            composing: composer.isComposing,
            emptyField: !textDocumentProxy.hasText,
            autoDisable: textDocumentProxy.enablesReturnKeyAutomatically ?? false
        )
    }

    /// A synchronous host callback during our own replacement must not abandon the composition.
    private func writeMark(_ write: () -> Void) {
        writingMarkedText = composer.liveConversion
        defer { writingMarkedText = false }
        write()
    }

    private func render() {
        keyboardView.latinRun = composer.endsInLatin
        if composer.isComposing {
            let text = composer.markedText
            if text != shownMarkedText {
                if shownMarkedText == nil { textBeforeComposition = textDocumentProxy.documentContextBeforeInput ?? "" }
                writeMark {
                    textDocumentProxy.setMarkedText(text, selectedRange: NSRange(location: text.utf16.count, length: 0))
                    shownMarkedText = text
                }
            }
        } else if shownMarkedText != nil {
            // Backspace removed the last key, so the field must drop what it still marks.
            writeMark {
                textDocumentProxy.setMarkedText("", selectedRange: NSRange(location: 0, length: 0))
                textDocumentProxy.unmarkText()
                shownMarkedText = nil
            }
        }
        updateReturnKey()
        keyboardView.showCandidates(
            composer.isComposing ? composer.choices : [],
            selected: composer.selected,
            message: resetNoticeText() ?? composer.error ?? (recorder?.failed == true ? "収集を記録できません。フルアクセスをオンにしてください" : nil)
        )
        // Marked once the strip has the decoder's candidates, and before the memory is read.
        if let appearance, firstKey.shown(keys: composer.keys, candidates: !composer.candidates.isEmpty),
           Self.timeline.mark(.firstCandidates, in: appearance) {
            Self.timeline.note(footprint: Self.footprint, at: .firstCandidates, in: appearance)
            Self.recordStart(Self.timeline.record(of: appearance))
        }
    }

    private func resetNoticeText(drawn: Bool = false) -> String? {
        let free = onScreen && keyboardView.showsCandidateStrip && !composer.isComposing && !input.committing
        let notice = resetNotice.update(ifFree: free, drawn: drawn)
        if notice.shownNow {
            UIAccessibility.post(notification: .announcement, argument: LearningResetNotice.text)
            client?.resetNoticeShown()
        }
        return notice.text
    }
}

private extension StartStep {
    init(_ step: LocalDecoder.OpenStep) {
        switch step {
        case .start: self = .decoderStart
        case .dictionary: self = .dictionary
        case .ngram: self = .ngram
        case .learning: self = .learning
        case .english: self = .english
        case .ready: self = .decoderReady
        }
    }
}
