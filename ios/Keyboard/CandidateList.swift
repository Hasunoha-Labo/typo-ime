import CoreGraphics

/// The candidate strip opened into a list over the keys, as the built-in Japanese keyboard opens
/// its own from the arrow at the end of the strip.
struct CandidateList: Equatable {
    static let titleInset: CGFloat = 10
    static let stripSpacing: CGFloat = 4

    static func stripFrames(widths: [CGFloat], height: CGFloat) -> [CGRect] {
        var x: CGFloat = 0
        return widths.map { width in
            if x > 0 { x += stripSpacing }
            let rect = CGRect(x: x, y: 0, width: width, height: height)
            x = rect.maxX
            return rect
        }
    }

    private(set) var isOpen = false

    /// With nothing to show there is no list to open.
    mutating func toggle(candidates: Int) {
        isOpen = !isOpen && candidates > 0
    }

    /// The list goes when its candidates do, as when the composition ends.
    mutating func show(candidates: Int) {
        if candidates == 0 { isOpen = false }
    }

    /// Rows of `rowHeight` filled left to right in the candidates' order, on a grid of `columns`
    /// equal columns across `width`: a candidate takes as many whole columns as its width needs, so
    /// short candidates line up under each other and the eye can run down a column, as in the
    /// built-in list. The first row ends at `firstRowWidth`, before the control that closes the
    /// list. A candidate too wide for the columns that fit there takes that width on any row, so
    /// candidates of a long reading, which often differ only at their ends, all start alike; one
    /// wider still takes as many rows as `rowsNeeded` says its text needs at that width, so it
    /// wraps instead of losing its end. It wraps that narrow on every row because the control
    /// stays put while the list scrolls, and would cover the end of a line that ran under it.
    static func layout(
        widths: [CGFloat], width: CGFloat, firstRowWidth: CGFloat, rowHeight: CGFloat, columns: Int,
        rowsNeeded: (_ index: Int, _ width: CGFloat) -> Int
    ) -> [CGRect] {
        let column = width / CGFloat(max(columns, 1))
        // A little slack, so float error never pushes a whole number of columns onto a new row.
        let slack: CGFloat = 0.5
        let cells = widths.map { itemWidth in
            let spanned = (itemWidth / column).rounded(.up) * column
            return spanned <= firstRowWidth + slack ? spanned : firstRowWidth
        }
        var rows: [[Int]] = []
        var used: CGFloat = 0
        for (index, cell) in cells.enumerated() {
            if let last = rows.indices.last, widths[index] <= firstRowWidth,
               used + cell <= room(forRow: last, width, firstRowWidth) + slack,
               rows[last].allSatisfy({ widths[$0] <= firstRowWidth }) {
                rows[last].append(index)
                used += cell
            } else {
                rows.append([index])
                used = cell
            }
        }
        var frames = [CGRect](repeating: .zero, count: widths.count)
        var y: CGFloat = 0
        for items in rows {
            if items.count == 1, let item = items.first, widths[item] > firstRowWidth {
                let height = CGFloat(max(rowsNeeded(item, firstRowWidth), 1)) * rowHeight
                frames[item] = CGRect(x: 0, y: y, width: firstRowWidth, height: height)
                y += height
                continue
            }
            var x: CGFloat = 0
            for item in items {
                frames[item] = CGRect(x: x, y: y, width: cells[item], height: rowHeight)
                x += cells[item]
            }
            y += rowHeight
        }
        return frames
    }

    /// The candidate drawing area in viewport coordinates, using the even-odd fill rule.
    static func candidateClip(viewport: CGRect, closeButton: CGRect) -> CGPath {
        let path = CGMutablePath()
        path.addRect(CGRect(origin: .zero, size: viewport.size))
        let covered = viewport.intersection(closeButton)
        if !covered.isEmpty {
            path.addRect(covered.offsetBy(dx: -viewport.minX, dy: -viewport.minY))
        }
        return path
    }

    /// The height near `rowHeight` of the open list's rows that leaves half a row at the bottom of
    /// a list `height` tall, so it reads as going on below, as the built-in list's cut row does.
    static func openRowHeight(height: CGFloat, near rowHeight: CGFloat) -> CGFloat {
        guard rowHeight > 0, height >= rowHeight * 1.5 else { return rowHeight }
        let rows = max((height / rowHeight - 0.5).rounded(), 1)
        return height / (rows + 0.5)
    }

    /// How many of the cells built for the leading `built` texts stay for `texts`: all of them
    /// when `texts` goes on from them, as when the list adds its candidates after those shown, so
    /// a cell under the finger stays where it is; else none.
    static func kept(built: ArraySlice<String>, for texts: [String]) -> Int {
        texts.starts(with: built) ? built.count : 0
    }

    private static func room(forRow row: Int, _ width: CGFloat, _ firstRowWidth: CGFloat) -> CGFloat {
        row == 0 ? firstRowWidth : width
    }
}
