import CoreGraphics
import Foundation

enum EmojiGrid {
    static func rowCount(for height: CGFloat) -> Int {
        height >= 170 ? 5 : 3
    }

    static func item(
        at point: CGPoint, in bounds: CGRect, visibleItems: [IndexPath],
        contentWidth: CGFloat, leftInset: CGFloat, rightInset: CGFloat,
        sectionCount: Int, itemCount: (Int) -> Int, frameForItem: (IndexPath) -> CGRect?
    ) -> IndexPath? {
        guard bounds.contains(point) else { return nil }
        let cells = visibleItems.sorted().compactMap { index in
            frameForItem(index).map { (index: index, frame: $0) }
        }
        let rows = rowCount(for: bounds.height)
        // A category's seam can be on screen even when the category itself is offscreen.
        let partialColumns = (0..<sectionCount).compactMap { section -> CGRect? in
            let count = itemCount(section)
            guard count % rows != 0 else { return nil }
            return frameForItem(IndexPath(indexes: [section, count - 1]))
        }
        return cell(
            at: point, in: cells.map(\.frame), partialColumns: partialColumns,
            sectionGap: leftInset + rightInset, trailingEdge: contentWidth - rightInset
        ).map { cells[$0].index }
    }

    /// Frames are in reading order so a point equally close to two cells picks the first.
    static func cell(
        at point: CGPoint, in frames: [CGRect], partialColumns: [CGRect] = [],
        sectionGap: CGFloat = 0, trailingEdge: CGFloat = .infinity
    ) -> Int? {
        guard point.x < trailingEdge else { return nil }
        // Keep the gap after an empty row blank until the next category.
        guard !partialColumns.contains(where: {
            point.x >= $0.minX && point.x < $0.maxX + sectionGap && point.y >= $0.maxY
        }) else { return nil }
        if let containing = frames.firstIndex(where: { $0.contains(point) }) { return containing }
        return frames.indices.min { distance(from: point, to: frames[$0]) < distance(from: point, to: frames[$1]) }
    }

    private static func distance(from point: CGPoint, to frame: CGRect) -> CGFloat {
        let x = max(0, frame.minX - point.x, point.x - frame.maxX)
        let y = max(0, frame.minY - point.y, point.y - frame.maxY)
        return x * x + y * y
    }
}
