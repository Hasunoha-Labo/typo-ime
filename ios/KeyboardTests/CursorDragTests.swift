import Testing
@testable import KeyboardCore

@Test func dragMovesOneCharacterPerPitch() {
    var drag = CursorDrag(x: 100)
    #expect(drag.steps(to: 109) == 0)
    #expect(drag.steps(to: 125) == 2)
    #expect(drag.steps(to: 121) == 0)
    #expect(drag.steps(to: 99) == -2)
}

@Test func cursorStepsOverWholeCharactersInUTF16() {
    var text = CursorText(before: "a👍🏽", after: "漢\r\n")
    #expect(text.offset(-1) == -4)
    #expect(text.offset(-1) == -1)
    #expect(text.offset(-1) == nil)
    #expect(text.offset(1) == 1)
    #expect(text.offset(1) == 4)
    #expect(text.offset(1) == 1)
    #expect(text.offset(1) == 2)
    #expect(text.offset(1) == nil)
}
