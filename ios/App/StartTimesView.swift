import SwiftUI

/// The last appearances of the keyboards, step by step, so the time a switch takes can be read on
/// the phone where it is felt, and sent as text.
struct StartTimesView: View {
    private let log = Bundle.main.bundleIdentifier.flatMap(StartLog.init(appBundleID:))
    @State private var records: [StartRecord] = []

    var body: some View {
        List {
            Section {
                Text("キーボードが出るたびに、出るまでにかかった時間を記録します。直近 \(StartLog.limit) 回まで残ります。日本語と英語のキーボードを合わせて数えます。")
                Text("「iOS 側」は、iOS がキーボードのプロセスを起動して画面を作らせるまでと、キーを描き終えてから iOS が表示を指示するまで待った時間です。Typo IME 自身の準備の一部（シミュレータでは約 2 ms）と記録の処理も含みます。iOS がキーボードを先に用意していた回と、起動済みのキーボードがもう一度出た回では、キーボードの中からは測れません。")
                Text(StartSummary.Kind.ownNote)
                Text(StartSummary.Kind.firstKeyNote)
                Text("記録には「フルアクセスを許可」が必要です。入力した文字は記録しません。")
            }
            if records.isEmpty {
                Text("まだ記録がありません。").foregroundStyle(.secondary)
            } else {
                let summary = StartSummary(records)
                ForEach(StartSummary.Kind.allCases, id: \.self) { kind in
                    if let group = summary.groups[kind] {
                        Section("\(kind.title)　\(group.count) 回") {
                            LabeledContent(kind.systemLabel, value: kind == .launched ? Self.median(group.system) : "—")
                            LabeledContent(kind.ownLabel, value: Self.median(group.own))
                            LabeledContent(StartSummary.Kind.firstKeyLabel, value: Self.median(group.firstKeyToCandidates))
                        }
                        .monospacedDigit()
                    }
                }
            }
            ForEach(records, id: \.id) { record in
                Section(Self.title(of: record)) {
                    let kind: StartSummary.Kind = record.kind == .warm ? .again : record.madeAhead ? .madeAhead : .launched
                    if let ms = record.systemMs { row(kind.systemLabel, ms: ms) }
                    if let ms = record.ownMs { row(kind.ownLabel, ms: ms) }
                    if let ms = record.firstKeyToCandidatesMs { row(StartSummary.Kind.firstKeyLabel, ms: ms) }
                    DisclosureGroup("すべての段階") {
                        ForEach(record.marks.sorted { $0.ms < $1.ms }, id: \.step) { mark in
                            row(Self.label(of: mark.step), ms: mark.ms)
                        }
                        ForEach(StartStep.allCases.filter { record.footprint($0) != nil }, id: \.self) { step in
                            LabeledContent("メモリ（\(Self.label(of: step))）", value: String(format: "%.1f MiB", record.footprint(step) ?? 0))
                        }
                        ForEach(StartMemoryMoment.allCases, id: \.self) { moment in
                            if let sample = record.memory(moment) {
                                let label = switch moment {
                                case .appearance: record.emojiDrawFailures == nil ? "表示" : "絵文字を開く前"
                                case .emojiOpen: "絵文字の初回描画直後"
                                case .emojiClose: "絵文字を閉じた直後"
                                }
                                LabeledContent("メモリ（\(label)）", value: String(
                                    format: "%.1f MiB 使用、%.1f MiB 余裕", sample.footprintMiB, sample.availableMiB
                                ))
                            }
                        }
                        if let failures = record.emojiDrawFailures {
                            LabeledContent("絵文字の描画失敗", value: String(failures))
                        }
                    }
                }
            }
        }
        .navigationTitle("切り替えの速さ")
        .toolbar {
            ShareLink(item: StartSummary.text(records)) { Label("送る", systemImage: "square.and.arrow.up") }
                .disabled(records.isEmpty)
            Button("消去") {
                log?.removeAll()
                records = []
            }
            .disabled(records.isEmpty)
        }
        .refreshable { records = log?.read() ?? [] }
        .onAppear { records = log?.read() ?? [] }
    }

    private func row(_ label: String, ms: Double) -> some View {
        LabeledContent(label, value: String(format: "%.0f ms", ms)).monospacedDigit()
    }

    private static func median(_ values: [Double]) -> String {
        StartSummary.median(values).map { String(format: "%.0f ms（%d 回の中央値）", $0, values.count) } ?? "—"
    }

    private static func title(of record: StartRecord) -> String {
        let keyboard = record.keyboard == "en" ? "English" : "日本語"
        let kind = record.kind == .warm ? "再表示" : record.madeAhead ? "初回（先に用意）" : record.fromProcessStart ? "初回" : "初回（起動時刻不明）"
        let shown = record.shownAt ?? record.date
        return "\(keyboard)・\(kind)・\(shown.formatted(date: .abbreviated, time: .standard))"
    }

    /// The steps count from the process start for a first appearance, else from its first step.
    private static func label(of step: StartStep) -> String {
        switch step {
        case .controller: "画面を作り始めた"
        case .viewLoaded: "ビューを読み込んだ"
        case .keysDrawn: "キーを描き終えた"
        case .willAppear: "表示を求められた"
        case .keysReady: "打てる状態になった"
        case .didAppear: "表示が終わった"
        case .decoderStart: "辞書を開き始めた"
        case .dictionary: "辞書を開いた"
        case .ngram: "n-gram を開いた"
        case .learning: "学習を読んだ"
        case .english: "英語の表を開いた"
        case .decoderReady: "変換の準備ができた"
        case .firstKey: "最初の文字キー"
        case .firstCandidates: "変換候補を候補欄に渡した"
        }
    }
}
