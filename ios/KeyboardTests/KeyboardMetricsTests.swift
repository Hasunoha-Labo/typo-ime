import Foundation
import Testing
@testable import KeyboardCore

let bundledLayout: KeyboardLayout = {
    let url = testsDir.deletingLastPathComponent().appending(path: "Keyboard/layout.json")
    return try! JSONDecoder().decode(KeyboardLayout.self, from: Data(contentsOf: url))
}()

@Test func portraitKeepsTheMeasuredGeometry() {
    let metrics = KeyboardMetrics(layout: bundledLayout, width: 390, compactHeight: false, showsBar: false)
    #expect(abs(metrics.x - 115.0 / 3) < 1e-9)
    #expect(metrics.y == metrics.x)
    #expect(abs(metrics.height - (326 - 75)) < 1e-6)
    #expect(abs(metrics.textWidth - 390) < 1e-9)
}

@Test func widerPortraitScalesBothWays() {
    let metrics = KeyboardMetrics(layout: bundledLayout, width: 440, compactHeight: false, showsBar: false)
    #expect(metrics.y == metrics.x)
    #expect(abs(metrics.textWidth - 440) < 1e-9)
}

/// In the iOS 27 simulator on an 844 x 390 pt iPhone, a landscape keyboard view is 694 pt wide.
@Test func landscapeKeepsTheBuiltInRowsAndFitsTheScreen() {
    let metrics = KeyboardMetrics(layout: bundledLayout, width: 694, compactHeight: true, showsBar: false)
    #expect(abs(metrics.x - 694 / bundledLayout.width) < 1e-9)
    #expect(abs(bundledLayout.rowPitch * metrics.y - 40) < 1e-9)
    #expect(abs(metrics.height - bundledLayout.lettersBottom * metrics.y) < 1e-9)
    #expect(metrics.height < 200)
    #expect(metrics.textWidth < 390)
}
