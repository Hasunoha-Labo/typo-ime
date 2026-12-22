import CoreText
import UIKit

/// Only view-owned images survive a draw. Shaping alone doesn't retain decoded emoji in Core Graphics.
enum EmojiRasterizer {
    private static let bitmapFont = EmojiBitmapFont(font: CTFontCreateWithName("AppleColorEmoji" as CFString, 32, nil))

    static func image(for text: String, size: CGFloat, scale: CGFloat) -> UIImage? {
        autoreleasepool {
            let font = CTFontCreateWithName("AppleColorEmoji" as CFString, size, nil)
            let attributed = NSAttributedString(string: text, attributes: [.init(kCTFontAttributeName as String): font])
            let line = CTLineCreateWithAttributedString(attributed)
            let runs = CTLineGetGlyphRuns(line) as! [CTRun]
            guard runs.count == 1, let run = runs.first else { return nil }
            let count = CTRunGetGlyphCount(run)
            guard (1...4).contains(count) else { return nil }
            var glyphs = [CGGlyph](repeating: 0, count: count)
            var positions = [CGPoint](repeating: .zero, count: count)
            var bounds = [CGRect](repeating: .zero, count: count)
            CTRunGetGlyphs(run, CFRange(location: 0, length: count), &glyphs)
            CTRunGetPositions(run, CFRange(location: 0, length: count), &positions)
            CTFontGetBoundingRectsForGlyphs(font, .horizontal, glyphs, &bounds, count)

            let bitmaps = glyphs.compactMap { bitmapFont?.bitmap(for: $0, at: size * scale) }
            guard let drawing = EmojiBitmapFont.Drawing(text: text, glyphCount: count, bitmaps: bitmaps) else { return nil }

            var ascent: CGFloat = 0
            var descent: CGFloat = 0
            let width = CTLineGetTypographicBounds(line, &ascent, &descent, nil)
            let canvas = CGSize(width: ceil(max(size, width)) + 2, height: ceil(max(size, ascent + descent)) + 2)
            let format = UIGraphicsImageRendererFormat()
            format.scale = scale
            format.preferredRange = .standard
            return UIGraphicsImageRenderer(size: canvas, format: format).image { renderer in
                let context = renderer.cgContext
                context.translateBy(x: (canvas.width - width) / 2, y: (canvas.height + ascent - descent) / 2)
                context.scaleBy(x: 1, y: -1)
                switch drawing {
                case .nativeVector:
                    context.textPosition = .zero
                    CTLineDraw(line, context)
                case .bitmaps(let bitmaps):
                    for (index, bitmap) in bitmaps.enumerated() {
                        let frame = bounds[index].offsetBy(dx: positions[index].x, dy: positions[index].y)
                        bitmap.draw(in: context, frame: frame)
                    }
                }
            }
        }
    }
}
