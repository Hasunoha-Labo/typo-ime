import Foundation
import Testing
@testable import KeyboardCore
@testable import LearningResetUI
@testable import Trials

@Suite @MainActor struct LearningResetTests {
    @Test func appearanceAppliesOnlyConfirmationAndDoesNotRelearnPriorFronts() async throws {
        let root = URL(filePath: #filePath).deletingLastPathComponent().appending(path: "../..").standardizedFileURL
        let group = URL.temporaryDirectory.appending(path: "typo-reset-\(UUID())")
        try FileManager.default.createDirectory(at: group, withIntermediateDirectories: true)
        defer {
            let trash = Process()
            trash.executableURL = URL(filePath: "/usr/bin/trash")
            trash.arguments = ["-s", group.path]
            if (try? trash.run()) != nil { trash.waitUntilExit() }
        }
        let reset = LearningReset(group: { group })
        let dir = group.appending(path: "Learning")
        let pool = LocalDecoder.Appearances(request: reset)
        func client() -> LocalDecoder {
            LocalDecoder(path: root.appending(path: "data/lexicon/mozc.tlex").path, learning: dir, appearances: pool)
        }
        let input = CompositionInput(showShift: { _ in }, willType: {}, didType: { _ in },
                                     didInsert: { _, _ in }, didFinish: {})
        let composer = Composer(client: nil, table: bundledTable)
        let layout = try JSONDecoder().decode(KeyboardLayout.self, from: Data(contentsOf: root.appending(path: "ios/Keyboard/layout.json")))
        let buttons = Dictionary(uniqueKeysWithValues: LearningReset.Action.allCases.map { action in
            LearningReset.Action.button(for: action, respondToLearningReset: { pressed in
                #expect(throws: Never.self) { try pressed.respond(to: reset) }
            }) { title, _, press in (title, press) }
        })
        let cancel = try #require(buttons["キャンセル"])
        let confirm = try #require(buttons["リセット"])
        func appear() async throws -> LocalDecoder {
            let decoder = client()
            input.prepareAppearance(composer, using: { decoder }, notice: { _ in })
            _ = try await decoder.decode([], final: false, commit: false)
            return decoder
        }
        let old = try await appear()
        old.learn(reading: "こうじ", surface: "学習確認", gap: 30_000)
        old.saveLearning()
        _ = try await old.decode([], final: false, commit: false)
        let file = dir.appending(path: "learning.json")
        let taught = try Data(contentsOf: file)
        cancel()
        #expect(reset.read() == nil)
        for size in [0, 35, 36, 37] {
            try Data(repeating: 0xff, count: size).write(to: group.appending(path: "learning-reset"))
            _ = try await appear()
            #expect(try Data(contentsOf: file) == taught)
        }
        for remaining in [0, 1, 2] {
            for key in "kyouhaamegafurunodekasawomotteiku" {
                let cap = try #require(layout.layers["ja"]?.first { $0.id == String(key) }?.cap)
                composer.type(Tap(key: String(key), x: cap.x + cap.w / 2, y: cap.y + cap.h / 2)) { _ in }
            }
            let deadline = Date().addingTimeInterval(25)
            while composer.current == nil && Date() < deadline { try await Task.sleep(for: .milliseconds(5)) }
            await composer.settledList()
            let fronts = composer.choices.enumerated().filter { $0.element.isFront && $0.element.enabled }
            let choice = try #require(fronts.dropLast(remaining).last)
            #expect(composer.choose(choice.offset) == choice.element.text)
            while composer.isComposing { composer.backspace() }
            confirm()
            let request = try #require(reset.read())
            cancel()
            #expect(reset.read() == request)
            let next = try await appear()
            composer.type(Tap(key: "a", x: 0, y: 0)) { _ in }
            next.saveLearning()
            _ = try await next.decode([], final: false, commit: false)
            let stored = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
            #expect((stored["entries"] as? [Any])?.isEmpty == true)
            composer.backspace()
        }
    }
}
