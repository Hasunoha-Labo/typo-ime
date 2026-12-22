import SwiftUI

struct UseCountsView: View {
    private let store = Bundle.main.bundleIdentifier.flatMap(UseCountStore.init(appBundleID:))
    @State private var rows: [UseCountRow] = []

    private struct BuildSettings: Equatable, Hashable {
        let definition: Int
        let build: String
        let live: Bool
        let autoCommit: Bool

        init(_ key: UseCountKey) {
            definition = key.definition
            build = key.build
            live = key.live
            autoCommit = key.autoCommit
        }
    }

    var body: some View {
        List {
            Text("数えるには Typo 日本語のフルアクセスが必要です。この集計には入力した文字を記録しません。")
            if rows.isEmpty {
                Text("まだ記録がありません。").foregroundStyle(.secondary)
            }
            let groups = Dictionary(grouping: rows) { BuildSettings($0.key) }
            let settings = rows.map { BuildSettings($0.key) }.uniqued()
            ForEach(settings, id: \.self) { setting in
                if let group = groups[setting], let first = group.first, let last = group.last {
                    let total = group.reduce(into: UseCounts()) { $0.add($1.counts) }
                    let missing = UseCountKey.span(from: first.key.day, through: last.key.day) - group.count
                    Section("ビルド \(setting.build)・数え方 \(setting.definition)") {
                        Text("ライブ変換 \(setting.live ? "オン" : "オフ")・句読点の自動確定 \(setting.autoCommit ? "オン" : "オフ")")
                        LabeledContent("期間", value: "\(first.key.day) 〜 \(last.key.day)")
                        LabeledContent("行のある日", value: "\(group.count) 日")
                        LabeledContent("期間内で行のない日", value: "\(missing) 日")
                        LabeledContent("確定", value: String(total.commits))
                        LabeledContent("あとで消した確定", value: String(total.erasedAfter))
                        LabeledContent("先頭以外の候補で入れた確定", value: String(total.pickedLater))
                        LabeledContent("変換中に消してから確定", value: String(total.erasedBefore))
                        LabeledContent("確定せずに離れた変換", value: String(total.left))
                        LabeledContent("変換に入ったキーの数", value: String(total.keys))
                    }
                    .monospacedDigit()
                }
            }
        }
        .navigationTitle("使用回数")
        .toolbar {
            ShareLink(item: UseCountRow.shareText(rows)) { Label("送る", systemImage: "square.and.arrow.up") }
                .disabled(rows.isEmpty)
        }
        .refreshable { rows = store?.read() ?? [] }
        .onAppear { rows = store?.read() ?? [] }
    }
}

private extension Array where Element: Hashable {
    func uniqued() -> Self {
        var seen: Set<Element> = []
        return filter { seen.insert($0).inserted }
    }
}
