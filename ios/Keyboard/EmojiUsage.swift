import Foundation

struct EmojiUsage: Codable {
    private struct Use: Codable {
        let text: String
        var count: Int
    }

    private static let storageKey = "emojiUsage"
    static let limit = 32
    private var uses: [Use] = []
    private var preferred: [String: String] = [:]

    var frequent: [String] {
        // Swift's sort is stable, so more recent choices win ties.
        uses.sorted { $0.count > $1.count }.map(\.text)
    }

    func preferredText(for base: String) -> String { preferred[base] ?? base }

    mutating func inserted(_ text: String, base: String) {
        var count = 0
        if let index = uses.firstIndex(where: { $0.text == text }) {
            count = uses.remove(at: index).count
        }
        uses.insert(Use(text: text, count: count == Int.max ? count : count + 1), at: 0)
        if uses.count > Self.limit { uses.removeLast() }
        preferred[base] = text == base ? nil : text
    }

    static func load(from defaults: UserDefaults = .standard) -> Self {
        guard let data = defaults.data(forKey: storageKey),
              let usage = try? JSONDecoder().decode(Self.self, from: data) else { return Self() }
        return usage
    }

    func save(to defaults: UserDefaults = .standard) {
        if let data = try? JSONEncoder().encode(self) { defaults.set(data, forKey: Self.storageKey) }
    }
}

enum KeyboardCommitKey {
    case enter, emoji

    enum Action {
        case commit, newline, none
    }

    func action(isComposing: Bool) -> Action {
        if isComposing { return .commit }
        return self == .enter ? .newline : .none
    }
}
