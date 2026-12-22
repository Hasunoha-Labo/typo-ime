import CoreText
import Foundation

enum EmojiCategory: String, CaseIterable, Sendable {
    case frequent
    case people
    case nature
    case food
    case activity
    case travel
    case objects
    case symbols
    case flags

    init?(unicodeGroup: Substring) {
        switch unicodeGroup {
        case "Smileys & Emotion", "People & Body": self = .people
        case "Animals & Nature": self = .nature
        case "Food & Drink": self = .food
        case "Activities": self = .activity
        case "Travel & Places": self = .travel
        case "Objects": self = .objects
        case "Symbols": self = .symbols
        case "Flags": self = .flags
        default: return nil
        }
    }
}

struct Emoji: Equatable, Sendable {
    let text: String
    let name: String

    fileprivate var hasTone: Bool {
        text.unicodeScalars.contains(where: Self.isTone)
    }

    fileprivate var withoutToneOrPresentation: String {
        String(String.UnicodeScalarView(text.unicodeScalars.filter { !Self.isTone($0) && $0.value != 0xfe0f }))
    }

    private static func isTone(_ scalar: Unicode.Scalar) -> Bool {
        (0x1f3fb...0x1f3ff).contains(scalar.value)
    }
}

struct EmojiCatalog: Sendable {
    private var groups: [EmojiCategory: [Emoji]] = [:]
    private var emoji: [String: Emoji] = [:]
    private var tones: [String: [Emoji]] = [:]
    private var bases: [String: String] = [:]

    // Unicode uses different sequences for the unmodified forms of these paired emoji.
    private static let pairedBases = [
        "🫱‍🫲": "🤝",
        "👩‍🤝‍👩": "👭", "👩‍🤝‍👨": "👫", "👨‍🤝‍👨": "👬",
        "🧑‍❤‍💋‍🧑": "💏", "🧑‍❤‍🧑": "💑",
        "🧑‍🐰‍🧑": "👯", "👨‍🐰‍👨": "👯‍♂", "👩‍🐰‍👩": "👯‍♀",
        "🧑‍🫯‍🧑": "🤼", "👨‍🫯‍👨": "🤼‍♂", "👩‍🫯‍👩": "🤼‍♀",
    ]

    init(_ data: String, order: String = "", canDraw: (String) -> Bool) {
        var category: EmojiCategory?
        var baseTexts: [String: String] = [:]
        var variants: [(EmojiCategory, Emoji)] = []
        var unicodeOrder: [String] = []
        for line in data.split(separator: "\n") {
            if line.hasPrefix("# group: ") {
                category = EmojiCategory(unicodeGroup: line.dropFirst("# group: ".count))
                continue
            }
            guard let category, line.first != "#",
                  let row = line.split(separator: ";", maxSplits: 1).last,
                  row.hasPrefix(" fully-qualified "),
                  let comment = row.split(separator: "#", maxSplits: 1).last else { continue }
            let fields = comment.split(separator: " ", maxSplits: 2)
            guard fields.count == 3 else { continue }
            let text = String(fields[0])
            let item = Emoji(text: text, name: String(fields[2]))
            let hasTone = item.hasTone
            if !hasTone, !order.isEmpty { unicodeOrder.append(text) }
            guard canDraw(text) else { continue }
            emoji[text] = item
            if hasTone {
                variants.append((category, item))
            } else {
                groups[category, default: []].append(item)
                baseTexts[item.withoutToneOrPresentation] = text
            }
        }
        for (category, item) in variants {
            let key = item.withoutToneOrPresentation
            if let base = baseTexts[Self.pairedBases[key] ?? key] {
                tones[base, default: []].append(item)
                bases[item.text] = base
            } else {
                groups[category, default: []].append(item)
            }
        }
        if !order.isEmpty { applyOrder(order, unicodeOrder: unicodeOrder) }
    }

    /// A span refers to the unfiltered Unicode order so missing glyphs never break its endpoints.
    private mutating func applyOrder(_ data: String, unicodeOrder: [String]) {
        let indices = Dictionary(uniqueKeysWithValues: unicodeOrder.enumerated().map { ($0.element, $0.offset) })
        var ordered: [EmojiCategory: [Emoji]] = [:]
        var placed: Set<String> = []
        var category: EmojiCategory?
        for line in data.split(separator: "\n") where line.first != "#" {
            if let heading = EmojiCategory(rawValue: String(line)) {
                category = heading
                continue
            }
            guard let category else { continue }
            for span in line.split(separator: " ") {
                let ends = span.split(separator: "…", maxSplits: 1)
                guard let first = ends.first, let last = ends.last,
                      let start = indices[String(first)], let end = indices[String(last)], start <= end else { continue }
                for text in unicodeOrder[start...end] {
                    if let item = emoji[text], placed.insert(text).inserted {
                        ordered[category, default: []].append(item)
                    }
                }
            }
        }
        for tab in EmojiCategory.allCases {
            groups[tab] = (ordered[tab] ?? []) + self[tab].filter { !placed.contains($0.text) }
        }
    }

    subscript(category: EmojiCategory) -> [Emoji] { groups[category] ?? [] }
    subscript(text: String) -> Emoji? { emoji[text] }

    func base(of text: String) -> String { bases[text] ?? text }

    func hasToneChoices(for text: String) -> Bool { tones[base(of: text)] != nil }

    func toneChoices(for text: String) -> [Emoji] {
        let base = base(of: text)
        guard let item = emoji[base], let variants = tones[base] else { return [] }
        return [item] + variants
    }

    static func canPrewarm(keyboardVisible: Bool, keysReady: Bool, decoderReady: @autoclosure () -> Bool) -> Bool {
        keyboardVisible && keysReady && decoderReady()
    }

    static func bundled() -> Self {
        autoreleasepool {
            let url = Bundle.main.url(forResource: "emoji-test", withExtension: "txt")
            let data = url.flatMap { try? String(contentsOf: $0, encoding: .utf8) } ?? ""
            let orderURL = Bundle.main.url(forResource: "emoji-order", withExtension: "txt")
            let order = orderURL.flatMap { try? String(contentsOf: $0, encoding: .utf8) } ?? ""
            let font = CTFontCreateWithName("AppleColorEmoji" as CFString, 28, nil)
            let flags = CTFontGetSymbolicTraits(font)
            return Self(data, order: order) { flags.contains(.traitColorGlyphs) && drawsAsEmoji($0, font: font) }
        }
    }

    // Couples can use overlaid glyphs. A decomposed sequence advances farther than one emoji,
    // while an unsupported tag flag can have the right advance but include empty glyphs.
    static func drawsAsEmoji(_ text: String, font: CTFont) -> Bool {
        let string = NSAttributedString(string: text, attributes: [
            NSAttributedString.Key(kCTFontAttributeName as String): font,
        ])
        let line = CTLineCreateWithAttributedString(string)
        let runs = CTLineGetGlyphRuns(line) as! [CTRun]
        guard runs.count == 1, let run = runs.first,
              CTLineGetTypographicBounds(line, nil, nil, nil) <= CTFontGetSize(font) * 1.25,
              let actualFont = (CTRunGetAttributes(run) as NSDictionary)[kCTFontAttributeName] else { return false }
        let runFont = actualFont as! CTFont
        guard CTFontCopyPostScriptName(runFont) == CTFontCopyPostScriptName(font) else { return false }
        let count = CTRunGetGlyphCount(run)
        guard count > 0 else { return false }
        var glyphs = [CGGlyph](repeating: 0, count: count)
        CTRunGetGlyphs(run, CFRange(location: 0, length: count), &glyphs)
        guard !glyphs.contains(0) else { return false }
        var bounds = [CGRect](repeating: .zero, count: count)
        CTFontGetBoundingRectsForGlyphs(runFont, .horizontal, glyphs, &bounds, count)
        return bounds.allSatisfy { !$0.isEmpty }
    }
}
