import CoreText
import CryptoKit
import Foundation
import Testing
@testable import KeyboardCore

private let keyboardDirectory = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().appending(path: "Keyboard")

private func unicodeData() throws -> String {
    try String(contentsOf: keyboardDirectory.appending(path: "emoji-test.txt"), encoding: .utf8)
}

private func sha256(_ data: Data) -> String {
    SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
}

@Test func emojiDataMatchesRecordedSources() throws {
    // These SHA-256 digests record the bundled Unicode Emoji 18.0 data and the
    // iOS 27.2 order recorded in the Japanese iPhone 17e simulator. On an
    // intentional update, verify the data diff against its source first.
    let unicode = try Data(contentsOf: keyboardDirectory.appending(path: "emoji-test.txt"))
    let order = try Data(contentsOf: keyboardDirectory.appending(path: "emoji-order.txt"))
    #expect(sha256(unicode) == "8f3735cda1f92a779d78af67cf86066bb1f07143dc22f2ac29394d9bc57ab21a")
    #expect(sha256(order) == "d2f18fb04d869b960b4198e7f871666dc3144f1f3eb8d14790a7553087a99a0d")
}

@Test func emojiCategoriesFollowKeyboardOrderAndUnicodeOrderWithinEach() throws {
    let catalog = EmojiCatalog(try unicodeData()) { _ in true }
    #expect(EmojiCategory.allCases == [.frequent, .people, .nature, .food, .activity, .travel, .objects, .symbols, .flags])
    #expect(Array(catalog[.people].prefix(3).map(\.text)) == ["😀", "😃", "😄"])
    #expect(catalog[.people].contains { $0.text == "🧑‍🚒" })
    for category in EmojiCategory.allCases.dropFirst() {
        #expect(!catalog[category].isEmpty)
    }
    #expect(catalog["🏻"] == nil)
    #expect(catalog["❤"] == nil)
    #expect(catalog["❤️"] != nil)
}

@Test func emojiVariantsCoverEveryFullyQualifiedEntry() throws {
    let data = try unicodeData()
    let catalog = EmojiCatalog(data) { _ in true }
    let items = EmojiCategory.allCases.flatMap { catalog[$0] }
    let displayed = items.flatMap { item in
        let choices = catalog.toneChoices(for: item.text)
        return choices.isEmpty ? [item.text] : choices.map(\.text)
    }
    let source = data.split(separator: "\n").compactMap {
        $0.contains("; fully-qualified ") ? $0.split(separator: "#").last?.split(separator: " ").first.map(String.init) : nil
    }
    #expect(displayed.sorted() == source.sorted())
    #expect(catalog.toneChoices(for: "👩‍⚕️").map(\.text) == ["👩‍⚕️", "👩🏻‍⚕️", "👩🏼‍⚕️", "👩🏽‍⚕️", "👩🏾‍⚕️", "👩🏿‍⚕️"])
    #expect(catalog.base(of: "👩🏽‍⚕️") == "👩‍⚕️")
    #expect(catalog.toneChoices(for: "🫱🏽‍🫲🏻").first?.text == "🤝")
    #expect(catalog.toneChoices(for: "🤝").count == 26)
    #expect(catalog.toneChoices(for: "👯‍♀️").contains { $0.text == "👩🏻‍🐰‍👩🏾" })
    #expect(catalog.toneChoices(for: "👯").contains { $0.text == "🧑🏻‍🐰‍🧑🏾" })
    #expect(catalog.toneChoices(for: "👯‍♂️").contains { $0.text == "👨🏻‍🐰‍👨🏾" })
    #expect(catalog.toneChoices(for: "😀").isEmpty)
}

@Test func emojiCatalogFiltersOutUndrawableBaseAndTone() throws {
    let catalog = EmojiCatalog(try unicodeData()) { !["😀", "👍🏿"].contains($0) }
    #expect(catalog[.people].first?.text == "😃")
    #expect(catalog["😀"] == nil)
    #expect(catalog["👍🏿"] == nil)
    #expect(catalog.toneChoices(for: "👍").map(\.text) == ["👍", "👍🏻", "👍🏼", "👍🏽", "👍🏾"])
}

@Test func emojiFontIncludesOverlaidCouplesAndMixedTones() throws {
    let font = CTFontCreateWithName("AppleColorEmoji" as CFString, 28, nil)
    let catalog = EmojiCatalog(try unicodeData()) { EmojiCatalog.drawsAsEmoji($0, font: font) }

    #expect(catalog[.people].contains { $0.text == "👩‍❤️‍👨" })
    #expect(catalog.toneChoices(for: "👩‍❤️‍👨").count == 26)
    #expect(catalog.toneChoices(for: "🤝").contains { $0.text == "🫱🏻‍🫲🏼" })
    #expect(catalog.toneChoices(for: "🤝").count == 26)
}

@Test func emojiFontRejectsFallbackAndDecomposedSequences() {
    let font = CTFontCreateWithName("AppleColorEmoji" as CFString, 28, nil)
    for text in ["😀", "🇯🇵", "1️⃣", "👩🏽‍⚕️", "👩‍❤️‍👨", "🫱🏻‍🫲🏼", "🏴\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}"] {
        #expect(EmojiCatalog.drawsAsEmoji(text, font: font), "\(text)")
    }
    for text in ["x", "\u{10FFFF}", "😀‍😀", "🇿🇿", "🏴\u{E007A}\u{E007A}\u{E007F}"] {
        #expect(!EmojiCatalog.drawsAsEmoji(text, font: font), "\(text)")
    }
}

@Test func emojiFrequencyAndToneRoundTripInLocalDefaults() throws {
    let suite = "EmojiTests.\(UUID())"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    var usage = EmojiUsage.load(from: defaults)
    #expect(usage.frequent.isEmpty)
    usage.inserted("👍🏽", base: "👍")
    usage.inserted("👍🏽", base: "👍")
    usage.inserted("😀", base: "😀")
    usage.inserted("😃", base: "😃")
    usage.save(to: defaults)
    var reopened = EmojiUsage.load(from: try #require(UserDefaults(suiteName: suite)))
    #expect(reopened.frequent == ["👍🏽", "😃", "😀"])
    #expect(reopened.preferredText(for: "👍") == "👍🏽")
    reopened.inserted("👍", base: "👍")
    #expect(reopened.preferredText(for: "👍") == "👍")
    #expect(reopened.frequent == ["👍🏽", "👍", "😃", "😀"])
}

@Test func emojiFrequencyKeepsAtMost32RecentlyUsedEmoji() throws {
    let catalog = EmojiCatalog(try unicodeData()) { _ in true }
    let texts = catalog[.people].prefix(33).map(\.text)
    var usage = EmojiUsage()
    for text in texts {
        usage.inserted(text, base: text)
    }
    #expect(usage.frequent == Array(texts.suffix(32).reversed()))
}

@MainActor
@Test func emojiKeyCommitsAsEnterWithoutSendingANewline() async {
    let composer = Composer(client: nil, table: bundledTable)
    for key in "shinbun" {
        composer.type(Tap(key: String(key), x: 0, y: 0)) { _ in }
    }
    #expect(composer.markedText == "しんぶn")
    let action = KeyboardCommitKey.emoji.action(isComposing: composer.isComposing)
    #expect(action == KeyboardCommitKey.enter.action(isComposing: composer.isComposing))
    if action == .commit {
        #expect(await composer.commit() == "しんぶん")
    }
    #expect(!composer.isComposing)
    #expect(KeyboardCommitKey.emoji.action(isComposing: composer.isComposing) == .none)
    #expect(KeyboardCommitKey.enter.action(isComposing: composer.isComposing) == .newline)
}

@Test func emojiKeyOpensThePanelOnAllSixLayers() throws {
    let ios = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
    let data = try Data(contentsOf: ios.appending(path: "Keyboard/layout.json"))
    let layout = try JSONDecoder().decode(KeyboardLayout.self, from: data)
    #expect(layout.layers.keys.sorted() == ["en", "en-numbers", "en-symbols", "ja", "ja-numbers", "ja-symbols"])
    for keys in layout.layers.values {
        #expect(keys.filter(\.opensEmoji).map(\.id) == ["emoji"])
    }
}

@Test func emojiPrewarmWaitsForTheShownKeyboardUsableKeysAndReadyDecoder() {
    #expect(!EmojiCatalog.canPrewarm(keyboardVisible: false, keysReady: true, decoderReady: true))
    #expect(!EmojiCatalog.canPrewarm(keyboardVisible: true, keysReady: false, decoderReady: true))
    #expect(!EmojiCatalog.canPrewarm(keyboardVisible: true, keysReady: true, decoderReady: false))
    #expect(EmojiCatalog.canPrewarm(keyboardVisible: true, keysReady: true, decoderReady: true))
}

@Test func emojiOrderFollowsTheRecordedIOS27Tabs() throws {
    let order = try String(contentsOf: keyboardDirectory.appending(path: "emoji-order.txt"), encoding: .utf8)
    let data = try unicodeData()
    let catalog = EmojiCatalog(data, order: order) { _ in true }
    let unicode = EmojiCatalog(data) { _ in true }

    let ordered = EmojiCategory.allCases.flatMap { catalog[$0].map(\.text) }
    let unordered = EmojiCategory.allCases.flatMap { unicode[$0].map(\.text) }
    #expect(ordered.sorted() == unordered.sorted())

    // This records displayed tab, cell and tone-option order with glyph filtering
    // disabled. Review the changed lists and their sources before updating it.
    let display = EmojiCategory.allCases.map { tab in
        ([tab.rawValue] + catalog[tab].map { entry in
            ([entry.text] + catalog.toneChoices(for: entry.text).map(\.text)).joined(separator: "\t")
        }).joined(separator: "\n")
    }.joined(separator: "\n")
    #expect(sha256(Data(display.utf8)) == "efdef0b24c630ff08463574dd7c77d40d8b5306854449b822f425c509e773684")
}

@Test func emojiOrderKeepsTheMiddleOfASpanWhenAnEndpointCannotDraw() throws {
    let catalog = EmojiCatalog(try unicodeData(), order: "symbols\n😀…😆") { $0 != "😀" }
    #expect(catalog[.symbols].prefix(4).map(\.text) == ["😃", "😄", "😁", "😆"])
    #expect(!catalog[.people].contains { $0.text == "😃" })
    #expect(catalog["😀"] == nil)
}
