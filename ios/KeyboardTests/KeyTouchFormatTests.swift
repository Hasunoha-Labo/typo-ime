import Foundation
import Testing
@testable import Trials

@Test func keyTouchPointsRoundTripLegacyEmptyAndPopulatedCompositions() throws {
    let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    defer { _ = try? FileManager.default.trashItem(at: root, resultingItemURL: nil) }
    let old = #"{"id":"old","received_at":"2026-12-02T00:00:00Z","prompt_id":"g001","prompt":"か","reading":"か","grip":"two-thumbs","keyboard":"typo","mode":"fix","text":"か","elapsed_ms":150,"deletions":0,"backspace_enabled":true,"taps":[{"key":"k","x":7,"y":3,"t":0,"down_t":null,"up_t":0}],"compositions":[{"text":"か","end":"enter","keys":1,"typed":1,"backspaces":0,"whole":true}],"client":{"model":"test","system":"test","build":"test"},"game":{"round":"test","course":1,"category":"chat","position":1,"outcome":"matched","exact":true}}"#
    let empty = old.replacingOccurrences(of: #""whole":true}"#, with: #""whole":true,"key_touches":[]}"#)
    let new = empty.replacingOccurrences(of: #""key_touches":[]"#, with: #""key_touches":[{"key":"enter","phase":"applied","x":9,"y":7,"bottom_y":6.4,"t":150}]"#)
    let store = TrialStore(url: root.appending(path: "read.jsonl"))
    try ([old, empty, new].joined(separator: "\n")).write(to: store.url, atomically: true, encoding: .utf8)
    let records = store.records()
    try #require(records.count == 3)
    let output = TrialStore(url: root.appending(path: "export.jsonl"))
    for record in records { try output.append(record) }
    let rows = try String(contentsOf: output.url, encoding: .utf8).split(separator: "\n").map {
        try #require(JSONSerialization.jsonObject(with: Data($0.utf8)) as? [String: Any])
    }
    func points(_ row: [String: Any]) -> NSArray? {
        (row["compositions"] as? [[String: Any]])?.first?["key_touches"] as? NSArray
    }
    let expected = try #require(JSONSerialization.jsonObject(with: Data(new.utf8)) as? [String: Any])
    #expect(points(rows[0]) == nil)
    #expect(points(rows[1]) == NSArray())
    #expect(points(rows[2]) == points(expected))

    let oldURL = root.appending(path: "old.jsonl")
    let newURL = root.appending(path: "new.jsonl")
    try old.write(to: oldURL, atomically: true, encoding: .utf8)
    try new.write(to: newURL, atomically: true, encoding: .utf8)
    let oldReport = GameReport.text(files: [oldURL.path])
    #expect(oldReport.contains("Typo 日本語"))
    #expect(GameReport.text(files: [newURL.path]) == oldReport)
}
