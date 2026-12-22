import SwiftUI
import UIKit

/// The app's side of a round: the App Group session the keyboard logs under, renewed while it is
/// open, and game.jsonl in Documents.
@MainActor
final class AppGameHost: GameHost {
    static let storeURL = URL.documentsDirectory.appending(path: "game.jsonl")
    let store = TrialStore(url: storeURL)
    private let files = Bundle.main.bundleIdentifier.flatMap(AppGroup.files(appBundleID:))
    private var session: CollectionSession?
    private var timer: Timer?

    var now: Date { Date() }
    var client: TrialRecord.Client { .current }

    func openSession(for scenario: Scenario) {
        endSession()
        write(CollectionSession(id: UUID().uuidString, promptID: scenario.id, expires: Date() + CollectionSession.lifetime, blocksBackspace: false))
        timer = Timer.scheduledTimer(withTimeInterval: CollectionSession.lifetime / 2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.extendSession() }
        }
    }

    func readLog() -> KeyboardLog? { session.flatMap { files?.readLog($0.id) } }

    func endSession() {
        timer?.invalidate()
        timer = nil
        if let session { files?.removeLog(session.id) }
        files?.removeSession()
        session = nil
    }

    func save(_ record: TrialRecord) throws { try store.append(record) }

    func removeAll() throws { try store.removeAll() }

    func after(_ seconds: TimeInterval, _ work: @escaping @MainActor () -> Void) {
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(seconds))
            work()
        }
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

extension GamePlay {
    static func app() -> GamePlay {
        let host = AppGameHost()
        let defaults = UserDefaults.standard
        let scenarios = Bundle.main.url(forResource: "game", withExtension: "tsv")
            .flatMap { try? String(contentsOf: $0, encoding: .utf8) }
            .map(Scenario.parse(tsv:)) ?? []
        let keyboardDefaults = Bundle.main.bundleIdentifier.flatMap {
            UserDefaults(suiteName: AppGroup.identifier(appBundleID: $0))
        }
        return GamePlay(
            host: host, scenarios: scenarios, records: host.store.records(),
            keyboard: defaults.string(forKey: "game.keyboard").flatMap(TrialKeyboard.init(rawValue:)) ?? .typo,
            grip: defaults.string(forKey: "game.grip").flatMap(Grip.init(rawValue:)) ?? .twoThumbs,
            rerank: keyboardDefaults?.bool(forKey: "rerank") ?? false,
            liveConversion: keyboardDefaults?.bool(forKey: AppGroup.liveConversionKey) ?? false
        )
    }
}

struct GameView: View {
    @StateObject private var model = GamePlay.app()
    @Environment(\.scenePhase) private var scenePhase
    @State private var pulse = TypingPulse()
    @State private var confirmingRemoval = false

    var body: some View {
        ZStack {
            Backdrop(pulse: pulse)
            ScrollView {
                VStack(spacing: 14) {
                    // During a round the notice goes under the buttons, so it never pushes them
                    // under the keyboard.
                    if let notice = model.notice, model.phase != .playing {
                        Label(notice, systemImage: "exclamationmark.triangle.fill")
                            .font(Arcade.font(.subheadline, .bold))
                            .foregroundStyle(Arcade.ink)
                            .padding(12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(RoundedRectangle(cornerRadius: 16).fill(Arcade.gold))
                    }
                    switch model.phase {
                    case .ready: ready
                    case .playing: playing
                    case .result(let id): GameResult(model: model, round: id)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.bottom, 24)
                .padding(.top, 8)
            }
            .scrollIndicators(.hidden)
        }
        .navigationTitle("タイピング計測")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(Arcade.ink, for: .navigationBar)
        .toolbarBackground(.visible, for: .navigationBar)
        .toolbarColorScheme(.dark, for: .navigationBar)
        .tint(Arcade.cyan)
        .onChange(of: model.shown) { pulse.clear() }
        .onChange(of: model.keyboard) { UserDefaults.standard.set(model.keyboard.rawValue, forKey: "game.keyboard") }
        .onChange(of: model.grip) { UserDefaults.standard.set(model.grip.rawValue, forKey: "game.grip") }
        .onAppear { if scenePhase == .active { model.activate() } }
        .onDisappear {
            model.deactivate()
            model.quit()
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { model.activate() } else { model.deactivate() }
        }
        .confirmationDialog("計測の記録 \(model.records.count) 件をすべて消しますか", isPresented: $confirmingRemoval, titleVisibility: .visible) {
            Button("すべて消す", role: .destructive, action: model.removeAll)
        } message: {
            Text("自己ベストも消えます。")
        }
    }

    // MARK: Ready

    private var ready: some View {
        VStack(spacing: 14) {
            bests
            setupCard
            Button(action: model.start) {
                HStack(spacing: 6) {
                    Text("コース \(model.course) をはじめる")
                    Image(systemName: "play.fill")
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(ChunkyButtonStyle(colors: [Arcade.pink, Arcade.orange]))
            .disabled(model.scenarios.isEmpty)
            .accessibilityIdentifier("game-start")
            GameComparisonCard(book: model.book)
            recordsCard
        }
    }

    private var bests: some View {
        let book = model.book
        let played = TrialKeyboard.allCases.filter { !book.finishedCourses(on: $0).isEmpty }
        return VStack(alignment: .leading, spacing: 8) {
            Text("自己ベスト（1分あたりの文字数）").font(Arcade.font(.subheadline, .bold)).foregroundStyle(Arcade.dim)
            if played.isEmpty {
                Text("まだありません。1コースは12文、2〜3分です。").font(Arcade.font(.body, .bold)).foregroundStyle(.white)
            }
            ForEach(played, id: \.self) { keyboard in
                HStack {
                    Text(keyboard.label).font(Arcade.font(.body, .bold))
                    Spacer()
                    if let best = book.best(on: keyboard) {
                        Text("\(best)").font(Arcade.font(.title2)).foregroundStyle(Arcade.lime)
                    } else {
                        Text(book.noBest(on: keyboard)).font(Arcade.font(.caption, .bold)).foregroundStyle(Arcade.dim)
                    }
                }
                .foregroundStyle(.white)
            }
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 22).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 22).strokeBorder(Arcade.line)))
    }

    private var setupCard: some View {
        let done = model.book.finishedCourses(on: model.keyboard)
        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                pill("キーボード: \(model.keyboard.label)") {
                    Picker("キーボード", selection: $model.keyboard) {
                        ForEach(TrialKeyboard.allCases, id: \.self) { Text($0.label) }
                    }
                }
                pill(model.grip.label) {
                    Picker("持ち方", selection: $model.grip) {
                        ForEach(Grip.allCases, id: \.self) { Text($0.label) }
                    }
                }
            }
            Text("コース（どのキーボードも同じ12文）").font(Arcade.font(.footnote, .bold)).foregroundStyle(Arcade.dim)
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 8), count: 4), spacing: 8) {
                ForEach(model.courses, id: \.self) { course in
                    Button { model.course = course } label: {
                        HStack(spacing: 3) {
                            Text("\(course)")
                            if done.contains(course) { Image(systemName: "checkmark").font(.caption2.bold()) }
                        }
                        .font(Arcade.font(.headline))
                        .frame(maxWidth: .infinity, minHeight: 40)
                        .foregroundStyle(model.course == course ? Arcade.ink : .white)
                        .background(RoundedRectangle(cornerRadius: 12).fill(model.course == course ? Arcade.cyan : Arcade.panel))
                    }
                    .accessibilityLabel("コース \(course)\(done.contains(course) ? "、済み" : "")")
                }
            }
            Text("お題の文と同じになったら自動で次へ進みます。打ち間違いは直してください。直した時間も記録に入ります。時間は、欄に最初の文字が入ったときから、お題と同じ文で確定したとき（パスはパスを押したとき）までです。")
                .font(Arcade.font(.footnote, .bold))
                .foregroundStyle(Arcade.dim)
        }
        .padding(16)
        .background(RoundedRectangle(cornerRadius: 22).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 22).strokeBorder(Arcade.line)))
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

    private var recordsCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("計測の記録").font(Arcade.font(.headline))
                Spacer()
                Text("\(model.records.count) 件").font(Arcade.font(.headline))
            }
            HStack(spacing: 10) {
                ShareLink(item: AppGameHost.storeURL) {
                    Label("書き出す", systemImage: "square.and.arrow.up").frame(maxWidth: .infinity)
                }
                .buttonStyle(ChunkyButtonStyle(colors: [Arcade.cyan.opacity(0.9), Color(red: 0.1, green: 0.55, blue: 0.75)]))
                .disabled(model.records.isEmpty)
                Button(role: .destructive) { confirmingRemoval = true } label: {
                    Label("すべて消す", systemImage: "trash").frame(maxWidth: .infinity)
                }
                .buttonStyle(ChunkyButtonStyle(colors: [Color(red: 0.75, green: 0.2, blue: 0.3), Color(red: 0.55, green: 0.12, blue: 0.22)]))
                .disabled(model.records.isEmpty)
            }
            DisclosureGroup {
                VStack(alignment: .leading, spacing: 10) {
                    Text("1コースは12文で、返事・あいさつ、ふだんの会話、ていねい・仕事、予定・数字が2文ずつ、検索、英字・カタカナ、地名・人名、長い文が1文ずつです。コースはどのキーボードでも同じ文なので、キーボードどうしを同じ文で比べられます。")
                    Text("点数は、お題どおりに入った文字の数を、時間の合計で割った「1分あたりの文字数」です。時間は、欄に最初の文字が入ったときから、お題と同じ文で確定したときまでです。打ち間違いは減点しません。お題と同じになるまで次へ進まないので、間違えると直す時間がかかります。全角と半角、英字の大文字と小文字、空白の有無は区別しません。")
                    Text("「パス」した文は、文字数に入らず、パスを押すまでの時間は入ります。パスした回、途中でアプリを離れた回、計測から外した文のある回は、自己ベストになりません。アプリを離れると、その文はそこで終わり、戻ると次の文になります。")
                    Text("この欄には、貼り付けやドラッグで文を入れられません。キーボードの候補などで、空の欄に文が一度に入ったときは、時間が 0 になるので計測から外します。Typo 日本語を選んだのに Typo 日本語の記録がない文と、ほかのキーボードを選んだのに Typo 日本語の記録がある文も、計測から外します。1つの文の途中でキーボードを替えたこと（最初の語だけ Typo 日本語で打ち、残りを標準のキーボードで打つなど）は見分けられません。1つの文は1つのキーボードで打ってください。英字だけ Typo English に替えるのはかまいません。")
                    Text("比べるときは、両方のキーボードでお題どおりに入った文だけを、文ごとに最後に入れた1回ずつで比べます。何度打ち直しても、1つの文の重みは同じです。")
                    Text("「消した回数」は、欄の文が短くなった回数です。変換を戻した分は数えません。")
                    Text("Typo 日本語で打つと、この画面に文が出ている間だけ、キーを押した位置と時刻、バックスペースの回数、変換中にスペースを押した回数、候補の選び方、候補一覧を開いたかを記録します。ほかのキーボードでは、欄に入った文、時間、文字が消えた回数だけです。")
                    Text("記録はこの iPhone に保存されます。「書き出す」で共有するまで、どこにも送りません（ファイル名は game.jsonl）。")
                }
                .font(Arcade.font(.footnote, .medium))
                .foregroundStyle(Arcade.dim)
                .padding(.top, 8)
            } label: {
                Text("計測について").font(Arcade.font(.subheadline, .bold))
            }
        }
        .foregroundStyle(.white)
        .padding(16)
        .background(RoundedRectangle(cornerRadius: 22).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 22).strokeBorder(Arcade.line)))
    }

    // MARK: Playing

    private var playing: some View {
        VStack(spacing: 12) {
            HStack(spacing: 10) {
                Chip(icon: "flag.checkered", text: "\(min(model.position + 1, GameCategory.roundLength))/\(GameCategory.roundLength)", color: Arcade.cyan)
                if let scenario = model.scenario {
                    Chip(icon: "tag.fill", text: scenario.category.label, color: Arcade.gold)
                }
                Spacer()
                if let start = model.roundStart {
                    TimelineView(.periodic(from: start, by: 1)) { context in
                        Text(Self.clock(context.date.timeIntervalSince(start)))
                            .font(Arcade.font(.headline).monospacedDigit())
                            .foregroundStyle(Arcade.dim)
                    }
                }
            }
            ProgressView(value: Double(model.position), total: Double(GameCategory.roundLength))
                .tint(Arcade.lime)
            if let scenario = model.scenario {
                target(scenario)
            }
            CollectionField(
                clearCount: model.shown,
                keyboardOnly: true,
                onChange: { shown, text, composing, caret in
                    model.observe(text, composing: composing, shown: shown)
                    pulse.beat(caret: caret, length: text.count)
                },
                onReturn: {}
            )
            .frame(minHeight: 64)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(FieldGlow(pulse: pulse))
            HStack(spacing: 10) {
                Button("パス", action: model.pass)
                    .buttonStyle(ChunkyButtonStyle(colors: [Arcade.violet, Color(red: 0.36, green: 0.2, blue: 0.75)], compact: true))
                Button("やめる", action: model.quit)
                    .buttonStyle(ChunkyButtonStyle(colors: [Color(red: 0.2, green: 0.5, blue: 0.75), Color(red: 0.12, green: 0.32, blue: 0.6)], compact: true))
                Spacer()
                Text(model.keyboard.label).font(Arcade.font(.caption, .bold)).foregroundStyle(Arcade.dim)
            }
            if let notice = model.notice {
                Label(notice, systemImage: "exclamationmark.triangle.fill")
                    .font(Arcade.font(.caption, .bold))
                    .foregroundStyle(Arcade.gold)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    private func target(_ scenario: Scenario) -> some View {
        let off = model.progress.state == .off
        var text = AttributedString(scenario.surface)
        let matched = min(model.progress.matched, scenario.surface.count)
        let split = text.index(text.startIndex, offsetByCharacters: matched)
        text[text.startIndex..<split].foregroundColor = Arcade.lime
        text[split..<text.endIndex].foregroundColor = .white
        return ZStack {
            VStack(alignment: .leading, spacing: 6) {
                Text(text)
                    .font(Arcade.font(.title2, .heavy))
                    .fixedSize(horizontal: false, vertical: true)
                Text(scenario.reading)
                    .font(Arcade.font(.callout, .bold))
                    .foregroundStyle(Arcade.dim)
                if off {
                    Label("ちがう文字があります", systemImage: "exclamationmark.circle.fill")
                        .font(Arcade.font(.footnote, .heavy))
                        .foregroundStyle(Arcade.pink)
                }
            }
            .padding(.vertical, 16)
            .padding(.horizontal, 18)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 24)
                    .fill(LinearGradient(colors: [Arcade.violet.opacity(0.75), Arcade.pink.opacity(0.5)], startPoint: .topLeading, endPoint: .bottomTrailing))
                    .overlay(RoundedRectangle(cornerRadius: 24).strokeBorder(off ? Arcade.pink : .white.opacity(0.25), lineWidth: off ? 3 : 1.5))
            )
            if let cleared = model.cleared {
                Text(cleared == .matched ? "OK!" : "パス")
                    .font(Arcade.font(.largeTitle))
                    .foregroundStyle(cleared == .matched ? Arcade.lime : Arcade.dim)
                    .padding(.horizontal, 24)
                    .padding(.vertical, 10)
                    .background(Capsule().fill(Arcade.ink.opacity(0.85)))
                    .transition(.scale.combined(with: .opacity))
            }
        }
        .id(scenario.id)
        .animation(.spring(duration: 0.3, bounce: 0.4), value: model.cleared)
    }

    static func clock(_ seconds: TimeInterval) -> String {
        let s = max(Int(seconds), 0)
        return String(format: "%d:%02d", s / 60, s % 60)
    }
}

/// The end of a round: the score first, then each category beside the other keyboards.
struct GameResult: View {
    @ObservedObject var model: GamePlay
    let round: String

    var body: some View {
        let book = model.book
        let rows = book.records.filter { $0.game?.round == round }
        let score = GameScore(rows)
        let keyboard = rows.first?.keyboard ?? model.keyboard
        let best = book.best(on: keyboard)
        let newBest = score.countsForBest && score.perMinute == best && (model.bestBefore.map { (score.perMinute ?? 0) > $0 } ?? true)
        let course = rows.first?.game?.course ?? model.course
        return VStack(spacing: 14) {
            VStack(spacing: 6) {
                Text(score.perMinute.map(String.init) ?? "–")
                    .font(.system(size: 72, weight: .black, design: .rounded))
                    .foregroundStyle(newBest ? Arcade.gold : Arcade.lime)
                    .accessibilityIdentifier("game-score")
                Text("1分あたりの文字数").font(Arcade.font(.subheadline, .bold)).foregroundStyle(Arcade.dim)
                if newBest {
                    Text("自己ベスト！").font(Arcade.font(.title3)).foregroundStyle(Arcade.gold)
                } else if let best {
                    Text("自己ベスト \(best)").font(Arcade.font(.subheadline, .bold)).foregroundStyle(.white)
                }
                Text(summary(rows, score: score, keyboard: keyboard, course: course))
                    .font(Arcade.font(.footnote, .bold))
                    .foregroundStyle(Arcade.dim)
                    .multilineTextAlignment(.center)
            }
            .padding(18)
            .frame(maxWidth: .infinity)
            .background(RoundedRectangle(cornerRadius: 24).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 24).strokeBorder(newBest ? Arcade.gold : Arcade.line, lineWidth: newBest ? 2.5 : 1)))
            GameCategoryTable(book: book, round: rows, keyboard: keyboard, course: course)
            if let typo = GameMeasures(rows).typo {
                TypoDetail(typo: typo)
            }
            HStack(spacing: 10) {
                Button(action: model.again) {
                    Label("もう一回", systemImage: "arrow.clockwise").frame(maxWidth: .infinity)
                }
                .buttonStyle(ChunkyButtonStyle(colors: [Arcade.pink, Arcade.orange]))
                ShareLink(item: AppGameHost.storeURL) {
                    Label("書き出す", systemImage: "square.and.arrow.up").frame(maxWidth: .infinity)
                }
                .buttonStyle(ChunkyButtonStyle(colors: [Arcade.cyan.opacity(0.9), Color(red: 0.1, green: 0.55, blue: 0.75)]))
            }
        }
    }

    private func summary(_ rows: [TrialRecord], score: GameScore, keyboard: TrialKeyboard, course: Int) -> String {
        let seconds = score.milliseconds / 1000
        let matched = rows.filter { $0.measured && $0.matched }.count
        let deletions = rows.filter(\.measured).map(\.deletions).reduce(0, +)
        let head = ["\(keyboard.label)・コース \(course)", "\(matched)/\(rows.count) 文", "\(seconds / 60)分\(seconds % 60)秒"]
        var parts = ["消した回数 \(deletions)"]
        if score.passes > 0 { parts.append("パス \(score.passes)") }
        if score.interrupted > 0 { parts.append("途中で離れた \(score.interrupted)") }
        if score.mixed > 0 { parts.append("キーボードが合わない \(score.mixed)") }
        if score.noTime > 0 { parts.append("時間が 0 \(score.noTime)") }
        if !score.countsForBest, score.perMinute != nil { parts.append("（自己ベストの対象外）") }
        return head.joined(separator: "　") + "\n" + parts.joined(separator: "　")
    }
}

/// Each category's characters per minute: this round, then Typo 日本語 beside the other keyboard
/// on the sentences both got in.
struct GameCategoryTable: View {
    let book: GameBook
    let round: [TrialRecord]
    let keyboard: TrialKeyboard
    let course: Int

    var body: some View {
        let pair = GameComparison.pair(for: keyboard, in: book)
        let all = pair?.cell()
        let now = GameMeasures.byCategory(round)
        return VStack(alignment: .leading, spacing: 10) {
            Text("種類ごとの 1分あたりの文字数").font(Arcade.font(.headline)).foregroundStyle(.white)
            if let pair, let all {
                Text(all.common > 0
                    ? "「\(Self.short(pair.a))」と「\(Self.short(pair.b))」の列は、両方でお題どおりに入った \(all.common) 文（コース \(pair.commonCourses.map(String.init).joined(separator: "・"))）を、文ごとに最後の1回で比べています。"
                    : "「\(Self.short(pair.a))」と「\(Self.short(pair.b))」の列は、両方でお題どおりに入った文がまだないので、速さを比べていません。入った文 / 出た文だけを出しています。")
                    .font(Arcade.font(.caption, .bold)).foregroundStyle(Arcade.dim)
            }
            Grid(alignment: .trailing, horizontalSpacing: 10, verticalSpacing: 8) {
                GridRow {
                    Text("").gridColumnAlignment(.leading)
                    header("この回", "コース\(course)・\(round.count)文")
                    if let pair, let all {
                        header(Self.short(pair.a), "共通\(all.common)文")
                        header(Self.short(pair.b), "共通\(all.common)文")
                        header("文", "共通")
                    }
                }
                ForEach(GameCategory.allCases, id: \.self) { category in
                    let cell = pair?.cell(category: category)
                    GridRow {
                        Text(category.label).font(Arcade.font(.footnote, .bold)).foregroundStyle(.white)
                        speed(now[category])
                        if let cell {
                            side(cell.a, cell: cell, red: cell.aBehind && pair?.a == .typo)
                            side(cell.b, cell: cell, red: false)
                            Text("\(cell.common)").font(Arcade.font(.footnote).monospacedDigit()).foregroundStyle(Arcade.dim)
                        }
                    }
                }
                if let pair, let all {
                    GridRow {
                        Text("ぜんぶ").font(Arcade.font(.footnote, .bold)).foregroundStyle(.white)
                        Text("")
                        side(all.a, cell: all, red: all.aBehind && pair.a == .typo)
                        side(all.b, cell: all, red: false)
                        Text("\(all.common)").font(Arcade.font(.footnote).monospacedDigit()).foregroundStyle(Arcade.dim)
                    }
                }
            }
            if pair != nil {
                Text("小さい数字は、お題どおりに入った文 / 出た文。赤は、Typo のほうが 1 割以上遅いか、Typo だけ 1 文も入らなかった種類です。「文」は、比べた速さのもとになった文の数です。1 文だけの速さは、その 1 文の出来で大きく動きます。")
                    .font(Arcade.font(.caption, .bold)).foregroundStyle(Arcade.dim)
            }
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 22).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 22).strokeBorder(Arcade.line)))
    }

    private func header(_ title: String, _ detail: String) -> some View {
        VStack(alignment: .trailing, spacing: 0) {
            Text(title).font(Arcade.font(.caption, .heavy))
            Text(detail).font(Arcade.font(.caption2, .bold))
        }
        .foregroundStyle(Arcade.dim)
    }

    /// A category of this round with no measured record has no speed, only the word for why.
    private func speed(_ m: GameMeasures?) -> some View {
        Text(m.map { m in m.speed.map { String(Int($0.rounded())) } ?? m.withoutSpeed } ?? "–")
            .font(Arcade.font(.body).monospacedDigit())
            .foregroundStyle(.white)
    }

    private func side(_ side: GameComparison.Side, cell: GameComparison.Cell, red: Bool) -> some View {
        VStack(alignment: .trailing, spacing: 0) {
            Group {
                if side.passedAll {
                    Text("パス").font(Arcade.font(.body))
                } else if cell.common > 0, let speed = side.speed {
                    Text(String(Int(speed.rounded()))).font(Arcade.font(.body).monospacedDigit())
                } else if side.offered > 0 {
                    Text("比較なし").font(Arcade.font(.caption2, .heavy))
                } else {
                    Text("–").font(Arcade.font(.body))
                }
            }
                .foregroundStyle(red ? Arcade.pink : .white)
            Text("\(side.typed)/\(side.offered)").font(Arcade.font(.caption2, .bold).monospacedDigit()).foregroundStyle(Arcade.dim)
        }
    }

    static func short(_ keyboard: TrialKeyboard) -> String {
        switch keyboard {
        case .typo: "Typo"
        case .apple: "Apple"
        case .gboard: "Gboard"
        case .other: "その他"
        }
    }
}

/// Typo 日本語 against every other keyboard it has sentences in common with, on the start screen.
struct GameComparisonCard: View {
    let book: GameBook

    var body: some View {
        let pairs = GameComparison.typoPairs(in: book)
        if !pairs.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                Text("これまでの比較").font(Arcade.font(.headline)).foregroundStyle(.white)
                ForEach(pairs, id: \.b) { pair in
                    let all = pair.cell()
                    VStack(alignment: .leading, spacing: 6) {
                        Text("\(pair.b.label)を1とした Typo の速さ（共通 \(all.common) 文）")
                            .font(Arcade.font(.caption, .heavy)).foregroundStyle(Arcade.dim)
                        ForEach(GameCategory.allCases, id: \.self) { category in
                            RatioBar(label: category.label, cell: pair.cell(category: category), other: pair.b)
                        }
                        RatioBar(label: "全体", cell: all, other: pair.b)
                    }
                }
                Text("1 より小さい種類は、Typo のほうが遅い種類です。右の「文」は、比べた文の数です。どちらかで入らなかった文は比べていません。下の小さい数字は、お題どおりに入った文 / 出た文です。")
                    .font(Arcade.font(.caption, .bold)).foregroundStyle(Arcade.dim)
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 22).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 22).strokeBorder(Arcade.line)))
        }
    }
}

struct RatioBar: View {
    let label: String
    let cell: GameComparison.Cell
    let other: TrialKeyboard

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            bar
            Text("Typo \(cell.a.typed)/\(cell.a.offered)　\(GameCategoryTable.short(other)) \(cell.b.typed)/\(cell.b.offered)")
                .font(Arcade.font(.caption2, .bold).monospacedDigit()).foregroundStyle(Arcade.dim)
                .padding(.leading, 52)
        }
    }

    private var bar: some View {
        let ratio = cell.ratio
        return HStack(spacing: 8) {
            Text(ratio.map { String(format: "%.2f", $0) } ?? (cell.a.passedAll ? "パス" : "–"))
                .font(Arcade.font(.footnote).monospacedDigit())
                .foregroundStyle(cell.aBehind ? Arcade.pink : ratio == nil ? Arcade.dim : .white)
                .frame(width: 44, alignment: .trailing)
            GeometryReader { geo in
                let width = geo.size.width
                ZStack(alignment: .leading) {
                    Capsule().fill(Arcade.line)
                    Capsule().fill(ratio.map { $0 < 0.9 ? Arcade.pink : Arcade.lime } ?? .clear)
                        .frame(width: width * min((ratio ?? 0) / 2, 1))
                    Rectangle().fill(.white.opacity(0.7)).frame(width: 1.5).offset(x: width / 2)
                }
            }
            .frame(height: 10)
            Text(label).font(Arcade.font(.caption, .bold)).foregroundStyle(.white).frame(width: 96, alignment: .leading)
            Text(ratio == nil ? "比較なし" : "\(cell.common)文")
                .font(Arcade.font(.caption2, .bold).monospacedDigit()).foregroundStyle(Arcade.dim)
                .frame(width: 44, alignment: .trailing)
        }
    }
}

/// What only Typo 日本語's log can say: the keys behind the text and how compositions ended.
struct TypoDetail: View {
    let typo: GameMeasures.TypoMeasures

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Typo 日本語の操作").font(Arcade.font(.headline)).foregroundStyle(.white)
            Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 6) {
                row("1文字あたりの操作", typo.actionsPerCharacter.map { String(format: "%.2f", $0) } ?? "–")
                row("バックスペース", "\(typo.backspaces)")
                row("Enter でそのまま確定", "\(typo.enterFirst)")
                row("スペースで選んだ", "\(typo.spaceChosen)")
                row("候補をタップ", "\(typo.tapped)")
                row("文の前半を先に確定", "\(typo.fronts)")
                row("補完を選んだ", "\(typo.completions)")
                row("一覧にだけ出た候補", "\(typo.more)")
                row("候補一覧を開いた変換", "\(typo.openedList)")
            }
            Text("操作は文字のキー、バックスペース、変換中に押したスペース、候補のタップ、確定の Enter を数えています。数字や記号のキー、地球儀、シフトは数えていません。「候補一覧を開いた変換」は、一覧を開いた回数ではなく、一覧を開いた変換の数です（文の前半を先に確定したときは、残りの変換にも数えます）。")
                .font(Arcade.font(.caption, .medium)).foregroundStyle(Arcade.dim)
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 22).fill(Arcade.panel).overlay(RoundedRectangle(cornerRadius: 22).strokeBorder(Arcade.line)))
    }

    private func row(_ label: String, _ value: String) -> some View {
        GridRow {
            Text(label).font(Arcade.font(.footnote, .bold)).foregroundStyle(Arcade.dim)
            Text(value).font(Arcade.font(.body).monospacedDigit()).foregroundStyle(.white)
        }
    }
}
