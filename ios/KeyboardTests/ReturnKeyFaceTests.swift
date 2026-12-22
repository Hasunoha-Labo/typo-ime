import Testing
@testable import KeyboardCore

private func face(_ type: Int, composing: Bool = false, empty: Bool = false, auto: Bool = false) -> ReturnKeyFace {
    ReturnKeyFace(type: type, composing: composing, emptyField: empty, autoDisable: auto)
}

@Test func followsTheReturnKeyType() {
    #expect(face(0) == .plain)
    #expect(face(6).symbol == "magnifyingglass" && face(6).prominent)
    #expect(face(1).symbol == "arrow.right" && face(1).prominent)
    #expect(face(7).symbol == "arrow.up" && face(7).prominent)
    #expect(face(9).symbol == "checkmark" && face(9).prominent)
    #expect(face(4).symbol == "chevron.right" && !face(4).prominent)
}

@Test func confirmsWhileComposing() {
    let composing = face(6, composing: true, empty: true, auto: true)
    #expect(composing.text == "確定" && composing.symbol == nil)
    #expect(composing.prominent && composing.enabled)
}

@Test func turnsOffInAnEmptyFieldOnlyWhenAsked() {
    #expect(!face(6, empty: true, auto: true).enabled)
    #expect(face(6, empty: false, auto: true).enabled)
    #expect(face(6, empty: true, auto: false).enabled)
}
