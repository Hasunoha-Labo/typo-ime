import Compression
import CoreGraphics
import Foundation
import Testing
@testable import KeyboardCore

private func compressedImage(width: UInt16, height: UInt16, payload: [UInt8], overflow: [UInt8] = [], version: UInt8 = 1) -> Data {
    var compressed = [UInt8](repeating: 0, count: 256)
    let size = compression_encode_buffer(&compressed, compressed.count, payload + overflow, payload.count + overflow.count, nil, COMPRESSION_LZFSE)
    precondition(size > 0)
    let dimensions = [width, height].flatMap { value in withUnsafeBytes(of: value.littleEndian) { Array($0) } }
    return Data([101, 109, 106, 49, 0, version, 1, 161] + dimensions + [UInt8(overflow.count), 0, 0, 0] + compressed.prefix(size))
}

private func sampleImage() -> Data {
    // Two rows using the left and upper predictors, including negative residuals.
    compressedImage(width: 2, height: 2, payload: [255, 128, 64, 0, 2, 3, 200, 20, 17, 21, 9, 5, 30, 41, 24, 0, 0, 0])
}

private func bytes(of image: CGImage) -> [UInt8] {
    Array(image.dataProvider!.data! as Data)
}

@Test func emojiBitmapDecodesColorAndAlphaFromFilteredRows() throws {
    let image = try #require(sampleImage().withUnsafeBytes(EmojiImageDecoder.decode))
    #expect(image.width == 2 && image.height == 2)
    #expect(bytes(of: image) == [
        109, 96, 99, 255, 98, 85, 92, 128,
        108, 117, 118, 64, 98, 85, 92, 0,
    ])
}

@Test func emojiBitmapRejectsTruncatedOrOversizedData() {
    let valid = sampleImage()
    #expect(Data(valid.prefix(18)).withUnsafeBytes(EmojiImageDecoder.decode) == nil)
    let oversized = compressedImage(width: 257, height: 1, payload: [UInt8](repeating: 0, count: 4 * 257 + 1))
    #expect(oversized.withUnsafeBytes(EmojiImageDecoder.decode) == nil)
}

@Test func emojiBitmapDecodesAllFiveRowFilters() throws {
    let alpha = [UInt8](repeating: 255, count: 15)
    let filters: [UInt8] = [0, 1, 2, 3, 4]
    let residuals: [UInt8] = [20, 48, 46, 4, 15, 12, 20, 22, 18, 12, 38, 0, 10, 0, 9]
    let data = compressedImage(width: 3, height: 5, payload: alpha + filters + residuals.flatMap { [$0, 0, 0] })
    let image = try #require(data.withUnsafeBytes(EmojiImageDecoder.decode))
    let gray: [UInt8] = [10, 24, 23, 12, 17, 23, 10, 21, 30, 16, 40, 30, 21, 31, 27]
    #expect(bytes(of: image) == gray.flatMap { [$0, $0, $0, 255] })
}

@Test func emojiBitmapAddsOverflowAndKeepsStraightAlpha() throws {
    let data = compressedImage(width: 2, height: 1, payload: [128, 80, 0, 20, 0, 0, 100, 0, 0], overflow: [1, 9])
    let image = try #require(data.withUnsafeBytes(EmojiImageDecoder.decode))
    #expect(image.alphaInfo == .last)
    #expect(bytes(of: image) == [138, 138, 138, 128, 178, 178, 178, 80])
}

@Test func emojiBitmapRejectsUnknownImageVersionsAndFilters() {
    let unknownVersion = compressedImage(width: 1, height: 1, payload: [255, 0, 0, 0, 0], version: 2)
    let unknownFilter = compressedImage(width: 1, height: 1, payload: [255, 5, 0, 0, 0])
    #expect(unknownVersion.withUnsafeBytes(EmojiImageDecoder.decode) == nil)
    #expect(unknownFilter.withUnsafeBytes(EmojiImageDecoder.decode) == nil)
}

private func words(_ values: [UInt32]) -> Data {
    Data(values.flatMap { value in withUnsafeBytes(of: value.bigEndian) { Array($0) } })
}

private func strike(_ ppem: UInt32, glyphs: [Data]) -> Data {
    var offsets = [UInt32(4 + 4 * (glyphs.count + 1))]
    for glyph in glyphs { offsets.append(offsets.last! + UInt32(glyph.count)) }
    return words([ppem << 16 | 72] + offsets) + glyphs.reduce(into: Data()) { $0.append($1) }
}

private func fontTable(strikes: [Data]) -> Data {
    var offsets = [UInt32(8 + strikes.count * 4)]
    for data in strikes { offsets.append(offsets.last! + UInt32(data.count)) }
    return words([0x00010000, UInt32(strikes.count)] + offsets.dropLast()) + strikes.reduce(into: Data()) { $0.append($1) }
}

private func imageGlyph(_ image: Data) -> Data { words([0, 0x656d6a63]) + image }

@Test func emojiBitmapFindsAFlippedGlyphInAnotherStrike() throws {
    let flip = words([0, 0x666c6970]) + Data([0, 1])
    let dupe = words([0, 0x64757065]) + Data([0, 1])
    let low = strike(40, glyphs: [Data(), imageGlyph(sampleImage()), flip, dupe])
    let high = strike(96, glyphs: [Data(), Data(), Data(), Data()])
    let font = try #require(EmojiBitmapFont(table: fontTable(strikes: [low, high]) as CFData, glyphCount: 4))
    let bitmap = try #require(font.bitmap(for: 2, at: 96))
    #expect(bitmap.flipped)
    #expect(bitmap.image.width == 2)
    #expect(bytes(of: bitmap.image).first == 109)
    #expect(font.bitmap(for: 0, at: 96) == nil)
    #expect(font.bitmap(for: 3, at: 96)?.flipped == false)
}

@Test func emojiBitmapPrefersTheSmallestAdequateStrike() throws {
    let strikes = [40, 64, 96].enumerated().map { index, ppem in
        let image = compressedImage(width: 1, height: 1, payload: [255, 0, UInt8(2 * ppem), 0, 0])
        return strike(UInt32(ppem), glyphs: [imageGlyph(image), index == 1 ? Data() : imageGlyph(image)])
    }
    let font = try #require(EmojiBitmapFont(table: fontTable(strikes: strikes) as CFData, glyphCount: 2))
    #expect(font.bitmap(for: 0, at: 41).flatMap { bytes(of: $0.image).first } == 64)
    #expect(font.bitmap(for: 0, at: 97).flatMap { bytes(of: $0.image).first } == 96)
    #expect(font.bitmap(for: 1, at: 41).flatMap { bytes(of: $0.image).first } == 96)
}


@Test func emojiBitmapFallbackOnlyDrawsTheThreeVectorSymbols() {
    for text in ["♀️", "♂️", "⚕️"] {
        guard case .nativeVector? = EmojiBitmapFont.Drawing(text: text, glyphCount: 1, bitmaps: []) else {
            Issue.record("Missing native vector route for \(text)")
            continue
        }
    }
    #expect(EmojiBitmapFont.Drawing(text: "😀", glyphCount: 1, bitmaps: []) == nil)
    #expect(EmojiBitmapFont.Drawing(text: "🫱🏻‍🫲🏿", glyphCount: 2, bitmaps: []) == nil)
}

@Test func emojiBitmapSnapsAndMirrorsOnThePixelGrid() throws {
    let data = compressedImage(width: 2, height: 1, payload: [255, 255, 0, 20, 0, 0, 200, 0, 0])
    let image = try #require(data.withUnsafeBytes(EmojiImageDecoder.decode))
    let context = try #require(CGContext(data: nil, width: 4, height: 1, bitsPerComponent: 8, bytesPerRow: 16,
        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
    let frame = CGRect(x: 0.9, y: 0.1, width: 2.2, height: 0.9)
    EmojiBitmapFont.Bitmap(image: image, flipped: true).draw(in: context, frame: frame)
    let bytes = try #require(context.data).assumingMemoryBound(to: UInt8.self)
    #expect((0..<16).map { bytes[$0] } == [0, 0, 0, 0, 100, 100, 100, 255, 10, 10, 10, 255, 0, 0, 0, 0])
}

@Test func emojiBitmapAlignsBothAxesOfAFractionalFrame() throws {
    let data = compressedImage(width: 2, height: 2, payload: [
        255, 255, 255, 255, 0, 0,
        20, 0, 0, 200, 0, 0, 40, 0, 0, 180, 0, 0,
    ])
    let image = try #require(data.withUnsafeBytes(EmojiImageDecoder.decode))
    let context = try #require(CGContext(data: nil, width: 4, height: 4, bitsPerComponent: 8, bytesPerRow: 16,
        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
    // An unrounded origin blurs the image. Rounding y before accounting for the height moves the image a full pixel.
    let frame = CGRect(x: 0.65, y: 0.95, width: 2, height: 2.4)
    EmojiBitmapFont.Bitmap(image: image, flipped: false).draw(in: context, frame: frame)
    let pixels = try #require(context.data).assumingMemoryBound(to: UInt8.self)
    let grayAndAlpha = [0, 1, 2, 3].map { row in
        (0..<4).map { column in
            let offset = row * 16 + column * 4
            return UInt16(pixels[offset]) << 8 | UInt16(pixels[offset + 3])
        }
    }
    #expect(grayAndAlpha == [
        [0, 0x0aff, 0x64ff, 0], [0, 0x14ff, 0x5aff, 0],
        [0, 0, 0, 0], [0, 0, 0, 0],
    ])
}
