import Foundation
import Testing
@testable import Trials

/// A seeded generator, so a run of draws is the same every time.
private struct SplitMix64: RandomNumberGenerator {
    var state: UInt64

    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
}

private func sticker(_ rarity: Rarity) -> Sticker { Sticker.all.first { $0.rarity == rarity }! }

@Test func levelsStartAtTheirThresholds() {
    #expect([0, 299, 300, 699, 700, 1199, 1200].map { Level(xp: $0).number } == [1, 1, 2, 2, 3, 3, 4])
    let level = Level(xp: 350)
    #expect(level.into == 50)
    #expect(level.span == 400)
}

@Test func drawsEveryStickerAtItsRaritysOdds() {
    #expect(Sticker.all.count == 48)
    #expect(Set(Sticker.all.map(\.id)).count == Sticker.all.count)
    var generator = SplitMix64(state: 7)
    var byRarity: [Rarity: Int] = [:]
    var seen: Set<String> = []
    let draws = 20_000
    for _ in 0..<draws {
        let drawn = Sticker.draw(using: &generator)
        byRarity[drawn.rarity, default: 0] += 1
        seen.insert(drawn.id)
    }
    #expect(seen.count == Sticker.all.count)
    for rarity in Rarity.allCases {
        let share = Double(byRarity[rarity] ?? 0) / Double(draws) * 100
        #expect(abs(share - Double(rarity.weight)) < 1, "\(rarity)")
    }
}

@Test func everySaveEarnsTheSameUntilTheStageIsClear() {
    var book = RewardBook()
    let first = book.save(on: 100, saved: 1, of: 30, sticker: sticker(.normal))
    #expect(first.xp == 100)
    #expect(first.isNew)
    #expect(first.firstToday)
    let again = book.save(on: 100, saved: 2, of: 30, sticker: sticker(.normal))
    #expect(again.xp == 100)
    #expect(again.copies == 2)
    #expect(!again.firstToday)
    #expect(book.save(on: 100, saved: 10, of: 30, sticker: sticker(.rare)).milestone == .count(10))
    let clear = book.save(on: 100, saved: 30, of: 30, sticker: sticker(.normal))
    #expect(clear.xp == 600)
    #expect(clear.milestone == .stageClear)
    #expect(book.stages == 1)
    #expect(book.xp == 900)
    #expect(book.saves(on: 100) == 4)
    #expect(book.collected == 2)
}

@Test func countsTheStreakOfDaysWithASave() {
    var book = RewardBook()
    for day in [10, 11, 12] { _ = book.save(on: day, saved: 1, of: 30, sticker: sticker(.normal)) }
    #expect(book.streak(on: 12) == 3)
    #expect(book.streak(on: 13) == 3)
    #expect(book.streak(on: 14) == 0)
    _ = book.save(on: 14, saved: 2, of: 30, sticker: sticker(.normal))
    #expect(book.streak(on: 14) == 1)
}

@Test func theBiggestMomentOfASaveLeads() {
    var book = RewardBook()
    _ = book.save(on: 1, saved: 1, of: 30, sticker: sticker(.normal))
    _ = book.save(on: 1, saved: 2, of: 30, sticker: sticker(.normal))
    let levelUp = book.save(on: 1, saved: 3, of: 30, sticker: sticker(.rare))
    #expect(levelUp.leveledUp)
    #expect(levelUp.peak == .levelUp)
    #expect(book.save(on: 1, saved: 4, of: 30, sticker: sticker(.ultraRare)).peak == .ultraRare)
    #expect(book.save(on: 1, saved: 30, of: 30, sticker: sticker(.ultraRare)).peak == .stageClear)
    #expect(book.save(on: 1, saved: 5, of: 30, sticker: sticker(.superRare)).peak == .superRare)
}

@Test func keepsTheBookWhenTheTrialsAreCleared() throws {
    let root = FileManager.default.temporaryDirectory.appending(path: "rewards-\(UUID().uuidString)")
    let rewards = RewardStore(url: root.appending(path: "support/rewards.json"))
    #expect(rewards.load() == RewardBook())
    var book = RewardBook()
    _ = book.save(on: 3, saved: 1, of: 30, sticker: sticker(.superRare))
    try rewards.save(book)

    let trials = TrialStore(url: root.appending(path: "trials.jsonl"))
    try trials.append(TrialRecord(
        id: "t1", at: Date(), prompt: Prompt(id: "p001", surface: "蚊", reading: "か"),
        grip: .twoThumbs, keyboard: .apple, mode: .fix, field: FieldLog(), log: nil,
        client: .init(model: "m", system: "s", build: "b")
    ))
    try trials.removeAll()
    #expect(rewards.load() == book)
}

@Test func theGlowSeesOnlyTheLength() {
    let levels = (0...40).map { Charge.level(length: $0) }
    #expect(levels.first == 0)
    #expect(zip(levels, levels.dropFirst()).allSatisfy { $0 <= $1 })
    #expect(levels[Charge.full - 1] < 1)
    #expect(levels[Charge.full...].allSatisfy { $0 == 1 })
}

@Test func everyMomentHasAPlayableSound() {
    for peak in Peak.allCases {
        let notes = Chime.notes(for: peak)
        #expect(!notes.isEmpty)
        let wav = Chime.wav(notes, sampleRate: 8_000)
        #expect(wav.prefix(4) == Data("RIFF".utf8))
        #expect(wav[8..<16] == Data("WAVEfmt ".utf8))
        let samples = (wav.count - 44) / 2
        let seconds = notes.map { $0.at + $0.length }.max()!
        #expect(samples == Int((seconds * 8_000).rounded(.up)))
        let loudest = stride(from: 44, to: wav.count, by: 2).map { i in
            abs(Int(Int16(littleEndian: wav[i..<i + 2].withUnsafeBytes { $0.loadUnaligned(as: Int16.self) })))
        }.max()!
        #expect(loudest > 0 && loudest < Int(Int16.max))
    }
}
