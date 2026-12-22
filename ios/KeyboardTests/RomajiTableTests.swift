import Foundation
import Testing
@testable import KeyboardCore

let testsDir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()

/// The table the keyboard bundles, read from the source tree since the tests run outside it.
let bundledTable: RomajiTable = {
    let url = testsDir.deletingLastPathComponent().appending(path: "Keyboard/romaji.tsv")
    return RomajiTable(tsv: try! String(contentsOf: url, encoding: .utf8))
}()

private struct Case: Decodable {
    let keys: String
    let final: Bool
    let display: String
    let pending: String
    let ends: [Int]
}

@Test func composesLikeTheRustTable() throws {
    let url = testsDir.appending(path: "romaji_cases.json")
    let data = try #require(try? Data(contentsOf: url), "run: just ios-test")
    let cases = try JSONDecoder().decode([Case].self, from: data)
    #expect(cases.count > 10_000)
    var mismatches: [String] = []
    for c in cases {
        let got = bundledTable.compose(c.keys, final: c.final)
        let ends = got.chunks.map(\.end)
        if got.display != c.display || got.pending != c.pending || ends != c.ends {
            mismatches.append("\(c.keys) final=\(c.final): \(got.display) \(got.pending) \(ends) != \(c.display) \(c.pending) \(c.ends)")
        }
    }
    #expect(mismatches.isEmpty, "\(mismatches.count) mismatches, first: \(mismatches.prefix(5))")
}

@Test(arguments: [
    ("かいし", "kais", 1), ("かいし", "kaish", 1), ("かいし", "kaisi", 0), ("かいし", "kaishi", 0),
    ("しゃしん", "syas", 2), ("しゃしん", "shash", 2), ("しゃしん", "shasinn", 0),
    ("ともだち", "tomodat", 1), ("ともだち", "tomodach", 1),
    ("なつ", "nat", 1), ("なつ", "nats", 1), ("なつ", "natu", 0),
    ("じかん", "z", 4), ("じかん", "jik", 2), ("じゃん", "j", 2), ("じゃん", "zy", 2), ("じゃん", "zya", 1),
    ("ふゆ", "f", 3), ("ふゆ", "h", 3), ("ふゆ", "huyu", 0),
    ("がっこう", "gak", 3), ("がっこう", "gakk", 2),
    ("ほん", "hon", 0), ("ほん", "honn", 0), ("ほん", "hona", nil),
    ("かいし", "kaisy", nil), ("かいし", "kaisu", nil)
] as [(String, String, Int?)])
func theShortestContinuationUsesEveryValidRomajiSpelling(reading: String, keys: String, expected: Int?) {
    #expect(bundledTable.remainingKeys(for: reading, after: bundledTable.compose(keys, final: false)) == expected)
}
