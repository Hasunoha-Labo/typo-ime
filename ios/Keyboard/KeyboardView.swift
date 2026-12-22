import UIKit
import UIKit.UIGestureRecognizerSubclass

/// Draws one layer of the keyboard with the candidate strip on top, and reports presses with
/// the touch point in layout units.
final class KeyboardView: UIView {
    let layout: KeyboardLayout
    var layerName: String {
        didSet {
            guard layerName != oldValue else { return }
            presses.clear(keepingOrder: true)
            cancelHolds()
            refresh()
        }
    }
    var shift = ShiftKey.State.off { didSet { if shift != oldValue { refresh() } } }
    var latinRun = false { didSet { if latinRun != oldValue { refresh() } } }
    var showsBar = false { didSet { refresh() } }
    var returnKey = ReturnKeyFace.plain { didSet { if returnKey != oldValue { setNeedsDisplay() } } }
    var onPress: (KeyPress.Firing) -> Void = { _ in }
    var onCandidate: (Int, CGPoint) -> Void = { _, _ in }
    /// The list was opened, or the strip scrolled to its end: what the list adds is wanted.
    var onLookFurther: () -> Void = {}
    var onListOpen: (Bool) -> Void = { _ in }
    var onListInteraction: (Bool) -> Void = { _ in }
    /// Called while backspace is held; returning false ends the repeat for this hold.
    var onRepeat: (Key) -> Bool = { _ in false }
    /// Asked once the space bar is held long enough to move the cursor; false keeps it a space.
    var onCursorDrag: () -> Bool = { false }
    /// Moves the cursor one character, -1 to the left.
    var onCursorStep: (Int) -> Void = { _ in }
    var onDrawn: () -> Void = {}
    /// The arrow opened the candidate list.
    var onListOpened: () -> Void = {}

    private let presses = KeyPresses<ObjectIdentifier>()
    private var repeatTimer: Timer?
    private var repeatingTouch: ObjectIdentifier?
    private var cursorTimer: (touch: ObjectIdentifier, timer: Timer)?
    private var cursorDrag: (touch: ObjectIdentifier, drag: CursorDrag)?
    private let strip = CandidateStrip()
    private var emojiPanel: EmojiPanelView?
    private var list = CandidateList()
    private let popup = UILabel()
    // iOS plays it only when the keyboard has Full Access.
    private lazy var haptics = UIImpactFeedbackGenerator(style: .light, view: self)

    init(layout: KeyboardLayout, layer: String) {
        self.layout = layout
        self.layerName = layer
        super.init(frame: .zero)
        isMultipleTouchEnabled = true
        contentMode = .redraw
        // Clear, so the keyboard material of the UIInputView shows as it does behind the system bar.
        backgroundColor = .clear
        strip.onTouchDown = { [unowned self] in haptics.prepare() }
        strip.onSelect = { [unowned self] index, point in
            onCandidate(index, strip.convert(point, to: self))
        }
        strip.onToggle = { [unowned self] point in
            let wasOpen = list.isOpen
            list.toggle(candidates: strip.count)
            if list.isOpen != wasOpen {
                playPressFeedback(at: strip.convert(point, to: self))
            }
            followList()
            if list.isOpen {
                onLookFurther()
                onListOpened()
            }
        }
        strip.onReachEnd = { [unowned self] in onLookFurther() }
        strip.onInteraction = { [unowned self] active in onListInteraction(active) }
        addSubview(strip)
        popup.textAlignment = .center
        popup.backgroundColor = Palette.key
        popup.textColor = Palette.ink
        popup.layer.cornerRadius = 8
        popup.layer.masksToBounds = false
        popup.layer.shadowColor = UIColor.black.cgColor
        popup.layer.shadowOpacity = 0.32
        popup.layer.shadowRadius = 6
        popup.layer.shadowOffset = CGSize(width: 0, height: 2)
        popup.isHidden = true
        addSubview(popup)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    var keys: [Key] {
        (layout.layers[layerName] ?? []).filter { showsBar || !$0.isInBar }
    }

    private func metrics(width: CGFloat) -> KeyboardMetrics {
        KeyboardMetrics(
            layout: layout,
            width: width,
            compactHeight: traitCollection.verticalSizeClass == .compact,
            showsBar: showsBar
        )
    }

    func height(forWidth width: CGFloat) -> CGFloat { metrics(width: width).height }

    private var metrics: KeyboardMetrics { metrics(width: bounds.width) }

    func showCandidates(_ choices: [Composer.Choice], selected: Int, message: String?) {
        strip.show(choices, selected: selected, message: message, fontSize: metrics.textWidth * 0.046)
        list.show(candidates: choices.count)
        followList()
    }

    var showsCandidateStrip: Bool { !strip.isHidden }

    func observeStripMessageDrawing(_ observe: @escaping (String) -> Void) {
        strip.message.onDrawn = observe
    }

    @discardableResult
    func showEmojiPanel(_ panel: EmojiPanelView?) -> Bool {
        guard panel !== emojiPanel else { return false }
        emojiPanel?.releaseImages()
        emojiPanel?.removeFromSuperview()
        emojiPanel = panel
        strip.isHidden = panel != nil
        presses.clear()
        cancelHolds()
        if let panel {
            panel.prepareToShow()
            addSubview(panel)
        } else {
            strip.message.setNeedsDisplay()
        }
        setNeedsLayout()
        refresh()
        return true
    }

    /// The open list takes the place of the keys, so a key half pressed when it opened must not
    /// fire under it.
    private func followList() {
        guard strip.isOpen != list.isOpen else { return }
        strip.isOpen = list.isOpen
        onListOpen(list.isOpen)
        presses.clear()
        cancelHolds()
        setNeedsLayout()
        refresh()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let rowHeight = layout.strip * metrics.y
        // The globe and microphone this view draws stay below the open list.
        let barTop = keys.filter(\.isInBar).map { drawnRect($0.cap).minY }.min() ?? bounds.height
        emojiPanel?.frame = CGRect(x: 0, y: 0, width: bounds.width, height: barTop)
        strip.rowHeight = rowHeight
        strip.frame = CGRect(x: 0, y: 0, width: bounds.width, height: list.isOpen ? max(barTop, rowHeight) : rowHeight)
        updatePopup()
    }

    private func refresh() {
        setNeedsDisplay()
        updatePopup()
    }

    // MARK: Drawing

    override func draw(_ rect: CGRect) {
        let showsKeys = !list.isOpen && emojiPanel == nil
        if !showsKeys {
            // The host can skip an undrawn region before the keyboard gets its touch.
            UIGraphicsGetCurrentContext()?.clear(bounds)
        }
        let width = metrics.textWidth
        let pressed = Set(presses.values.filter { !$0.fired || $0.key.kind != .char }.map(\.key.id))
        for key in keys {
            let cap = drawnRect(key.cap)
            // While the cursor moves, the keys go blank like the built-in trackpad.
            if cursorDrag != nil {
                if !key.isInBar {
                    Palette.key.setFill()
                    UIBezierPath(roundedRect: cap, cornerRadius: width * 0.0155).fill()
                }
                continue
            }
            if !showsKeys, !key.isInBar { continue }
            let isPressed = pressed.contains(key.id)
            if !key.isInBar {
                let fill = isPressed && key.kind != .char ? Palette.keyDown : isProminent(key) ? Palette.accent : Palette.key
                fill.setFill()
                UIBezierPath(roundedRect: cap, cornerRadius: width * 0.0155).fill()
            }
            drawLabel(of: key, in: cap, ink: ink(for: key, pressed: isPressed))
        }
        onDrawn()
    }

    private func isProminent(_ key: Key) -> Bool {
        key.kind == .enter && returnKey.prominent && returnKey.enabled
    }

    private func ink(for key: Key, pressed: Bool) -> UIColor {
        if key.isInBar, pressed { return Palette.ink.withAlphaComponent(0.5) }
        if key.kind == .enter, !returnKey.enabled { return Palette.mark }
        return isProminent(key) && !pressed ? .white : Palette.ink
    }

    private func drawLabel(of key: Key, in cap: CGRect, ink: UIColor) {
        let width = metrics.textWidth
        if let symbol = symbolName(for: key) {
            let size = key.isInBar ? cap.height * 0.6 : width * 0.056
            let config = UIImage.SymbolConfiguration(pointSize: size, weight: .light)
            guard let image = UIImage(systemName: symbol, withConfiguration: config)?.withTintColor(ink)
            else { return }
            image.draw(at: CGPoint(x: cap.midX - image.size.width / 2, y: cap.midY - image.size.height / 2))
            return
        }
        let text = key.kind == .enter ? returnKey.text ?? key.label : letterLabel(key)
        if key.kind == .space {
            let font = UIFont.systemFont(ofSize: width * 0.032)
            let string = NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: Palette.mark])
            let size = string.size()
            string.draw(at: CGPoint(x: cap.maxX - width * 0.024 - size.width, y: cap.maxY - width * 0.009 - size.height))
            return
        }
        let fontSize = key.id == "symbols" ? width * 0.033 : text.count > 1 ? width * 0.038 : width * 0.059
        let string = NSAttributedString(
            string: text,
            attributes: [.font: UIFont.systemFont(ofSize: fontSize), .foregroundColor: ink]
        )
        let size = string.size()
        string.draw(at: CGPoint(x: cap.midX - size.width / 2, y: cap.midY - size.height / 2))
    }

    /// The cap as iOS draws it: edges on device pixels, and never below the view.
    private func drawnRect(_ rect: UnitRect) -> CGRect {
        let pixel = max(traitCollection.displayScale, 1)
        let metrics = metrics
        let frame = rect.scaled(x: metrics.x, y: metrics.y)
        let left = (frame.minX * pixel).rounded() / pixel
        let top = (frame.minY * pixel).rounded() / pixel
        let right = (frame.maxX * pixel).rounded() / pixel
        let bottom = min((frame.maxY * pixel).rounded() / pixel, bounds.maxY)
        return CGRect(x: left, y: top, width: right - left, height: bottom - top)
    }

    private func letterLabel(_ key: Key) -> String {
        guard key.kind == .char, layerName == "ja" || layerName == "en" else { return key.label }
        if layerName == "ja", latinRun, key.id == "-" { return "-" }
        return shift == .off ? key.label : key.label.uppercased()
    }

    private func symbolName(for key: Key) -> String? {
        switch key.kind {
        case .shift:
            switch shift {
            case .off: "shift"
            case .on: "shift.fill"
            case .locked: "capslock.fill"
            }
        case .backspace: "delete.left"
        case .enter: returnKey.symbol
        case .globe: "globe"
        default: key.opensEmoji ? "face.smiling" : key.id == "mic" ? "mic" : nil
        }
    }

    /// The enlarged letter above a held character key, as the iPhone shows it.
    private func updatePopup() {
        guard let press = presses.last, !press.fired, press.key.kind == .char else {
            popup.isHidden = true
            return
        }
        let cap = drawnRect(press.key.cap)
        let size = CGSize(width: cap.width * 1.5, height: cap.height * 1.25)
        popup.frame = CGRect(
            x: cap.midX - size.width / 2,
            y: cap.maxY - cap.height * 0.7 - size.height,
            width: size.width,
            height: size.height
        )
        popup.text = letterLabel(press.key)
        popup.font = .systemFont(ofSize: metrics.textWidth * 0.084)
        popup.isHidden = false
        bringSubviewToFront(popup)
    }

    // MARK: Touches

    private func location(of touch: UITouch) -> KeyPress.Location {
        let point = touch.location(in: self)
        let metrics = metrics
        return KeyPress.Location(point: CGPoint(x: point.x / metrics.x, y: point.y / metrics.y), scaleY: metrics.y)
    }

    private func key(at point: CGPoint) -> Key? {
        keys.first { $0.hit.contains(point) && (emojiPanel == nil || $0.isInBar) }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        for touch in touches { began(ObjectIdentifier(touch), at: location(of: touch)) }
        refresh()
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        for touch in touches { moved(ObjectIdentifier(touch), to: location(of: touch)) }
        refresh()
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        for touch in touches { ended(ObjectIdentifier(touch), at: location(of: touch)) }
        refresh()
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        for touch in touches { cancelled(ObjectIdentifier(touch)) }
        refresh()
    }

    func began(_ id: ObjectIdentifier, at location: KeyPress.Location) {
        guard cursorDrag == nil, let key = key(at: location.point), !list.isOpen || key.isInBar else { return }
        beginPress(id, key: key, at: location)
    }

    func playPressFeedback(at point: CGPoint) {
        UIDevice.current.playInputClick()
        haptics.impactOccurred(at: point)
        haptics.prepare()
    }

    private func beginPress(_ id: ObjectIdentifier, key: Key, at location: KeyPress.Location) {
        let point = location.point
        playPressFeedback(at: CGPoint(x: point.x * metrics.x, y: point.y * metrics.y))
        presses.begin(id, key: key, at: location, fire: { onPress($0) }) {
            if key.kind == .space { waitForCursorDrag(by: id) }
            if key.kind == .backspace { startRepeating(key, for: id) }
        }
    }

    func moved(_ id: ObjectIdentifier, to location: KeyPress.Location) {
        let point = location.point
        if var cursor = cursorDrag, cursor.touch == id {
            let steps = cursor.drag.steps(to: point.x * metrics.x)
            cursorDrag = cursor
            for _ in 0..<abs(steps) { onCursorStep(steps.signum()) }
            return
        }
        presses.move(id, to: location, hit: key(at:))
    }

    func ended(_ id: ObjectIdentifier, at location: KeyPress.Location) {
        presses.end(id, at: location, hit: key(at:), endHold: { endHold(of: id) }, fire: { onPress($0) })
    }

    func cancelled(_ id: ObjectIdentifier) {
        presses.cancel(id)
        endHold(of: id)
    }

    func connectPanelBackspace(_ button: UIButton) {
        button.addAction(UIAction { [weak self, weak button] _ in
            if let button { self?.beginPanelBackspace(button) }
        }, for: .touchDown)
        button.addAction(UIAction { [weak self, weak button] _ in
            guard let self, let button else { return }
            let id = ObjectIdentifier(button)
            // VoiceOver can activate the button without a preceding touch-down.
            if presses[id] == nil { beginPanelBackspace(button) }
            cancelled(id)
        }, for: .touchUpInside)
        button.addAction(UIAction { [weak self, weak button] _ in
            if let button { self?.cancelled(ObjectIdentifier(button)) }
        }, for: [.touchUpOutside, .touchCancel])
    }

    private func beginPanelBackspace(_ button: UIButton) {
        guard let emojiPanel, button.isDescendant(of: emojiPanel),
              let key = keys.first(where: { $0.kind == .backspace }) else { return }
        let center = button.convert(CGPoint(x: button.bounds.midX, y: button.bounds.midY), to: self)
        let metrics = metrics
        let point = CGPoint(x: center.x / metrics.x, y: center.y / metrics.y)
        beginPress(ObjectIdentifier(button), key: key, at: .init(point: point, scaleY: metrics.y))
    }

    // MARK: Repeat

    /// Timing of the built-in keyboard's delete: a pause, then about ten a second.
    private func startRepeating(_ key: Key, for id: ObjectIdentifier) {
        stopRepeating()
        repeatingTouch = id
        repeatTimer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.repeatingTouch == id else { return }
                self.repeatTimer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in
                    MainActor.assumeIsolated {
                        guard let self else { return }
                        if self.onRepeat(key) {
                            UIDevice.current.playInputClick()
                        } else {
                            self.stopRepeating()
                        }
                    }
                }
            }
        }
    }

    private func stopRepeating() {
        repeatTimer?.invalidate()
        repeatTimer = nil
        repeatingTouch = nil
    }

    // MARK: Cursor

    /// A space held as long as a long press turns the keyboard into a trackpad for the cursor.
    private func waitForCursorDrag(by id: ObjectIdentifier) {
        cursorTimer?.timer.invalidate()
        let timer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, var press = self.presses[id], !press.fired, press.key.kind == .space,
                      self.onCursorDrag() else { return }
                press.fired = true
                self.presses[id] = press
                self.cursorDrag = (id, CursorDrag(x: press.location.point.x * self.metrics.x))
                self.haptics.impactOccurred()
                self.refresh()
            }
        }
        cursorTimer = (id, timer)
    }

    private func endHold(of id: ObjectIdentifier) {
        if id == repeatingTouch { stopRepeating() }
        if cursorTimer?.touch == id {
            cursorTimer?.timer.invalidate()
            cursorTimer = nil
        }
        if cursorDrag?.touch == id { cursorDrag = nil }
    }

    /// Ends a held backspace or a cursor drag, as when the keyboard goes away.
    func cancelHolds() {
        stopRepeating()
        cursorTimer?.timer.invalidate()
        cursorTimer = nil
        cursorDrag = nil
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil {
            cancelHolds()
        } else {
            haptics.prepare()
        }
    }
}

private final class CandidateScrollView: UIScrollView {
    override func touchesShouldCancel(in view: UIView) -> Bool {
        alwaysBounceVertical || super.touchesShouldCancel(in: view)
    }
}

/// The scroll view's pan starts after the finger has already been on a candidate.
private final class ListTouches: UIGestureRecognizer {
    var onChange: () -> Void = {}
    private var contacts: Set<UITouch> = []
    var isTouching: Bool { !contacts.isEmpty }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        contacts.formUnion(touches)
        onChange()
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
        contacts.subtract(touches)
        if !isTouching { state = .failed }
        onChange()
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) {
        touchesEnded(touches, with: event)
    }

    override func canBePrevented(by preventingGestureRecognizer: UIGestureRecognizer) -> Bool { false }

    override func reset() {
        contacts.removeAll()
        onChange()
    }
}

fileprivate final class StripMessage: UILabel {
    var onDrawn: ((String) -> Void)?

    override func drawText(in rect: CGRect) {
        super.drawText(in: rect)
        if let text, window != nil, !rect.isEmpty { onDrawn?(text) }
    }
}

/// The strip of candidates above the keys. Tapping one commits it. The arrow at its end opens it
/// into a list over the keys, as on the built-in Japanese keyboard.
final class CandidateStrip: UIView, UIScrollViewDelegate {
    var onSelect: (Int, CGPoint) -> Void = { _, _ in }
    var onToggle: (CGPoint) -> Void = { _ in }
    var onTouchDown: () -> Void = {}
    var onReachEnd: () -> Void = {}
    var onInteraction: (Bool) -> Void = { _ in }
    var isOpen = false {
        didSet {
            guard isOpen != oldValue else { return }
            scroll.alwaysBounceHorizontal = !isOpen
            scroll.alwaysBounceVertical = isOpen
            touches.isEnabled = isOpen
            let controls: UIView = isOpen ? scroll : self
            controls.addSubview(divider)
            controls.addSubview(toggle)
            toggle.configuration?.image = Self.arrow(open: isOpen)
            toggle.accessibilityLabel = isOpen ? "候補を閉じる" : "候補をすべて表示"
            scroll.contentOffset = .zero
            revealed = nil
            setNeedsLayout()
        }
    }

    /// The strip's own height, which each row of the open list keeps.
    var rowHeight: CGFloat = 0 { didSet { if rowHeight != oldValue { setNeedsLayout() } } }
    var count: Int { content?.texts.count ?? 0 }
    private let scroll = CandidateScrollView()
    private let touches = ListTouches()
    private var isInteracting: Bool {
        isOpen && (touches.isTouching || scroll.isTracking || scroll.isDragging || scroll.isDecelerating)
    }
    /// Candidates are placed by frame: a stack view squeezes buttons whose titles could wrap
    /// down to nothing when fitted, and their titles then draw over each other.
    private let row = UIView()
    private let candidateClip = CAShapeLayer()
    /// The lines between the rows of the open list.
    private let rules = UIView()
    fileprivate let message = StripMessage()
    private let toggle = UIButton(configuration: .plain())
    private let divider = UIView()
    private static let toggleWidth: CGFloat = 44

    private struct Content: Equatable {
        let texts: [String]
        let message: String?
        let fontSize: CGFloat
    }

    private var content: Content?
    private var buttons: [UIButton] = []
    /// Each button's width, measured once, since measuring every button on each layout of a list
    /// of hundreds takes milliseconds.
    private var widths: [CGFloat] = []
    /// A message such as a failed decode, after the candidates.
    private var note: (label: UILabel, width: CGFloat)?
    private var enabled: [Bool] = []
    private var selected = -1
    /// The candidate last scrolled into view, so a layout for another reason, such as more
    /// buttons arriving, does not pull a list the user scrolled back to it.
    private var revealed: Int?
    /// Counts each change of the texts, so buttons still being added for older ones stop.
    private var generation = 0
    /// Buttons made per turn of the main loop, a few milliseconds' work: making hundreds at once
    /// held up the keys for tens of milliseconds when the list's candidates arrived.
    private static let batch = 16

    override init(frame: CGRect) {
        super.init(frame: frame)
        scroll.showsHorizontalScrollIndicator = false
        scroll.alwaysBounceHorizontal = true
        scroll.delegate = self
        touches.isEnabled = false
        touches.delaysTouchesEnded = false
        touches.onChange = { [weak self] in
            guard let self, isOpen else { return }
            if touches.isTouching { onInteraction(true) }
            else { finishInteraction() }
        }
        scroll.addGestureRecognizer(touches)
        // At the top of a keyboard iOS gives the scroll view an edge effect as tall as the strip,
        // which blurs every candidate.
        for edge in [scroll.topEdgeEffect, scroll.leftEdgeEffect, scroll.bottomEdgeEffect, scroll.rightEdgeEffect] {
            edge.isHidden = true
        }
        addSubview(scroll)
        scroll.addSubview(rules)
        scroll.addSubview(row)
        candidateClip.fillRule = .evenOdd
        message.textColor = Palette.mark
        message.textAlignment = .center
        message.adjustsFontSizeToFitWidth = true
        addSubview(message)
        divider.backgroundColor = Palette.mark
        addSubview(divider)
        toggle.configuration?.image = Self.arrow(open: false)
        toggle.tintColor = Palette.ink
        toggle.accessibilityLabel = "候補をすべて表示"
        prepareOnTouchDown(toggle)
        toggle.addAction(UIAction { [unowned self] _ in
            onToggle(center(of: toggle))
        }, for: .touchUpInside)
        addSubview(toggle)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    private static func arrow(open: Bool) -> UIImage? {
        UIImage(systemName: open ? "chevron.up" : "chevron.down", withConfiguration: UIImage.SymbolConfiguration(weight: .medium))
    }

    private func prepareOnTouchDown(_ button: UIButton) {
        button.addAction(UIAction { [weak self] _ in self?.onTouchDown() }, for: .touchDown)
    }

    private func center(of button: UIButton) -> CGPoint {
        convert(CGPoint(x: button.bounds.midX, y: button.bounds.midY), from: button)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let height = rowHeight > 0 ? rowHeight : bounds.height
        let hasToggle = !buttons.isEmpty
        toggle.isHidden = !hasToggle
        divider.isHidden = !hasToggle
        let toggleWidth = hasToggle ? Self.toggleWidth : 0
        let rowHeight = isOpen ? CandidateList.openRowHeight(height: bounds.height, near: height) : height
        toggle.frame = CGRect(x: bounds.width - toggleWidth, y: 0, width: toggleWidth, height: rowHeight)
        let pixel = 1 / max(traitCollection.displayScale, 1)
        divider.frame = CGRect(x: toggle.frame.minX, y: rowHeight * 0.25, width: pixel, height: rowHeight * 0.5)
        message.frame = CGRect(x: 16, y: 0, width: bounds.width - 32, height: rowHeight)
        let items: [UIView] = buttons + (note.map { [$0.label] } ?? [])
        let widths = widths + (note.map { [$0.width] } ?? [])
        if isOpen {
            scroll.frame = bounds
            let margin: CGFloat = 8
            let width = scroll.bounds.width - 2 * margin
            let frames = CandidateList.layout(
                widths: widths,
                width: width,
                firstRowWidth: toggle.frame.minX - margin,
                rowHeight: rowHeight,
                // A column holds a word of two kanji with its button's insets.
                columns: max(Int(width / ((content?.fontSize ?? 17) * 2 + 24)), 1)
            ) { index, width in
                let text = items[index].sizeThatFits(CGSize(width: width - 4, height: .greatestFiniteMagnitude))
                return Int(((text.height + 8) / rowHeight).rounded(.up))
            }
            for (item, frame) in zip(items, frames) {
                item.frame = frame.insetBy(dx: 2, dy: 4)
            }
            row.frame = CGRect(x: margin, y: 0, width: width, height: frames.map(\.maxY).max() ?? 0)
            rules.frame = row.frame
            let lines = Set(frames.map(\.minY)).filter { $0 > 0 }.sorted()
            while rules.subviews.count > lines.count { rules.subviews.last?.removeFromSuperview() }
            while rules.subviews.count < lines.count {
                let rule = UIView()
                rule.backgroundColor = Palette.mark
                rules.addSubview(rule)
            }
            for (rule, y) in zip(rules.subviews, lines) {
                rule.frame = CGRect(x: 0, y: y, width: rules.bounds.width, height: pixel)
            }
            rules.isHidden = false
        } else {
            scroll.frame = CGRect(x: 8, y: 4, width: bounds.width - 16 - toggleWidth, height: height - 8)
            let frames = CandidateList.stripFrames(widths: widths.map { $0 - CandidateList.stripSpacing },
                                                   height: scroll.bounds.height)
            for (item, frame) in zip(items, frames) { item.frame = frame }
            row.frame = CGRect(x: 0, y: 0, width: frames.last?.maxX ?? 0, height: scroll.bounds.height)
            rules.isHidden = true
        }
        row.layer.mask = isOpen && hasToggle ? candidateClip : nil
        scroll.contentSize = CGSize(width: isOpen ? scroll.bounds.width : row.frame.width, height: row.frame.height)
        if isOpen { pinListControls() }
        if !isInteracting, selected != revealed, buttons.indices.contains(selected) {
            let frame = row.convert(buttons[selected].frame, to: scroll)
            scroll.scrollRectToVisible(isOpen ? frame.insetBy(dx: 0, dy: -4) : frame.insetBy(dx: -8, dy: 0), animated: false)
            revealed = selected
        } else if selected < 0 {
            revealed = selected
        }
    }

    private func pinListControls() {
        toggle.frame.origin.y = scroll.contentOffset.y
        divider.frame.origin.y = toggle.frame.minY + toggle.bounds.height * 0.25
        guard row.layer.mask != nil else { return }
        let viewport = row.convert(scroll.bounds, from: scroll)
        let closeButton = row.convert(toggle.frame, from: scroll)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        candidateClip.frame = viewport
        candidateClip.path = CandidateList.candidateClip(viewport: viewport, closeButton: closeButton)
        CATransaction.commit()
    }

    private func finishInteraction() {
        // The button's touch-up still has to pick from the list it was touched on.
        DispatchQueue.main.async { [weak self] in
            guard let self, isOpen, !isInteracting else { return }
            onInteraction(false)
            setNeedsLayout()
        }
    }

    func scrollViewDidEndDragging(_ scrollView: UIScrollView, willDecelerate decelerate: Bool) {
        if isOpen, !decelerate { finishInteraction() }
    }

    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
        if isOpen { finishInteraction() }
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        if isOpen { pinListControls() }
        let end = isOpen
            ? scrollView.contentOffset.y + scrollView.bounds.height >= scrollView.contentSize.height - rowHeight
            : scrollView.contentOffset.x + scrollView.bounds.width >= scrollView.contentSize.width - scrollView.bounds.width / 2
        if end, scrollView.isTracking || scrollView.isDecelerating { onReachEnd() }
    }

    /// Makes buttons only for texts that change, so a render for another reason neither drops a
    /// touch on a candidate nor scrolls the strip back, and those the list adds after the shown
    /// ones join them a batch at a time, leaving the shown ones in place.
    func show(_ choices: [Composer.Choice], selected: Int, message text: String?, fontSize: CGFloat) {
        let texts = choices.map(\.text)
        let new = Content(texts: texts, message: text, fontSize: fontSize)
        enabled = choices.map(\.enabled)
        self.selected = selected
        if new != content {
            let old = content
            content = new
            generation += 1
            let same = old.map { $0.message == text && $0.fontSize == fontSize } ?? false
            let kept = same ? CandidateList.kept(built: old?.texts.prefix(buttons.count) ?? [], for: texts) : 0
            if kept == 0 { clear(message: text, showing: !texts.isEmpty, fontSize: fontSize) }
            message.text = texts.isEmpty ? text : nil
            message.font = .systemFont(ofSize: fontSize * 0.75)
            // Candidates the list adds come after those already shown; a strip or list scrolled
            // to them must not jump back to the start when they arrive.
            if old?.texts.first != texts.first {
                scroll.contentOffset = .zero
                revealed = nil
            }
            addButtons()
        }
        for (index, button) in buttons.enumerated() { style(button, at: index) }
        setNeedsLayout()
    }

    private func clear(message text: String?, showing candidates: Bool, fontSize: CGFloat) {
        buttons.forEach { $0.removeFromSuperview() }
        buttons = []
        widths = []
        note?.label.removeFromSuperview()
        note = nil
        // With candidates on screen, a message such as a failed decode goes after them.
        if let text, candidates {
            let label = UILabel()
            label.text = text
            label.textColor = Palette.mark
            label.font = .systemFont(ofSize: fontSize * 0.75)
            row.addSubview(label)
            note = (label, label.intrinsicContentSize.width + 4)
        }
    }

    private func addButtons() {
        guard let content, buttons.count < content.texts.count else { return }
        let end = min(buttons.count + Self.batch, content.texts.count)
        for index in buttons.count..<end {
            var config = UIButton.Configuration.plain()
            config.attributedTitle = AttributedString(
                content.texts[index],
                attributes: AttributeContainer([.font: UIFont.systemFont(ofSize: content.fontSize), .foregroundColor: Palette.ink])
            )
            config.contentInsets = NSDirectionalEdgeInsets(top: 0, leading: CandidateList.titleInset, bottom: 0, trailing: CandidateList.titleInset)
            config.background.cornerRadius = 8
            let button = UIButton(configuration: config)
            prepareOnTouchDown(button)
            button.addAction(UIAction { [weak self, weak button] _ in
                guard let self, let button, buttons.indices.contains(index), buttons[index] === button else { return }
                onSelect(index, center(of: button))
            }, for: .touchUpInside)
            row.addSubview(button)
            buttons.append(button)
            widths.append(button.intrinsicContentSize.width + 4)
            style(button, at: index)
        }
        setNeedsLayout()
        guard end < content.texts.count else { return }
        let generation = generation
        // On the run loop rather than the main queue, which runs a block queued from a block in
        // the same pass, so the batches ran back to back with no touch handled between them.
        RunLoop.main.perform(inModes: [.common]) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.generation == generation else { return }
                self.addButtons()
            }
        }
        CFRunLoopWakeUp(CFRunLoopGetMain())
    }

    private func style(_ button: UIButton, at index: Int) {
        button.isEnabled = enabled.indices.contains(index) && enabled[index]
        button.configuration?.background.backgroundColor = index == selected ? Palette.key : .clear
    }
}

enum Palette {
    private static func color(_ light: UInt32, _ dark: UInt32) -> UIColor {
        UIColor { traits in
            let hex = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(
                red: CGFloat((hex >> 16) & 0xff) / 255,
                green: CGFloat((hex >> 8) & 0xff) / 255,
                blue: CGFloat(hex & 0xff) / 255,
                alpha: 1
            )
        }
    }

    static let key = color(0xffffff, 0x6a6a6e)
    static let keyDown = color(0xb8bcc4, 0x98989d)
    static let mark = color(0xa9a9ae, 0xc7c7cc)
    static let ink = color(0x000000, 0xffffff)
    /// The built-in return key's blue, which is not UIKit's systemBlue on iOS 27.
    static let accent = color(0x007aff, 0x0a84ff)
}
