import Foundation

struct UseCountKey: Codable, Hashable {
    let definition: Int
    let build: String
    let live: Bool
    let autoCommit: Bool
    let day: String

    init(build: String, live: Bool, autoCommit: Bool, day: String) {
        definition = 1
        self.build = build
        self.live = live
        self.autoCommit = autoCommit
        self.day = day
    }

    private static func dayFormat(in timeZone: TimeZone) -> Date.ISO8601FormatStyle {
        Date.ISO8601FormatStyle(timeZone: timeZone).year().month().day().dateSeparator(.dash)
    }

    static func day(at date: Date, in timeZone: TimeZone) -> String {
        date.formatted(dayFormat(in: timeZone))
    }

    static func span(from first: String, through last: String) -> Int {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .gmt
        let format = dayFormat(in: calendar.timeZone)
        guard let start = try? format.parse(first), let end = try? format.parse(last) else { return 0 }
        return (calendar.dateComponents([.day], from: start, to: end).day ?? 0) + 1
    }
}

struct UseCounts: Equatable {
    var commits = 0
    var erasedAfter = 0
    var pickedLater = 0
    var erasedBefore = 0
    var left = 0
    var keys = 0

    mutating func add(_ other: Self) {
        commits += other.commits
        erasedAfter += other.erasedAfter
        pickedLater += other.pickedLater
        erasedBefore += other.erasedBefore
        left += other.left
        keys += other.keys
    }
}

struct UseCountRow: Codable, Equatable {
    let key: UseCountKey
    var counts: UseCounts

    private enum CodingKeys: String, CodingKey {
        case commits, erasedAfter, pickedLater, erasedBefore, left, keys
    }

    init(key: UseCountKey, counts: UseCounts = UseCounts()) {
        self.key = key
        self.counts = counts
    }

    init(from decoder: Decoder) throws {
        key = try UseCountKey(from: decoder)
        let values = try decoder.container(keyedBy: CodingKeys.self)
        counts = try UseCounts(
            commits: values.decode(Int.self, forKey: .commits),
            erasedAfter: values.decode(Int.self, forKey: .erasedAfter),
            pickedLater: values.decode(Int.self, forKey: .pickedLater),
            erasedBefore: values.decode(Int.self, forKey: .erasedBefore),
            left: values.decode(Int.self, forKey: .left),
            keys: values.decode(Int.self, forKey: .keys)
        )
    }

    func encode(to encoder: Encoder) throws {
        try key.encode(to: encoder)
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(counts.commits, forKey: .commits)
        try values.encode(counts.erasedAfter, forKey: .erasedAfter)
        try values.encode(counts.pickedLater, forKey: .pickedLater)
        try values.encode(counts.erasedBefore, forKey: .erasedBefore)
        try values.encode(counts.left, forKey: .left)
        try values.encode(counts.keys, forKey: .keys)
    }

    private var fields: [String] {
        [String(key.definition), key.build, String(key.live), String(key.autoCommit), key.day]
    }

    var filename: String {
        Data(fields.joined(separator: "\t").utf8).base64EncodedString()
            .replacingOccurrences(of: "/", with: "_") + ".json"
    }

    static func shareText(_ rows: [Self]) -> String {
        let header = "definition\tbuild\tlive\tautoCommit\tday\tcommits\terasedAfter\tpickedLater\terasedBefore\tleft\tkeys"
        return ([header] + rows.map { row in
            let counts = row.counts
            return (row.fields + [
                counts.commits, counts.erasedAfter, counts.pickedLater, counts.erasedBefore, counts.left, counts.keys
            ].map(String.init)).joined(separator: "\t")
        }).joined(separator: "\n")
    }
}

struct UseCountStore {
    let root: URL

    init(root: URL) {
        self.root = root
    }

    init?(appBundleID: String) {
        guard let group = FileManager.default.containerURL(
            forSecurityApplicationGroupIdentifier: AppGroup.identifier(appBundleID: appBundleID)
        ) else { return nil }
        self.init(root: group.appendingPathComponent("counts", isDirectory: true))
    }

    func add(_ delta: UseCountRow) throws {
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let url = root.appendingPathComponent(delta.filename)
        var row = UseCountRow(key: delta.key)
        do {
            row = try JSONDecoder().decode(UseCountRow.self, from: Data(contentsOf: url))
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
            // First increment for this row.
        }
        row.counts.add(delta.counts)
        try JSONEncoder().encode(row).write(to: url, options: .atomic)
    }

    func read() -> [UseCountRow] {
        let urls = (try? FileManager.default.contentsOfDirectory(
            at: root, includingPropertiesForKeys: nil, options: .skipsHiddenFiles
        )) ?? []
        return urls.filter { $0.pathExtension == "json" }.compactMap { url in
            guard let data = try? Data(contentsOf: url) else { return nil }
            return try? JSONDecoder().decode(UseCountRow.self, from: data)
        }.sorted {
            let a = $0.key
            let b = $1.key
            return (a.definition, a.build, a.live ? 1 : 0, a.autoCommit ? 1 : 0, a.day)
                < (b.definition, b.build, b.live ? 1 : 0, b.autoCommit ? 1 : 0, b.day)
        }
    }
}

final class UseCountWriter: @unchecked Sendable {
    private let queue = DispatchQueue(label: "TypoIME.counts", qos: .utility)
    private let makeStore: @Sendable () -> UseCountStore?
    private let taskIsLive: @Sendable (Date) -> Bool
    private lazy var store = makeStore()

    init(store: @escaping @Sendable () -> UseCountStore?, taskIsLive: @escaping @Sendable (Date) -> Bool) {
        makeStore = store
        self.taskIsLive = taskIsLive
    }

    func enqueue(_ row: UseCountRow, at date: Date) {
        queue.async {
            guard !self.taskIsLive(date) else { return }
            try? self.store?.add(row)
        }
    }

    func drain() async {
        await withCheckedContinuation { continuation in
            queue.async { continuation.resume() }
        }
    }
}

@MainActor
public final class UseCountRecorder {
    private var lastCommit: String?
    private var erasedInComposition = false

    private let record: (UseCounts) -> Void

    init(record: @escaping (UseCounts) -> Void) {
        self.record = record
    }

    public func typed() { record(UseCounts(keys: 1)) }

    public func committed(_ text: String, candidate: Int?) {
        let delta = UseCounts(commits: 1, pickedLater: (candidate ?? 0) > 0 ? 1 : 0,
                              erasedBefore: erasedInComposition ? 1 : 0)
        lastCommit = text.isEmpty ? nil : text
        erasedInComposition = false
        record(delta)
    }

    public func backspaceInComposition() { erasedInComposition = true }

    public func backspaceOutside(before: () -> String?) {
        guard let lastCommit, before()?.hasSuffix(lastCommit) == true else { return }
        self.lastCommit = nil
        record(UseCounts(erasedAfter: 1))
    }

    public func abandoned() {
        endAppearance()
        record(UseCounts(left: 1))
    }

    public func endAppearance() {
        lastCommit = nil
        erasedInComposition = false
    }
}
