import Compression
import CoreText
import Foundation
import ImageIO

/// Rasterize the system font's bitmap strike without registering the decoded images with Core Graphics' font cache.
struct EmojiBitmapFont {
    private let table: CFData
    private let glyphCount: Int
    private let strikes: [Strike]

    private struct Strike {
        let pixelsPerEm: Int
        let offset: Int
        let end: Int
    }

    init?(font: CTFont) {
        guard let table = CTFontCopyTable(font, CTFontTableTag(kCTFontTableSbix), []) else { return nil }
        self.init(table: table, glyphCount: CTFontGetGlyphCount(font))
    }

    init?(table: CFData, glyphCount: Int) {
        let bytes = FontBytes(table)
        guard bytes.u16(0) == 1, let count = bytes.u32(4), (1...64).contains(count),
              (1...65_535).contains(glyphCount) else { return nil }
        let offsets = (0..<count).compactMap { bytes.u32(8 + 4 * $0) }
        guard offsets.count == count, let first = offsets.first, first >= 8 + 4 * count else { return nil }
        var strikes: [Strike] = []
        for (offset, end) in zip(offsets, offsets.dropFirst() + [bytes.count]) {
            guard offset + 4 + 4 * (glyphCount + 1) <= end, end <= bytes.count,
                  let pixelsPerEm = bytes.u16(offset), pixelsPerEm > 0 else { return nil }
            strikes.append(Strike(pixelsPerEm: pixelsPerEm, offset: offset, end: end))
        }
        self.table = table
        self.glyphCount = glyphCount
        self.strikes = strikes.sorted { $0.pixelsPerEm < $1.pixelsPerEm }
    }

    struct Bitmap {
        let image: CGImage
        let flipped: Bool

        func draw(in context: CGContext, frame: CGRect) {
            let device = context.convertToDeviceSpace(frame).standardized
            let width = device.width.rounded()
            let height = device.height.rounded()
            let x = (device.midX - width / 2).rounded()
            // Keep the vertical alignment on the near side when the bitmap height rounds down.
            let y = (device.minY + (height - device.height) / 2).rounded()
            let aligned = CGRect(x: x, y: y, width: width, height: height)
            let target = context.convertToUserSpace(aligned).standardized
            context.saveGState()
            if flipped {
                context.translateBy(x: target.midX * 2, y: 0)
                context.scaleBy(x: -1, y: 1)
            }
            context.draw(image, in: target)
            context.restoreGState()
        }
    }

    enum Drawing {
        case bitmaps([Bitmap]), nativeVector

        init?(text: String, glyphCount: Int, bitmaps: [Bitmap]) {
            if bitmaps.count == glyphCount {
                self = .bitmaps(bitmaps)
            } else if ["♀️", "♂️", "⚕️"].contains(text) {
                self = .nativeVector
            } else {
                return nil
            }
        }
    }

    func bitmap(for glyph: CGGlyph, at pixelSize: CGFloat) -> Bitmap? {
        let bytes = FontBytes(table)
        let split = strikes.firstIndex { CGFloat($0.pixelsPerEm) >= pixelSize } ?? strikes.endIndex
        return withExtendedLifetime(table) {
            for strike in strikes[split...] {
                if let image = bitmap(for: Int(glyph), in: strike, bytes: bytes) { return image }
            }
            // Some glyphs are missing from a strike even when the font can draw the sequence.
            for strike in strikes[..<split].reversed() {
                if let image = bitmap(for: Int(glyph), in: strike, bytes: bytes) { return image }
            }
            return nil
        }
    }

    private func bitmap(for glyph: Int, in strike: Strike, bytes: FontBytes) -> Bitmap? {
        var glyph = glyph
        var mirrored = false
        for _ in 0..<8 {
            guard glyph < glyphCount,
                  let relative = bytes.u32(strike.offset + 4 + glyph * 4),
                  let relativeEnd = bytes.u32(strike.offset + 4 + (glyph + 1) * 4),
                  relative >= 4 + 4 * (glyphCount + 1),
                  relative + 8 < relativeEnd, strike.offset + relativeEnd <= strike.end else { return nil }
            let start = strike.offset + relative
            let data = bytes.slice(start + 8..<strike.offset + relativeEnd)
            let image: CGImage?
            switch bytes.u32(start + 4) {
            case 0x656d6a63: // emjc
                image = EmojiImageDecoder.decode(data)
            case 0x706e6720, 0x6a706720, 0x74696666: // png, jpg, tiff
                image = CGImageSourceCreateWithData(Data(data) as CFData, nil).flatMap {
                    CGImageSourceCreateImageAtIndex($0, 0, nil)
                }
            case 0x64757065, 0x666c6970: // dupe, flip
                guard data.count == 2 else { return nil }
                glyph = Int(data[0]) << 8 | Int(data[1])
                if bytes.u32(start + 4) == 0x666c6970 { mirrored.toggle() }
                continue
            default:
                return nil
            }
            guard let image else { return nil }
            return Bitmap(image: image, flipped: mirrored)
        }
        return nil
    }
}

private struct FontBytes {
    private let bytes: UnsafeRawBufferPointer
    var count: Int { bytes.count }

    init(_ data: CFData) {
        bytes = UnsafeRawBufferPointer(start: CFDataGetBytePtr(data), count: CFDataGetLength(data))
    }

    func u16(_ offset: Int) -> Int? {
        guard offset >= 0, offset + 2 <= count else { return nil }
        return Int(UInt16(bigEndian: bytes.loadUnaligned(fromByteOffset: offset, as: UInt16.self)))
    }

    func u32(_ offset: Int) -> Int? {
        guard offset >= 0, offset + 4 <= count else { return nil }
        return Int(UInt32(bigEndian: bytes.loadUnaligned(fromByteOffset: offset, as: UInt32.self)))
    }

    func slice(_ range: Range<Int>) -> UnsafeRawBufferPointer { .init(rebasing: bytes[range]) }
}

enum EmojiImageDecoder {
    // emj1 stores alpha followed by the row filters, transformed color residuals and optional overflow entries.
    // Format notes: https://github.com/PoomSmart/EmojiFonts/blob/main/EMJC.md
    static func decode(_ input: UnsafeRawBufferPointer) -> CGImage? {
        guard input.count > 16,
              UInt32(bigEndian: input.loadUnaligned(as: UInt32.self)) == 0x656d6a31,
              UInt16(bigEndian: input.loadUnaligned(fromByteOffset: 4, as: UInt16.self)) <= 1 else { return nil }
        func field(_ offset: Int) -> Int {
            Int(UInt16(littleEndian: input.loadUnaligned(fromByteOffset: offset, as: UInt16.self)))
        }
        let width = field(8), height = field(10), overflowBytes = field(12)
        guard (1...256).contains(width), (1...256).contains(height) else { return nil }
        let pixels = width * height
        let residuals = pixels + height
        let appendix = residuals + pixels * 3
        var payload = [UInt8](repeating: 0, count: appendix + overflowBytes)
        let written = payload.withUnsafeMutableBufferPointer {
            compression_decode_buffer($0.baseAddress!, $0.count,
                                      input.baseAddress!.advanced(by: 16).assumingMemoryBound(to: UInt8.self),
                                      input.count - 16, nil, COMPRESSION_LZFSE)
        }
        guard written == payload.count else { return nil }
        var colors = [Int](repeating: 0, count: pixels * 3)
        var offset = 0
        for entry in payload[appendix...] {
            offset += Int(entry >> 2)
            guard offset < colors.count else { return nil }
            colors[offset] = Int(entry & 3) * 128
            offset += 1
        }
        var bytes = Data(count: pixels * 4)
        var valid = true
        bytes.withUnsafeMutableBytes { (raw: UnsafeMutableRawBufferPointer) in
            let output = raw.bindMemory(to: UInt8.self)
            for row in 0..<height {
                let filter = payload[pixels + row]
                guard filter <= 4 else { valid = false; return }
                for column in 0..<width {
                    let pixel = row * width + column
                    let channel = pixel * 3
                    let left = column == 0 ? nil : channel - 3
                    let up = row == 0 ? nil : channel - width * 3
                    let edge: Int?
                    if filter == 1, let left, let up {
                        let diagonal = colors[up - 3]
                        edge = abs(colors[left] - diagonal) < abs(colors[up] - diagonal) ? up : left
                    } else {
                        edge = filter == 1 ? left ?? up : filter == 2 ? left : filter == 3 ? up : nil
                    }
                    for index in 0..<3 {
                        let component = channel + index
                        let encoded = payload[residuals + component]
                        let difference = Int(encoded >> 1) + colors[component]
                        var predictor = edge.map { colors[$0 + index] } ?? 0
                        if filter == 4 {
                            if let left, let up {
                                let total = colors[left + index] + colors[up + index] + 1
                                predictor = total / 2
                            } else if let neighbor = left ?? up {
                                predictor = colors[neighbor + index]
                            }
                        }
                        colors[component] = predictor + (encoded & 1 == 0 ? difference : -difference)
                    }
                    let base = colors[channel], p = colors[channel + 1], q = colors[channel + 2]
                    let average = base - ((q < 0 ? q + 1 : q) >> 1)
                    let blue = average - ((p < 0 ? p + 1 : p) >> 1)
                    let red = average + ((p < 0 ? p : p + 1) >> 1)
                    let green = base + ((q < 0 ? q : q + 1) >> 1)
                    output[pixel * 4] = color(red)
                    output[pixel * 4 + 1] = color(green)
                    output[pixel * 4 + 2] = color(blue)
                    output[pixel * 4 + 3] = payload[pixel]
                }
            }
        }
        guard valid, let provider = CGDataProvider(data: bytes as CFData) else { return nil }
        return CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                       space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: [.byteOrder32Big, .init(rawValue: CGImageAlphaInfo.last.rawValue)],
                       provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }

    private static func color(_ value: Int) -> UInt8 { UInt8(truncatingIfNeeded: (value % 257 + 257) % 257) }
}
