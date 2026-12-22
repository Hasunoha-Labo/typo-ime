import SwiftUI
import UIKit

/// Shows the prompts one at a time and saves how each was typed. While a prompt is on screen and
/// the app is in front, it keeps a live session in the App Group, which is the only time Typo 日本語
/// logs anything.
@MainActor
final class CollectionModel: ObservableObject {
    @Published private(set) var prompt: Prompt?
    @Published var keyboard: TrialKeyboard { didSet { changedSetup("collect.keyboard", keyboard.rawValue) } }
    @Published var grip: Grip { didSet { changedSetup("collect.grip", grip.rawValue) } }
    @Published var mode: TrialMode { didSet { changedSetup("collect.mode", mode.rawValue) } }
    @Published var rerank: Bool { didSet { changedRerank() } }
    /// Published only when it flips, so a keystroke does not redraw the screen.
    @Published private(set) var canSave = false
    @Published private(set) var saved: [TrialRecord]
    @Published private(set) var notice: String?
    /// Bumped to empty the text view.
    @Published private(set) var clearCount = 0
    @Published private(set) var rewards: RewardBook
    @Published private(set) var celebration: Celebration?

    let prompts: [Prompt]
    let store = TrialStore(url: URL.documentsDirectory.appending(path: "trials.jsonl"))
    /// Outside Documents, so the export leaves it out and clearing the trials keeps it.
    private let rewardStore = RewardStore(url: URL.applicationSupportDirectory.appending(path: "rewards.json"))
    private var field = FieldLog()
    private var composing = false
    private let files = Bundle.main.bundleIdentifier.flatMap(AppGroup.files(appBundleID:))
    private var session: CollectionSession?
    private var timer: Timer?
    private var generator = SystemRandomNumberGenerator()
    private let defaults = UserDefaults.standard
    private let keyboardDefaults = Bundle.main.bundleIdentifier.flatMap {
        UserDefaults(suiteName: AppGroup.identifier(appBundleID: $0))
    }

    init() {
        prompts = Bundle.main.url(forResource: "prompts", withExtension: "tsv")
            .flatMap { try? String(contentsOf: $0, encoding: .utf8) }
            .map(Prompt.parse(tsv:)) ?? []
        keyboard = defaults.string(forKey: "collect.keyboard").flatMap(TrialKeyboard.init(rawValue:)) ?? .typo
        grip = defaults.string(forKey: "collect.grip").flatMap(Grip.init(rawValue:)) ?? .twoThumbs
        mode = defaults.string(forKey: "collect.mode").flatMap(TrialMode.init(rawValue:)) ?? .fix
        rerank = keyboardDefaults?.bool(forKey: "rerank") ?? false
        saved = store.records()
        rewards = rewardStore.load()
        prompt = next(skipping: nil)
    }

    private var liveConversion: Bool { keyboardDefaults?.bool(forKey: AppGroup.liveConversionKey) ?? false }

    /// Prompts saved with the keyboard and settings chosen now.
    var savedPrompts: Set<String> {
        Set(saved.filter { $0.keyboard == keyboard && $0.grip == grip && $0.mode == mode && $0.rerank == rerank && $0.liveConversion == liveConversion }.map(\.promptID))
    }

    /// Starts the prompt over, since what was typed under the session that ended no longer
    /// reaches the record.
    func activate() {
        guard timer == nil else { return }
        show(prompt)
        openSession()
        timer = Timer.scheduledTimer(withTimeInterval: CollectionSession.lifetime / 2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.extendSession() }
        }
    }

    func deactivate() {
        timer?.invalidate()
        timer = nil
        files?.removeSession()
    }

    func fieldChanged(to text: String, composing: Bool) {
        field.change(to: text, at: Date())
        self.composing = composing
        updateCanSave()
    }

    func endCelebration(_ id: Celebration.ID) {
        if celebration?.id == id { celebration = nil }
    }

    func save() {
        guard canSave, let prompt else { return }
        let log = session.flatMap { files?.readLog($0.id) }
        let record = TrialRecord(
            id: UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased(), at: Date(),
            prompt: prompt, grip: grip, keyboard: keyboard, mode: mode, rerank: rerank, liveConversion: liveConversion, field: field, log: log, client: .current
        )
        do {
            try store.append(record)
        } catch {
            notice = "保存できませんでした: \(error.localizedDescription)"
            return
        }
        saved.append(record)
        let reward = rewards.save(
            on: RewardBook.day(of: Date()), saved: savedPrompts.count, of: prompts.count,
            sticker: Sticker.draw(using: &generator)
        )
        try? rewardStore.save(rewards)
        celebration = Celebration(reward: reward)
        let logged = !(log?.compositions.isEmpty ?? true)
        notice = switch (keyboard == .typo, logged) {
        case (true, false): "Typo 日本語の記録が届いていません。使ったキーボードと、そのフルアクセスを確かめてください。"
        case (false, true): "Typo 日本語の記録があります。選んだキーボードを確かめてください。"
        default: nil
        }
        show(next(skipping: nil))
    }

    func skip() {
        notice = nil
        show(next(skipping: prompt))
    }

    func retry() {
        notice = nil
        show(prompt)
    }

    func removeAll() {
        try? store.removeAll()
        saved = []
        notice = nil
        show(next(skipping: nil))
    }

    private func changedSetup(_ key: String, _ value: String) {
        defaults.set(value, forKey: key)
        notice = nil
        show(next(skipping: nil))
    }

    private func changedRerank() {
        keyboardDefaults?.set(rerank, forKey: "rerank")
        notice = nil
        show(next(skipping: nil))
    }

    private func next(skipping current: Prompt?) -> Prompt? {
        let saved = savedPrompts
        if let current, let other = Prompt.next(in: prompts, saved: saved.union([current.id]), using: &generator) {
            return other
        }
        return Prompt.next(in: prompts, saved: saved, using: &generator)
    }

    /// A prompt shown again or anew starts a new session, so nothing typed before reaches it.
    private func show(_ prompt: Prompt?) {
        if let session { files?.removeLog(session.id) }
        self.prompt = prompt
        field = FieldLog()
        composing = false
        updateCanSave()
        clearCount += 1
        if timer != nil { openSession() }
    }

    private func updateCanSave() {
        let can = !field.text.isEmpty && !composing && prompt != nil
        if can != canSave { canSave = can }
    }

    private func openSession() {
        guard let prompt else {
            files?.removeSession()
            session = nil
            return
        }
        write(CollectionSession(
            id: UUID().uuidString, promptID: prompt.id, expires: Date() + CollectionSession.lifetime,
            blocksBackspace: mode == .noFix
        ))
    }

    private func extendSession() {
        guard let old = session else { return }
        write(old.renewed(at: Date()))
    }

    private func write(_ session: CollectionSession) {
        self.session = session
        try? files?.write(session)
    }
}

extension TrialRecord.Client {
    static var current: Self {
        var info = utsname()
        uname(&info)
        let machine = withUnsafeBytes(of: &info.machine) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
        let version = ProcessInfo.processInfo.operatingSystemVersion
        return Self(
            model: ProcessInfo.processInfo.environment["SIMULATOR_MODEL_IDENTIFIER"] ?? machine,
            system: "\(version.majorVersion).\(version.minorVersion).\(version.patchVersion)",
            build: Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? ""
        )
    }
}

struct CollectionView: View {
    @StateObject private var model = CollectionModel()
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @AppStorage("collect.sound") private var sound = false
    @State private var pulse = TypingPulse()
    @State private var fanfare = Fanfare()
    @State private var confirmingRemoval = false
    @State private var showingBook = false

    private var today: Int { RewardBook.day(of: Date()) }

    var body: some View {
        ZStack {
            Backdrop(pulse: pulse)
            ScrollView {
                VStack(spacing: 14) {
                    hud
                    setup
                    if let notice = model.notice {
                        Label(notice, systemImage: "exclamationmark.triangle.fill")
                            .font(Arcade.font(.subheadline, .bold))
                            .foregroundStyle(Arcade.ink)
                            .padding(12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(RoundedRectangle(cornerRadius: 16).fill(Arcade.gold))
                    }
                    if let prompt = model.prompt {
                        promptCard(prompt)
                        typing
                    } else {
                        stageClear
                    }
                    records
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 24)
            }
            .scrollIndicators(.hidden)
            if let celebration = model.celebration {
                ConfettiLayer(reward: celebration.reward).id(celebration.id)
            }
        }
        .overlay(alignment: .top) {
            if let celebration = model.celebration {
                RewardBanner(reward: celebration.reward)
                    .id(celebration.id)
                    .padding(.top, 2)
                    .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .scale(scale: 0.6)).combined(with: .opacity))
            }
        }
        .animation(reduceMotion ? .easeInOut(duration: 0.25) : .spring(duration: 0.5, bounce: 0.4), value: model.celebration?.id)
        .animation(reduceMotion ? .easeInOut(duration: 0.25) : .spring(duration: 0.45, bounce: 0.25), value: model.prompt?.id)
        .task(id: model.celebration?.id) {
            guard let celebration = model.celebration else { return }
            fanfare.play(celebration.reward.peak, sound: sound)
            try? await Task.sleep(for: .seconds(celebration.reward.peak.seconds))
            model.endCelebration(celebration.id)
        }
        .navigationTitle("打鍵の収集")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(Arcade.ink, for: .navigationBar)
        .toolbarBackground(.visible, for: .navigationBar)
        .toolbarColorScheme(.dark, for: .navigationBar)
        .tint(Arcade.cyan)
        .sheet(isPresented: $showingBook) { StickerBook(book: model.rewards, today: today) }
        .onChange(of: model.clearCount) { pulse.clear() }
        .onAppear { if scenePhase == .active { model.activate() } }
        .onDisappear { model.deactivate() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { model.activate() } else { model.deactivate() }
        }
        .confirmationDialog("保存した \(model.saved.count) 件をすべて消しますか", isPresented: $confirmingRemoval, titleVisibility: .visible) {
            Button("すべて消す", role: .destructive, action: model.removeAll)
        } message: {
            Text("ずかんとレベルは残ります。")
        }
    }

    private var hud: some View {
        HStack(spacing: 10) {
            LevelMeter(level: model.rewards.level)
            Chip(icon: "flame.fill", text: "\(model.rewards.streak(on: today))", color: Arcade.orange)
                .accessibilityLabel("\(model.rewards.streak(on: today)) 日れんぞく")
            Button { showingBook = true } label: {
                Chip(icon: "square.grid.3x3.fill", text: "\(model.rewards.collected)/\(Sticker.all.count)", color: Arcade.cyan)
            }
            .accessibilityLabel("ずかん、\(Sticker.all.count) しゅるい中 \(model.rewards.collected)")
            Button { sound.toggle() } label: {
                Image(systemName: sound ? "speaker.wave.2.fill" : "speaker.slash.fill")
                    .font(Arcade.font(.subheadline))
                    .foregroundStyle(sound ? Arcade.lime : Arcade.dim)
                    .frame(width: 30, height: 30)
            }
            .accessibilityLabel(sound ? "効果音をオフにする" : "効果音をオンにする")
        }
        .padding(.top, 6)
    }

    private var setup: some View {
        ScrollView(.horizontal) {
            HStack(spacing: 8) {
                pill(model.keyboard.label) {
                    Picker("キーボード", selection: $model.keyboard) {
                        ForEach(TrialKeyboard.allCases, id: \.self) { Text($0.label) }
                    }
                }
                pill(model.grip.label) {
                    Picker("持ち方", selection: $model.grip) {
                        ForEach(Grip.allCases, id: \.self) { Text($0.label) }
                    }
                }
                pill(model.mode.label) {
                    Picker("打ち方", selection: $model.mode) {
                        ForEach(TrialMode.allCases, id: \.self) { Text($0.label) }
                    }
                }
                pill(model.rerank ? "リランク オン" : "リランク オフ") {
                    Picker("リランク", selection: $model.rerank) {
                        Text("オフ").tag(false)
                        Text("オン").tag(true)
                    }
                }
            }
        }
        .scrollIndicators(.hidden)
    }

    private func pill(_ text: String, @ViewBuilder menu: () -> some View) -> some View {
        Menu(content: menu) {
            HStack(spacing: 4) {
                Text(text)
                Image(systemName: "chevron.down").font(.caption2.bold())
            }
            .font(Arcade.font(.footnote, .heavy))
            .foregroundStyle(.white)
            .padding(.horizontal, 11)
            .padding(.vertical, 8)
            .background(Capsule().fill(Arcade.panel).overlay(Capsule().strokeBorder(Arcade.line)))
        }
    }

    private func promptCard(_ prompt: Prompt) -> some View {
        ZStack(alignment: .topTrailing) {
            VStack(alignment: .leading, spacing: 6) {
                Text(prompt.surface)
                    .font(Arcade.font(.title2, .heavy))
                    .foregroundStyle(.white)
                    .fixedSize(horizontal: false, vertical: true)
                Text(prompt.reading)
                    .font(Arcade.font(.callout, .bold))
                    .foregroundStyle(Arcade.dim)
            }
            .padding(.vertical, 16)
            .padding(.leading, 18)
            .padding(.trailing, 84)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 24)
                    .fill(LinearGradient(colors: [Arcade.violet.opacity(0.75), Arcade.pink.opacity(0.5)], startPoint: .topLeading, endPoint: .bottomTrailing))
                    .overlay(RoundedRectangle(cornerRadius: 24).strokeBorder(.white.opacity(0.25), lineWidth: 1.5))
                    .shadow(color: Arcade.violet.opacity(0.6), radius: 14)
            )
            .id(prompt.id)
            .transition(reduceMotion ? .opacity : .asymmetric(
                insertion: .move(edge: .trailing).combined(with: .scale(scale: 0.8)).combined(with: .opacity),
                removal: .move(edge: .leading).combined(with: .opacity)
            ))
            StageRing(saved: model.savedPrompts.count, total: model.prompts.count)
                .frame(width: 56, height: 56)
                .padding(12)
        }
    }

    private var typing: some View {
        VStack(spacing: 12) {
            CollectionField(
                clearCount: model.clearCount,
                onChange: { _, text, composing, caret in
                    model.fieldChanged(to: text, composing: composing)
                    pulse.beat(caret: caret, length: text.count)
                },
                onReturn: model.save
            )
            .frame(minHeight: 72)
            .overlay { Sparks(pulse: pulse) }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(FieldGlow(pulse: pulse))
            HStack(spacing: 10) {
                Button(action: model.save) {
                    HStack(spacing: 6) {
                        Text("保存して次へ")
                        Image(systemName: "arrow.right.circle.fill")
                    }
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(ChunkyButtonStyle(colors: [Arcade.pink, Arcade.orange]))
                .disabled(!model.canSave)
                Button("やり直す", action: model.retry)
                    .buttonStyle(ChunkyButtonStyle(colors: [Arcade.violet, Color(red: 0.36, green: 0.2, blue: 0.75)], compact: true))
                    .fixedSize()
                Button("飛ばす", action: model.skip)
                    .buttonStyle(ChunkyButtonStyle(colors: [Color(red: 0.2, green: 0.5, blue: 0.75), Color(red: 0.12, green: 0.32, blue: 0.6)], compact: true))
                    .fixedSize()
            }
            Text("確定してから改行キーか「保存して次へ」で保存します。")
                .font(Arcade.font(.caption, .bold))
                .foregroundStyle(Arcade.dim)
        }
    }

    private var stageClear: some View {
        VStack(spacing: 10) {
            Text("🏆").font(.system(size: 64))
            Text("STAGE CLEAR!").font(Arcade.font(.largeTitle)).foregroundStyle(Arcade.rainbow)
            Text("この組み合わせの \(model.prompts.count) 文をすべて保存しました。キーボード、持ち方、打ち方、リランクのどれかを変えると続けられます。")
                .font(Arcade.font(.subheadline, .bold))
                .foregroundStyle(.white)
                .multilineTextAlignment(.center)
        }
        .padding(24)
        .frame(maxWidth: .infinity)
        .background(RoundedRectangle(cornerRadius: 24).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 24).strokeBorder(Arcade.rainbow, lineWidth: 2.5)))
    }

    private var records: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("保存した記録").font(Arcade.font(.headline))
                Spacer()
                Text("\(model.saved.count) 件").font(Arcade.font(.headline)).contentTransition(.numericText())
            }
            HStack(spacing: 10) {
                ShareLink(item: model.store.url) {
                    Label("書き出す", systemImage: "square.and.arrow.up").frame(maxWidth: .infinity)
                }
                .buttonStyle(ChunkyButtonStyle(colors: [Arcade.cyan.opacity(0.9), Color(red: 0.1, green: 0.55, blue: 0.75)]))
                .disabled(model.saved.isEmpty)
                Button(role: .destructive) { confirmingRemoval = true } label: {
                    Label("すべて消す", systemImage: "trash").frame(maxWidth: .infinity)
                }
                .buttonStyle(ChunkyButtonStyle(colors: [Color(red: 0.75, green: 0.2, blue: 0.3), Color(red: 0.55, green: 0.12, blue: 0.22)]))
                .disabled(model.saved.isEmpty)
            }
            Toggle(isOn: $sound) {
                Label("効果音", systemImage: "speaker.wave.2.fill").font(Arcade.font(.subheadline, .bold))
            }
            .tint(Arcade.lime)
            DisclosureGroup {
                VStack(alignment: .leading, spacing: 10) {
                    Text("Typo 日本語で打つと、この画面に文が出ている間だけ、キーを押した位置と時刻、バックスペースの回数、確定した文字を記録します。ほかのアプリでの入力は記録しません。Typo 日本語の記録にはフルアクセスが必要です。")
                    Text("ほかのキーボードでは、この欄に入った文、打ち始めから終わりまでの時間、文字が消えた回数だけを記録します。")
                    Text("「直さずに打つ」では、打ち間違えても直さずに確定します。Typo 日本語では入力中のバックスペースが効かなくなります。")
                    Text("レベル、ずかん、れんぞく日数は、保存した文の数と日付だけで決まります。打つ速さ、消した回数、文が合っているかどうかには関係しません。ステッカーはくじ引きです。")
                    Text("記録はこの iPhone の中にだけ残り、「書き出す」で共有するまでどこにも送りません。ファイル App の「この iPhone 内」の「Typo IME」にもあります。")
                }
                .font(Arcade.font(.footnote, .medium))
                .foregroundStyle(Arcade.dim)
                .padding(.top, 8)
            } label: {
                Text("記録について").font(Arcade.font(.subheadline, .bold))
            }
        }
        .foregroundStyle(.white)
        .padding(16)
        .background(RoundedRectangle(cornerRadius: 22).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 22).strokeBorder(Arcade.line)))
        .padding(.top, 10)
    }
}

/// A UITextView, since its delegate hears every change, marked text included, which is what the
/// deletion count and the timing are read from.
struct CollectionField: UIViewRepresentable {
    let clearCount: Int
    /// Refuse text that does not come from the keyboard, as the game's timing needs.
    var keyboardOnly = false
    /// The clear count the text belongs to, the text, whether part of it is still composing, and
    /// the caret.
    let onChange: (Int, String, Bool, CGPoint) -> Void
    let onReturn: () -> Void

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> UITextView {
        let view = keyboardOnly ? KeyboardOnlyTextView() : UITextView()
        if keyboardOnly {
            view.pasteConfiguration = nil
            view.textDropDelegate = context.coordinator
            view.writingToolsBehavior = .none
        }
        let font = UIFont.systemFont(ofSize: 24, weight: .bold)
        view.font = font.fontDescriptor.withDesign(.rounded).map { UIFont(descriptor: $0, size: 24) } ?? font
        view.textColor = .white
        view.tintColor = UIColor(Arcade.cyan)
        view.backgroundColor = .clear
        view.returnKeyType = .next
        view.delegate = context.coordinator
        view.accessibilityIdentifier = "collect-field"
        DispatchQueue.main.async { view.becomeFirstResponder() }
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        context.coordinator.parent = self
        if context.coordinator.clearCount != clearCount {
            context.coordinator.clearCount = clearCount
            context.coordinator.composing = false
            view.text = ""
        }
    }

    final class Coordinator: NSObject, UITextViewDelegate, UITextDropDelegate {
        var parent: CollectionField
        var clearCount: Int
        var composing = false

        init(_ parent: CollectionField) {
            self.parent = parent
            clearCount = parent.clearCount
        }

        func textViewDidChange(_ view: UITextView) { report(view) }

        /// A commit that leaves the text as it was still reached textViewDidChange on the simulator
        /// (iOS 27.2), for Apple's romaji keyboard (Enter on うん) and for Typo 日本語 (確定 on い).
        /// Other keyboards are unverified; the marked range ending also moves the selection, so
        /// that is reported as well.
        func textViewDidChangeSelection(_ view: UITextView) {
            if (view.markedTextRange != nil) != composing { report(view) }
        }

        private func report(_ view: UITextView) {
            composing = view.markedTextRange != nil
            var caret = CGPoint(x: view.bounds.midX, y: view.bounds.midY)
            if let end = view.selectedTextRange?.end {
                let rect = view.caretRect(for: end)
                caret = CGPoint(x: rect.midX - view.contentOffset.x, y: rect.midY - view.contentOffset.y)
            }
            parent.onChange(clearCount, view.text, composing, caret)
        }

        /// AutoFill reaches the edit menu as a submenu, not through canPerformAction.
        func textView(_ view: UITextView, editMenuForTextIn range: NSRange, suggestedActions: [UIMenuElement]) -> UIMenu? {
            guard parent.keyboardOnly else { return nil }
            return UIMenu(children: Self.keyboardOnly(suggestedActions))
        }

        private static func keyboardOnly(_ elements: [UIMenuElement]) -> [UIMenuElement] {
            elements.compactMap { element in
                if let command = element as? UICommand {
                    return GameField.allows(action: NSStringFromSelector(command.action)) ? command : nil
                }
                if let menu = element as? UIMenu, menu.identifier != .autoFill {
                    let children = keyboardOnly(menu.children)
                    return children.isEmpty ? nil : menu.replacingChildren(children)
                }
                return nil
            }
        }

        func textDroppableView(_ view: UIView & UITextDroppable, proposalForDrop drop: UITextDropRequest) -> UITextDropProposal {
            UITextDropProposal(operation: .forbidden)
        }

        /// Return saves the prompt instead of starting a line, so the timing ends at the last key.
        func textView(_ view: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
            guard text == "\n" else { return true }
            parent.onReturn()
            return false
        }
    }
}

/// A text view whose text comes from the keyboard only: see `GameField`. Undo is refused too, as
/// shaking the phone would otherwise put back text the keyboard removed.
final class KeyboardOnlyTextView: UITextView {
    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        GameField.allows(action: NSStringFromSelector(action)) && super.canPerformAction(action, withSender: sender)
    }

    override func paste(_ sender: Any?) {}

    override var undoManager: UndoManager? { nil }
}
