import Foundation

/// What the collection screen gives for a saved prompt. Every reward comes from the count of saves,
/// the day and the setup's progress, never from the text, its timing or its deletions, so it cannot
/// push the typist to type faster, cleaner or toward the prompt.
enum Rarity: Int, CaseIterable, Codable, Comparable {
    case normal, rare, superRare, ultraRare

    static func < (a: Rarity, b: Rarity) -> Bool { a.rawValue < b.rawValue }

    var label: String {
        switch self {
        case .normal: "N"
        case .rare: "R"
        case .superRare: "SR"
        case .ultraRare: "UR"
        }
    }

    var name: String {
        switch self {
        case .normal: "ノーマル"
        case .rare: "レア"
        case .superRare: "スーパーレア"
        case .ultraRare: "ウルトラレア"
        }
    }

    /// Percent of drops.
    var weight: Int {
        switch self {
        case .normal: 62
        case .rare: 27
        case .superRare: 9
        case .ultraRare: 2
        }
    }
}

struct Sticker: Identifiable, Equatable {
    let id: String
    let emoji: String
    let name: String
    let rarity: Rarity

    static func draw(using generator: inout some RandomNumberGenerator) -> Sticker {
        var roll = Int.random(in: 0..<Rarity.allCases.map(\.weight).reduce(0, +), using: &generator)
        let rarity = Rarity.allCases.first { rarity in
            roll -= rarity.weight
            return roll < 0
        } ?? .normal
        return all.filter { $0.rarity == rarity }.randomElement(using: &generator)!
    }

    static func named(_ id: String) -> Sticker? { all.first { $0.id == id } }

    // No emoji drawn on a background of its own, such as 🎆: the book draws the stickers not yet
    // collected in black, and that one would be a black square.
    static let all: [Sticker] = [
        ("onigiri", "🍙", "おにぎり"), ("dango", "🍡", "だんご"), ("donut", "🍩", "ドーナツ"),
        ("cookie", "🍪", "クッキー"), ("cupcake", "🧁", "カップケーキ"), ("strawberry", "🍓", "いちご"),
        ("peach", "🍑", "もも"), ("cherry", "🍒", "さくらんぼ"), ("lemon", "🍋", "レモン"),
        ("kiwi", "🥝", "キウイ"), ("watermelon", "🍉", "すいか"), ("grapes", "🍇", "ぶどう"),
        ("chick", "🐣", "ひよこ"), ("frog", "🐸", "カエル"), ("hamster", "🐹", "ハムスター"),
        ("rabbit", "🐰", "うさぎ"), ("panda", "🐼", "パンダ"), ("koala", "🐨", "コアラ"),
        ("penguin", "🐧", "ペンギン"), ("fox", "🦊", "キツネ"), ("bear", "🐻", "クマ"),
        ("cat", "🐱", "ネコ"), ("dog", "🐶", "イヌ"), ("pig", "🐷", "ブタ"),
    ].map { Sticker(id: $0.0, emoji: $0.1, name: $0.2, rarity: .normal) } + [
        ("octopus", "🐙", "タコ"), ("butterfly", "🦋", "チョウ"), ("dolphin", "🐬", "イルカ"),
        ("parrot", "🦜", "インコ"), ("flamingo", "🦩", "フラミンゴ"), ("mushroom", "🍄", "キノコ"),
        ("sunflower", "🌻", "ひまわり"), ("balloon", "🎈", "ふうせん"), ("guitar", "🎸", "ギター"),
        ("skate", "🛼", "ローラースケート"), ("kite", "🪁", "たこあげ"), ("dice", "🎲", "サイコロ"),
        ("teddy", "🧸", "テディベア"), ("sushi", "🍣", "おすし"),
    ].map { Sticker(id: $0.0, emoji: $0.1, name: $0.2, rarity: .rare) } + [
        ("dragon", "🐉", "ドラゴン"), ("trex", "🦖", "ティラノ"), ("rocket", "🚀", "ロケット"),
        ("ufo", "🛸", "UFO"), ("volcano", "🌋", "かざん"), ("rainbow", "🌈", "にじ"),
        ("alien", "👾", "エイリアン"),
    ].map { Sticker(id: $0.0, emoji: $0.1, name: $0.2, rarity: .superRare) } + [
        ("unicorn", "🦄", "ユニコーン"), ("crown", "👑", "おうかん"), ("gem", "💎", "ダイヤモンド"),
    ].map { Sticker(id: $0.0, emoji: $0.1, name: $0.2, rarity: .ultraRare) }
}

/// Level n starts after 300 + 100 (k - 1) experience for each level k below it.
struct Level: Equatable {
    let number: Int
    /// Experience past the start of this level, and what the next one takes.
    let into: Int
    let span: Int

    init(xp: Int) {
        var number = 1
        while Self.start(of: number + 1) <= xp { number += 1 }
        self.number = number
        into = xp - Self.start(of: number)
        span = Self.start(of: number + 1) - Self.start(of: number)
    }

    static func start(of level: Int) -> Int {
        let below = level - 1
        return 300 * below + 50 * below * (below - 1)
    }
}

enum Experience {
    static let perSave = 100
    static let perStage = 500
}

/// The 30 prompts of one keyboard, grip and mode. Not the protocol's round, which is all three
/// keyboards.
enum Milestone: Equatable {
    case count(Int)
    case stageClear

    init?(saved: Int, of total: Int) {
        if saved == total {
            self = .stageClear
        } else if saved > 0, saved.isMultiple(of: 10) {
            self = .count(saved)
        } else {
            return nil
        }
    }
}

/// The biggest moment of a save, which picks its confetti, sound and haptics.
enum Peak: Int, CaseIterable, Comparable {
    case save, rare, superRare, levelUp, ultraRare, stageClear

    static func < (a: Peak, b: Peak) -> Bool { a.rawValue < b.rawValue }

    init(_ rarity: Rarity) {
        switch rarity {
        case .normal: self = .save
        case .rare: self = .rare
        case .superRare: self = .superRare
        case .ultraRare: self = .ultraRare
        }
    }

    var confetti: Int { [24, 32, 44, 50, 64, 90][rawValue] }

    /// How long the celebration stays on screen.
    var seconds: Double { [1.6, 1.8, 2.2, 2.4, 2.8, 3.2][rawValue] }
}

struct Reward: Equatable {
    let sticker: Sticker
    /// Copies of the sticker the book holds now; 1 when it is new.
    let copies: Int
    let xp: Int
    let level: Level
    let leveledUp: Bool
    let streak: Int
    /// The first save of the day.
    let firstToday: Bool
    let milestone: Milestone?

    var isNew: Bool { copies == 1 }

    var peak: Peak {
        var peak = Peak(sticker.rarity)
        if leveledUp { peak = max(peak, .levelUp) }
        if milestone == .stageClear { peak = .stageClear }
        return peak
    }
}

/// Everything the screen has given, kept apart from the trials so that clearing them after a round
/// keeps the collection.
struct RewardBook: Codable, Equatable {
    private(set) var xp = 0
    private(set) var stages = 0
    private(set) var stickers: [String: Int] = [:]
    /// Saves per day, keyed by `day(of:in:)`.
    private(set) var days: [Int: Int] = [:]

    var level: Level { Level(xp: xp) }
    var collected: Int { stickers.count }

    func saves(on day: Int) -> Int { days[day] ?? 0 }

    /// Days in a row with a save, ending today, or yesterday while today has none yet.
    func streak(on today: Int) -> Int {
        var day = saves(on: today) > 0 ? today : today - 1
        var streak = 0
        while saves(on: day) > 0 {
            streak += 1
            day -= 1
        }
        return streak
    }

    /// `saved` is how many prompts the setup has saved, this one included.
    mutating func save(on day: Int, saved: Int, of total: Int, sticker: Sticker) -> Reward {
        let before = level
        let firstToday = saves(on: day) == 0
        let milestone = Milestone(saved: saved, of: total)
        var gained = Experience.perSave
        if milestone == .stageClear {
            gained += Experience.perStage
            stages += 1
        }
        xp += gained
        stickers[sticker.id, default: 0] += 1
        days[day, default: 0] += 1
        return Reward(
            sticker: sticker, copies: stickers[sticker.id]!, xp: gained, level: level,
            leveledUp: level.number > before.number, streak: streak(on: day), firstToday: firstToday,
            milestone: milestone
        )
    }

    static func day(of date: Date, in calendar: Calendar = .current) -> Int {
        calendar.ordinality(of: .day, in: .era, for: date) ?? 0
    }
}

struct RewardStore {
    let url: URL

    func load() -> RewardBook {
        guard let data = try? Data(contentsOf: url) else { return RewardBook() }
        return (try? JSONDecoder().decode(RewardBook.self, from: data)) ?? RewardBook()
    }

    func save(_ book: RewardBook) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONEncoder().encode(book).write(to: url, options: .atomic)
    }
}

/// How bright the field glows: by its length on a fixed scale, never against the prompt, so it
/// cannot show that a character is missing.
enum Charge {
    static let full = 24

    static func level(length: Int) -> Double {
        min(1, log(1 + Double(max(0, length))) / log(1 + Double(full)))
    }
}
