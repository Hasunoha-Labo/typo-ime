import Testing
@testable import KeyboardCore

private let field = ComposingField(before: "abc ", marked: "かn")

@Test func theKeyboardsOwnChangesKeepTheComposition() {
    #expect(field.isIntact(before: "abc ", hasText: true))
    #expect(field.isIntact(before: "abc かn", hasText: true))
    // A host that reports only the last part of the text before the cursor.
    #expect(field.isIntact(before: "c かn", hasText: true))
    #expect(ComposingField(before: "", marked: "かn").isIntact(before: nil, hasText: true))
    #expect(ComposingField(before: "", marked: "かn").isIntact(before: "かn", hasText: true))
}

@Test func theHostsChangesEndTheComposition() {
    // The user tapped elsewhere in the text.
    #expect(!field.isIntact(before: "a", hasText: true))
    #expect(!field.isIntact(before: "abc かnxyz", hasText: true))
    // The app cleared the field, even one that was empty before the composition.
    #expect(!field.isIntact(before: nil, hasText: false))
    #expect(!ComposingField(before: "", marked: "かn").isIntact(before: nil, hasText: false))
}
