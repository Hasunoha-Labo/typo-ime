import Foundation
import Testing

private let repo = URL(filePath: #filePath)
    .deletingLastPathComponent()
    .appending(path: "../..")
    .standardizedFileURL

private func text(_ path: String) throws -> String {
    try String(contentsOf: repo.appending(path: path), encoding: .utf8)
}

// The app shows ios/App/Licenses as the bundled data's notices, so they must stay the words of the
// licenses fetched with that data.

@Test func showsTheMozcLicenseAsFetched() throws {
    #expect(try text("ios/App/Licenses/mozc.txt") == text("data/mozc/LICENSE.mozc"))
}

@Test func showsOnlyParagraphsOfTheFetchedScowlReadme() throws {
    let readme = try text("data/scowl/README_en_US.txt")
    for paragraph in try text("ios/App/Licenses/scowl.txt").components(separatedBy: "\n\n") {
        #expect(readme.contains(paragraph))
    }
}
