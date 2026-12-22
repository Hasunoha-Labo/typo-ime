import CoreGraphics
import Testing
@testable import KeyboardCore

@Test func theListOpensOnlyWithCandidates() {
    var list = CandidateList()
    list.toggle(candidates: 0)
    #expect(!list.isOpen)
    list.toggle(candidates: 3)
    #expect(list.isOpen)
    list.toggle(candidates: 3)
    #expect(!list.isOpen)
}

@Test func theListClosesWhenItsCandidatesGo() {
    var list = CandidateList()
    list.toggle(candidates: 3)
    list.show(candidates: 5)
    #expect(list.isOpen)
    list.show(candidates: 0)
    #expect(!list.isOpen)
}

@Test(arguments: [180, 216, 260, 300] as [CGFloat])
func theOpenListCutsItsLastRowInHalf(height: CGFloat) {
    let row = CandidateList.openRowHeight(height: height, near: 44)
    #expect(abs((height / row).truncatingRemainder(dividingBy: 1) - 0.5) < 0.001)
    #expect(abs(row - 44) <= 44 * 0.1)
}

@Test func aListTooShortForARowAndAHalfKeepsItsRow() {
    #expect(CandidateList.openRowHeight(height: 50, near: 44) == 44)
}

@Test func theCellsShownStayWhenTheListAddsAfterThem() {
    #expect(CandidateList.kept(built: ["感じ", "漢字"], for: ["感じ", "漢字", "幹事"]) == 2)
    #expect(CandidateList.kept(built: ["感じ"][...], for: ["感じ", "漢字", "幹事"]) == 1)
    #expect(CandidateList.kept(built: ["感じ", "漢字"], for: ["漢字", "感じ"]) == 0)
    #expect(CandidateList.kept(built: ["感じ", "漢字", "幹事"], for: ["感じ", "漢字"]) == 0)
}

private func layout(_ widths: [CGFloat]) -> [CGRect] {
    CandidateList.layout(widths: widths, width: 300, firstRowWidth: 250, rowHeight: 40, columns: 5) {
        Int((widths[$0] / $1).rounded(.up))
    }
}

@Test func candidatesWrapOntoSeveralRows() {
    let frames = layout(Array(repeating: 50, count: 12))
    #expect(Set(frames.map(\.minY)) == [0, 40, 80])
    #expect(frames.filter { $0.minY == 0 }.count == 4)
    #expect(frames.filter { $0.minY == 40 }.count == 5)
}

@Test func shortCandidatesLineUpInColumns() {
    let frames = layout([50, 20, 58, 41, 33, 57, 12, 44, 60, 25, 39])
    #expect(frames.allSatisfy { $0.minX.truncatingRemainder(dividingBy: 60) == 0 && $0.width == 60 })
}

@Test func aCandidateTakesAsManyColumnsAsItNeeds() {
    let frames = layout([50, 70, 130, 50])
    #expect(frames[1] == CGRect(x: 60, y: 0, width: 120, height: 40))
    #expect(frames[2] == CGRect(x: 0, y: 40, width: 180, height: 40))
    #expect(frames[3] == CGRect(x: 180, y: 40, width: 60, height: 40))
}

@Test func theFirstRowLeavesRoomForTheControl() {
    let frames = layout(Array(repeating: 60, count: 12))
    #expect(frames.filter { $0.minY == 0 }.allSatisfy { $0.maxX <= 250 })
    #expect(frames.filter { $0.minY == 40 }.map(\.maxX).max() == 300)
}

@Test func candidatesTooWideForTheFirstRowsColumnsAllStartAlike() {
    let frames = layout([245, 241, 50])
    #expect(frames[0] == CGRect(x: 0, y: 0, width: 250, height: 40))
    #expect(frames[1] == CGRect(x: 0, y: 40, width: 250, height: 40))
    #expect(frames[2] == CGRect(x: 0, y: 80, width: 60, height: 40))
}

@Test func everyCandidateGetsItsOwnCellInOrder() {
    let widths: [CGFloat] = [50, 120, 30, 200, 80, 90, 40, 310, 60]
    let frames = layout(widths)
    #expect(frames.count == widths.count)
    for (a, b) in zip(frames, frames.dropFirst()) {
        #expect(!a.intersects(b))
        #expect(b.minY > a.minY || b.minX >= a.maxX)
    }
    for (frame, width) in zip(frames, widths) {
        #expect(frame.width * (frame.height / 40) >= width)
        #expect(frame.maxX <= (frame.height > 40 ? 250 : 300))
    }
}

@Test func aCandidateWiderThanARowWrapsOntoAsManyRowsAsItNeeds() {
    let frames = layout([100, 520, 50])
    #expect(frames[1] == CGRect(x: 0, y: 40, width: 250, height: 120))
    #expect(frames[2] == CGRect(x: 0, y: 160, width: 60, height: 40))
}

@Test func aLongFirstCandidateWrapsAtTheFirstRowsWidth() {
    var asked: [CGFloat] = []
    let frames = CandidateList.layout(widths: [400, 60], width: 300, firstRowWidth: 250, rowHeight: 40, columns: 5) {
        asked.append($1)
        return 2
    }
    #expect(asked == [250])
    #expect(frames[0] == CGRect(x: 0, y: 0, width: 250, height: 80))
    #expect(frames[1] == CGRect(x: 0, y: 80, width: 60, height: 40))
}

@Test func addingHundredsOfCandidatesKeepsTheEarlierCellsInPlace() {
    let widths: [CGFloat] = (0..<400).map { [50, 110, 50, 380, 75][$0 % 5] }
    let first = layout(Array(widths.prefix(16)))
    let all = layout(widths)
    #expect(all.prefix(first.count).elementsEqual(first))
    #expect(all.count == widths.count)
    #expect((all.last?.maxY ?? 0) > 250)
}

@Test(arguments: [0, 20, 40, 120] as [CGFloat])
func scrollingClipsOnlyThePartOfACandidateUnderTheCloseButton(offset: CGFloat) {
    let frames = layout(Array(repeating: 60, count: 40))
    let viewport = CGRect(x: -8, y: offset, width: 316, height: 100)
    let button = CGRect(x: 264, y: offset, width: 44, height: 40)
    let clip = CandidateList.candidateClip(viewport: viewport, closeButton: button)

    for cell in frames {
        for x in [cell.minX + 10, cell.midX, cell.maxX - 5] {
            for y in [cell.minY + 6, cell.midY + 1, cell.maxY - 6] {
                let sample = CGPoint(x: x, y: y)
                let local = CGPoint(x: x - viewport.minX, y: y - viewport.minY)
                #expect(clip.contains(local, using: .evenOdd) == (viewport.contains(sample) && !button.contains(sample)))
            }
        }
    }
}
