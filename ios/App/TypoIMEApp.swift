import SwiftUI

@main
struct TypoIMEApp: App {
    /// What an app killed on the collection screen left behind. Nothing is on that screen at
    /// launch, so no session is live and the keyboard is not writing.
    init() {
        Bundle.main.bundleIdentifier.flatMap(AppGroup.files(appBundleID:))?.removeAll()
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
        }
    }
}

struct ContentView: View {
    @AppStorage(
        AppGroup.liveConversionKey,
        store: Bundle.main.bundleIdentifier.flatMap { UserDefaults(suiteName: AppGroup.identifier(appBundleID: $0)) }
    ) private var liveConversion = false
    @AppStorage(
        AppGroup.autoCommitSymbolsKey,
        store: Bundle.main.bundleIdentifier.flatMap { UserDefaults(suiteName: AppGroup.identifier(appBundleID: $0)) }
    ) private var autoCommitSymbols = true
    @State private var text = ""
    @State private var confirmingLearningReset = false
    @State private var learningResetMessage: String?
    @FocusState private var editing: Bool

    var body: some View {
        NavigationStack {
            Form {
                Section("試し打ち") {
                    TextEditor(text: $text)
                        .frame(minHeight: 160)
                        .focused($editing)
                        .accessibilityIdentifier("scratch")
                    Toggle("ライブ変換（試験版）", isOn: $liveConversion)
                        .accessibilityIdentifier("live-conversion")
                    if liveConversion {
                        Toggle("句読点のあとは自動で確定", isOn: $autoCommitSymbols)
                            .accessibilityIdentifier("auto-commit-symbols")
                        Text("句読点のあとに続けて入力すると、そこまでを確定します。")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                }
                Section("キーボード設定") {
                    Button("日本語の変換学習をリセット…", role: .destructive) {
                        learningResetMessage = nil
                        confirmingLearningReset = true
                    }
                    if let learningResetMessage {
                        Text(learningResetMessage).font(.footnote)
                    }
                }
                Section("評価") {
                    NavigationLink("タイピング計測") { GameView() }
                    NavigationLink("打鍵の収集") { CollectionView() }
                    NavigationLink("切り替えの速さ") { StartTimesView() }
                    NavigationLink("使用回数") { UseCountsView() }
                }
                Section("使い方") {
                    Text("設定の「一般」>「キーボード」>「キーボード」>「新しいキーボードを追加」で Typo IME を選び、「Typo 日本語」と「Typo English」を追加します。")
                    Text("変換は iPhone の中だけで行い、通信しません。キーを押したときの振動と「打鍵の収集」には、追加したキーボードを開いて「フルアクセスを許可」をオンにします。")
                    Text("地球儀キーで日本語と英語を切り替えます。")
                }
                Section("データ") {
                    Text("ローマ字の規則、日本語の辞書、顔文字の表は [Mozc](https://github.com/google/mozc) のものです。Mozc は Google の BSD 3-Clause License で、辞書は IPAdic（奈良先端科学技術大学院大学）、ICOT Free Software、沖縄辞書に由来します。")
                    Text("同じ読みの変換の並べ替えに使う文字 5-gram は、[Tatoeba](https://tatoeba.org) の日本語の文から数えた文字の並びの頻度で、キーボードに同梱しています。並べ替え自体はまだ有効になっていません。元の文は [CC BY 2.0 FR](https://creativecommons.org/licenses/by/2.0/fr/) で公開されています。")
                    Text("英単語の候補は、[SCOWL](https://wordlist.aspell.net) の en_US 辞書から作っています。辞書は Copyright 2000-2026 by Kevin Atkinson で、affix ファイルは Geoff Kuenning の BSD ライセンスです。")
                    Text("変換器に組み込んでいる Rust の標準ライブラリとクレート（fst、serde_json など）は、MIT ライセンスで使っています。標準ライブラリの Unicode の表は Unicode License v3 です。")
                    NavigationLink("ライセンスの全文") { LicensesView() }
                }
            }
            .navigationTitle("Typo IME")
            .onAppear { editing = true }
            .alert("日本語の変換学習をリセットしますか？", isPresented: $confirmingLearningReset) {
                ForEach(LearningReset.Action.allCases, id: \.self) { action in
                    LearningReset.Action.button(for: action, respondToLearningReset: respondToLearningReset) { title, role, press in
                        Button(title, role: role, action: press)
                    }
                }
            } message: {
                Text("覚えた変換、手動で非表示にした候補、直前の学習を元に戻す記録が消えます。よく使う絵文字と肌の色、使用回数は残ります。")
            }
        }
    }

    private func respondToLearningReset(_ action: LearningReset.Action) {
        do {
            if try action.respond(to: LearningReset(appBundleID: Bundle.main.bundleIdentifier)) {
                learningResetMessage = "リセットを受け付けました。次に Typo 日本語を開いたときに消去を試みます。"
            }
        } catch {
            learningResetMessage = "リセットを受け付けられませんでした。もう一度お試しください。"
        }
    }
}
