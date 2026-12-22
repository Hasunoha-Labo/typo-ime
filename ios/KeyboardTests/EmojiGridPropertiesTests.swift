import CoreGraphics
import Foundation
import Testing
@testable import KeyboardCore

private struct GridGeometry {
    let height: CGFloat
    let rows: [CGFloat]
    let cellHeight: CGFloat
    var cellWidth: CGFloat = 46
    var columnSpace: CGFloat = 0
    var left: CGFloat = 6
    var right: CGFloat = 6

    static let portrait = Self(height: 178, rows: [0, 35.75, 71.75, 107.25, 143], cellHeight: 35)
    static let compact = Self(height: 110, rows: [0, 36.75, 73.5], cellHeight: 36, left: 3, right: 8)
    static let spaced = Self(height: 120, rows: [0, 40, 80], cellHeight: 35, cellWidth: 40, columnSpace: 10)
}

private struct PlacedEmoji {
    let index: IndexPath
    let frame: CGRect
}

private struct GridLayout {
    let geometry: GridGeometry
    let counts: [Int]
    let width: CGFloat
    let cells: [PlacedEmoji]
    let frames: [IndexPath: CGRect]
    let empty: [CGRect]
    let seams: [ClosedRange<CGFloat>]
    let contentWidth: CGFloat
    let endOfCatalogue: CGFloat

    init(_ geometry: GridGeometry, _ counts: [Int], width: CGFloat) {
        self.geometry = geometry
        self.counts = counts
        self.width = width
        var cells: [PlacedEmoji] = []
        var empty: [CGRect] = []
        var seams: [ClosedRange<CGFloat>] = []
        var x: CGFloat = 0
        var preceding: CGRect?
        var unfinishedColumn: CGRect?
        func extendVacancies(to end: CGFloat) {
            if let occupied = unfinishedColumn {
                empty.append(CGRect(x: occupied.minX, y: occupied.maxY,
                                    width: end - occupied.minX, height: geometry.height - occupied.maxY))
            }
        }

        for (section, count) in counts.enumerated() where count > 0 {
            x += geometry.left
            if let preceding { seams.append(preceding.maxX...x) }
            extendVacancies(to: x)
            unfinishedColumn = nil
            var remaining = (0..<count)[...]
            while !remaining.isEmpty {
                let entries = remaining.prefix(geometry.rows.count)
                for (row, entry) in entries.enumerated() {
                    cells.append(PlacedEmoji(index: IndexPath(indexes: [section, entry]),
                                             frame: CGRect(x: x, y: geometry.rows[row],
                                                           width: geometry.cellWidth, height: geometry.cellHeight)))
                }
                remaining = remaining.dropFirst(entries.count)
                preceding = cells.last!.frame
                if entries.count < geometry.rows.count { unfinishedColumn = preceding }
                x += geometry.cellWidth
                if !remaining.isEmpty { x += geometry.columnSpace }
            }
            if counts[(section + 1)...].contains(where: { $0 > 0 }) {
                x += geometry.right
            }
        }
        extendVacancies(to: x)
        self.cells = cells
        frames = Dictionary(uniqueKeysWithValues: cells.map { ($0.index, $0.frame) })
        self.empty = empty
        self.seams = seams
        endOfCatalogue = x
        contentWidth = cells.isEmpty ? 0 : x + geometry.right
    }

    var viewports: [CGRect] {
        let limit = max(0, contentWidth - width)
        let proposed = [0, limit, (limit * 0.37 * 4).rounded() / 4] +
            seams.map { ($0.lowerBound + $0.upperBound) / 2 - 0.25 }
        return Set(proposed.filter { (0...limit).contains($0) }).sorted().map {
            CGRect(x: $0, y: 0, width: width, height: geometry.height)
        }
    }

    func visible(in bounds: CGRect) -> [PlacedEmoji] {
        cells.filter {
            let intersection = $0.frame.intersection(bounds)
            return intersection.width > 0 && intersection.height > 0
        }
    }

    func isBlank(_ point: CGPoint) -> Bool {
        point.x >= endOfCatalogue || empty.contains { $0.contains(point) }
    }

    func pick(_ point: CGPoint, in bounds: CGRect, visibleItems: [IndexPath]) -> IndexPath? {
        EmojiGrid.item(
            at: point, in: bounds, visibleItems: visibleItems,
            contentWidth: contentWidth, leftInset: geometry.left, rightInset: geometry.right,
            sectionCount: counts.count, itemCount: { counts[$0] }, frameForItem: { frames[$0] }
        )
    }

    var description: String {
        "counts=\(counts), rows=\(geometry.rows), height=\(geometry.height), cell=\(geometry.cellWidth)×\(geometry.cellHeight), column gap=\(geometry.columnSpace), insets=\(geometry.left)/\(geometry.right), width=\(width)"
    }
}

private func gridLayouts() -> [GridLayout] {
    let fixtures = [
        GridLayout(.portrait, [0, 0], width: 390),
        GridLayout(.portrait, [16, 45, 13], width: 390),
        GridLayout(.portrait, [3, 7, 1], width: 116),
        GridLayout(.portrait, [10, 15], width: 156),
        GridLayout(.compact, [6, 0, 2, 3], width: 116),
        GridLayout(.compact, [0, 3, 6], width: 116),
        GridLayout(.spaced, [4, 3, 2], width: 120),
    ]
    // Exercise each possible number of occupied slots in a final column.
    let occupancies = [GridGeometry.portrait, .compact].map { geometry in
        let rows = geometry.rows.count
        let counts = (0..<rows).map { rows * ($0 + 1) + $0 }
        return GridLayout(geometry, counts + [rows], width: 144)
    }
    return fixtures + occupancies
}

// The fixture supplies the rectangles in reading order. Project onto each
// rectangle and measure the length of that segment, including corners.
private func preferredEmoji(at point: CGPoint, among candidates: [PlacedEmoji]) -> IndexPath? {
    var closest: IndexPath?
    var shortest = CGFloat.infinity
    for candidate in candidates {
        let frame = candidate.frame
        if frame.contains(point) { return candidate.index }
        let x = min(max(point.x, frame.minX), frame.maxX)
        let y = min(max(point.y, frame.minY), frame.maxY)
        let length = hypot(x - point.x, y - point.y)
        if length < shortest {
            shortest = length
            closest = candidate.index
        }
    }
    return closest
}

private func samples(around edges: [CGFloat]) -> [CGFloat] {
    let edges = Set(edges).sorted()
    let quarters = zip(edges, edges.dropFirst()).flatMap { a, b -> [CGFloat] in
        let quarter = (b - a) / 4
        return [a + quarter, a + quarter * 2, b - quarter]
    }
    return Set(quarters + edges.flatMap { [$0 - 0.25, $0, $0 + 0.25] }).sorted()
}

private func probes(_ layout: GridLayout, bounds: CGRect, visible: [PlacedEmoji]) -> [CGPoint] {
    let xCuts = [bounds.minX, bounds.maxX, layout.endOfCatalogue] +
        visible.flatMap { [$0.frame.minX, $0.frame.maxX] }
    let yCuts = [bounds.minY, bounds.maxY] +
        layout.geometry.rows.flatMap { [$0, $0 + layout.geometry.cellHeight] }
    let xs = samples(around: xCuts).filter { (bounds.minX - 0.25...bounds.maxX + 0.25).contains($0) }
    let ys = samples(around: yCuts)
    let rowCenters = layout.geometry.rows.map { $0 + layout.geometry.cellHeight / 2 }
    let vacancies = layout.empty.map { $0.intersection(bounds) }.filter { $0.width > 0 }
    let crossingXs = [bounds.minX + 0.25, bounds.midX, bounds.maxX - 0.25] +
        vacancies.flatMap { [$0.minX, $0.midX, $0.maxX - 0.25] }
    let points = xs.enumerated().flatMap { i, x in
        (rowCenters + [ys[i % ys.count]]).map { CGPoint(x: x, y: $0) }
    } + ys.enumerated().flatMap { i, y in
        (crossingXs + [xs[i % xs.count]]).map { CGPoint(x: $0, y: y) }
    }

    guard layout.geometry.columnSpace > 0 else { return points }
    // In horizontal gaps, a point near a corner can be closer to the edge of
    // one emoji but closer to the centre of another.
    let gapXs = xs.filter { x in
        !visible.contains { $0.frame.minX <= x && x < $0.frame.maxX }
    }
    let rowGap = layout.geometry.rows[1] - layout.geometry.cellHeight
    let nearCorners = yCuts.flatMap { [$0 - rowGap / 4, $0 + rowGap / 4] }
    let cornerYs = Set(ys + nearCorners).sorted()
    return points + gapXs.flatMap { x in cornerYs.map { CGPoint(x: x, y: $0) } }
}

private enum GridRule: String, CaseIterable {
    case outside, blank, inside, nearest, scrolling
}

private struct GridMismatches {
    private struct Summary {
        var count = 0
        var examples: [String] = []
    }

    private var summaries: [GridRule: Summary] = [:]

    mutating func add(_ rule: GridRule, point: CGPoint, bounds: CGRect, layout: GridLayout,
                      expected: IndexPath?, actual: IndexPath?) {
        summaries[rule, default: Summary()].count += 1
        if summaries[rule, default: Summary()].examples.count < 3 {
            summaries[rule, default: Summary()].examples.append(
                "\(rule.rawValue) point=\(point) viewport=\(bounds), \(layout.description), expected=\(String(describing: expected)) actual=\(String(describing: actual))"
            )
        }
    }

    func report() {
        for rule in GridRule.allCases {
            guard let summary = summaries[rule] else { continue }
            let examples = summary.examples.joined(separator: "\n")
            Issue.record("\(summary.count) \(rule.rawValue) comparisons differed. Examples:\n\(examples)")
        }
    }
}

@Test func emojiGridFollowsThePlacedLayout() {
    var mismatches = GridMismatches()
    for layout in gridLayouts() {
        for bounds in layout.viewports {
            let visible = layout.visible(in: bounds)
            // UIKit supplies these in unspecified order.
            let visibleItems = visible.reversed().map(\.index)
            for point in probes(layout, bounds: bounds, visible: visible) {
                let expected: IndexPath?
                let rule: GridRule
                if !bounds.contains(point) {
                    (rule, expected) = (.outside, nil)
                } else if layout.isBlank(point) {
                    (rule, expected) = (.blank, nil)
                } else if let cell = visible.first(where: { $0.frame.contains(point) }) {
                    (rule, expected) = (.inside, cell.index)
                } else {
                    (rule, expected) = (.nearest, preferredEmoji(at: point, among: visible))
                }

                let actual = layout.pick(point, in: bounds, visibleItems: visibleItems)
                if actual != expected {
                    mismatches.add(rule, point: point, bounds: bounds, layout: layout, expected: expected, actual: actual)
                }
            }
        }
    }
    mismatches.report()
}

@Test func emojiGridKeepsContentChoicesAcrossScrollOffsets() {
    var mismatches = GridMismatches()
    for layout in gridLayouts() {
        let views = layout.viewports.map { bounds in
            (bounds, layout.visible(in: bounds).reversed().map(\.index))
        }
        let points = layout.cells.map { CGPoint(x: $0.frame.midX, y: $0.frame.midY) } +
            layout.empty.map { CGPoint(x: $0.midX, y: $0.midY) } +
            layout.seams.flatMap { seam in
                layout.geometry.rows.map { CGPoint(x: (seam.lowerBound + seam.upperBound) / 2,
                                                   y: $0 + layout.geometry.cellHeight / 2) }
            }
        for point in points {
            let choices = views.filter { $0.0.contains(point) }
            guard choices.count > 1 else { continue }
            let blank = layout.isBlank(point)
            let preferred = blank ? nil : preferredEmoji(at: point, among: layout.cells)
            for (bounds, visibleItems) in choices {
                // Only a visible cell can win a non-blank tap.
                if !blank && !visibleItems.contains(where: { $0 == preferred }) { continue }
                let actual = layout.pick(point, in: bounds, visibleItems: visibleItems)
                if actual != preferred {
                    mismatches.add(.scrolling, point: point, bounds: bounds, layout: layout,
                                   expected: preferred, actual: actual)
                }
            }
        }
    }
    mismatches.report()
}
