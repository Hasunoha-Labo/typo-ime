import CoreGraphics
import Foundation

/// The iPhone keyboard from `typo-ime export-ios` (keyboard.rs): key-pitch units with the origin
/// at the top left of the panel, candidate strip included. See docs/api.md.
struct KeyboardLayout: Decodable {
    let name: String
    let version: Int
    let width: Double
    let height: Double
    let strip: Double
    let layers: [String: [Key]]

    static let bundled: KeyboardLayout = {
        guard let url = Bundle.main.url(forResource: "layout", withExtension: "json"),
              let data = try? Data(contentsOf: url),
              let layout = try? JSONDecoder().decode(KeyboardLayout.self, from: data)
        else { fatalError("layout.json is missing from the keyboard bundle") }
        return layout
    }()
}

struct Key: Decodable, Hashable {
    enum Kind: String, Decodable {
        case char, shift, backspace, space, enter, layer, globe, inert
    }

    let id: String
    let label: String
    let kind: Kind
    let cap: UnitRect
    let hit: UnitRect

    var opensEmoji: Bool { id == "emoji" }

    /// Characters, space, return, and emoji follow the finger until it lifts. The rest act at once.
    var firesOnRelease: Bool { kind == .char || kind == .space || kind == .enter || opensEmoji }

    /// The globe and the microphone sit below the letters, where iOS draws its own pair for a
    /// custom keyboard on iPhones without a home button.
    var isInBar: Bool { kind == .globe || id == "mic" }
}

struct UnitRect: Decodable, Hashable {
    let x: Double
    let y: Double
    let w: Double
    let h: Double

    init(from decoder: Decoder) throws {
        var values = try decoder.unkeyedContainer()
        x = try values.decode(Double.self)
        y = try values.decode(Double.self)
        w = try values.decode(Double.self)
        h = try values.decode(Double.self)
    }

    var maxY: Double { y + h }

    func contains(_ point: CGPoint) -> Bool {
        x <= point.x && point.x < x + w && y <= point.y && point.y < y + h
    }

    func scaled(x xScale: CGFloat, y yScale: CGFloat) -> CGRect {
        CGRect(x: x * xScale, y: y * yScale, width: w * xScale, height: h * yScale)
    }
}

/// Points per layout unit, across and down, for a keyboard view of a given width.
struct KeyboardMetrics {
    /// Under a custom keyboard on an iPhone without a home button, iOS draws its own 75 pt bar
    /// with the globe and the microphone (measured in the iOS 27.0 simulator). That is 4 pt more
    /// than the built-in keyboard leaves under its bottom row, so with the view ending at the bar
    /// the letter rows sit exactly where the built-in keyboard draws them and the bottom row is
    /// cut 4 pt short.
    static let systemBarHeight: CGFloat = 75
    /// In landscape the built-in keyboard keeps its rows 40 pt apart however wide the screen is
    /// (iOS 27.0 simulator, 844 x 390 pt).
    static let landscapeRowPitch: CGFloat = 40

    let x: CGFloat
    let y: CGFloat
    let height: CGFloat
    /// The view width that fonts and corners are sized from: the real width in portrait, and in
    /// landscape the width at which portrait keys would be as tall as the shorter rows.
    let textWidth: CGFloat

    /// Portrait scales the measured layout with the width, as before. In landscape (a compact
    /// height) the width still sets the key widths, but the rows take the built-in pitch, and the
    /// view ends at the bottom row, because iOS puts its globe and microphone beside the keys
    /// instead of below them.
    init(layout: KeyboardLayout, width: CGFloat, compactHeight: Bool, showsBar: Bool) {
        x = width / layout.width
        if compactHeight {
            y = min(x, Self.landscapeRowPitch / layout.rowPitch)
            height = (showsBar ? layout.height : layout.lettersBottom) * y
        } else {
            y = x
            height = layout.height * y - (showsBar ? 0 : Self.systemBarHeight)
        }
        textWidth = layout.width * y
    }
}

extension KeyboardLayout {
    /// The distance between the tops of two letter rows.
    var rowPitch: Double {
        let tops = Set(layers.values.joined().filter { !$0.isInBar }.map(\.cap.y)).sorted()
        return tops.count > 1 ? tops[1] - tops[0] : 1
    }

    /// The bottom of the lowest key outside the bar.
    var lettersBottom: Double {
        layers.values.joined().filter { !$0.isInBar }.map(\.cap.maxY).max() ?? height
    }
}
