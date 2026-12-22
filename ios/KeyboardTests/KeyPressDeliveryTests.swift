import CoreGraphics
import Testing
@testable import KeyboardCore

private func key(_ kind: Key.Kind) throws -> Key {
    try #require(bundledLayout.layers["ja"]?.first { $0.kind == kind })
}

private func location(_ x: CGFloat, _ y: CGFloat, scale: CGFloat) -> KeyPress.Location {
    .init(point: CGPoint(x: x, y: y), scaleY: scale)
}

private final class DeliveryReceiver {
    enum Event: Equatable {
        case fired
        case startHold(Int)
        case endHold(Int)
    }

    let presses = KeyPresses<Int>()
    private(set) var received: [KeyPress.Firing] = []
    private(set) var events: [Event] = []

    func begin(_ id: Int, key: Key, at location: KeyPress.Location) {
        let previousLast = presses.last?.key
        presses.begin(id, key: key, at: location, fire: { firing in
            #expect((presses[id] != nil) == (firing.phase == nil))
            receive(firing)
        }, startHold: {
            #expect(presses[id]?.key == key)
            #expect(presses[id]?.location.point == location.point)
            #expect(presses.last?.key == previousLast)
            events.append(.startHold(id))
        })
    }

    func end(_ id: Int, at location: KeyPress.Location, hit: (CGPoint) -> Key?) {
        presses.end(id, at: location, hit: hit, endHold: {
            #expect(presses[id] == nil)
            events.append(.endHold(id))
        }, fire: receive)
    }

    private func receive(_ event: KeyPress.Firing) {
        received.append(event)
        events.append(.fired)
    }
}

@Test func touchDeliveryUsesTheReleasePointAndTheKeyThatActs() throws {
    let waiting = try [Key.Kind.enter, .space, .char].map(key)
    let immediate = try key(.shift)
    let hits: [Key?] = [nil, immediate] + waiting.map(Optional.some)

    for (i, initial) in waiting.enumerated() {
        for (j, moveHit) in hits.enumerated() {
            for (k, releaseHit) in hits.enumerated() {
                let offset = CGFloat(i * 25 + j * 5 + k) / 64
                let down = location(1 + offset, 2, scale: 32)
                let moved = location(2 + offset, 5, scale: 36)
                let up = location(3 + offset, 7 + offset, scale: 40)
                let receiver = DeliveryReceiver()

                receiver.begin(1, key: initial, at: down)
                receiver.presses.move(1, to: moved, hit: { $0 == moved.point ? moveHit : nil })
                #expect(receiver.received.isEmpty)
                receiver.end(1, at: up, hit: { $0 == up.point ? releaseHit : nil })
                #expect(receiver.events == [.startHold(1), .endHold(1), .fired])

                let tracked = moveHit == immediate ? initial : moveHit ?? initial
                let acted = releaseHit == immediate ? tracked : releaseHit ?? tracked
                let event = try #require(receiver.received.first)
                #expect(receiver.received.count == 1)
                #expect(event.key == acted)
                #expect(event.location.point == up.point)
                #expect(event.location.scaleY == up.scaleY)
                #expect(event.phase == .applied)
            }
        }
    }
}

@Test func touchDeliveryMarksTheFirstFingerEarlyWhenASecondWaitingKeyBegins() throws {
    let waiting = try [Key.Kind.enter, .space, .char].map(key)
    let immediate = try key(.backspace)
    for (i, initial) in waiting.enumerated() {
        for (j, second) in waiting.enumerated() {
            let tracked = waiting[(i + j + 1) % waiting.count]
            let offset = CGFloat(i * 3 + j) / 32
            let down = location(1 + offset, 2, scale: 32)
            let onKey = location(2, 4 + offset, scale: 36)
            let lastTracked = location(3, 6 + offset, scale: 38)
            let up = location(4, 8 + offset, scale: 40)
            let receiver = DeliveryReceiver()

            receiver.begin(1, key: initial, at: down)
            receiver.presses.move(1, to: onKey, hit: { $0 == onKey.point ? tracked : nil })
            receiver.presses.move(1, to: lastTracked, hit: { _ in nil })
            receiver.begin(3, key: immediate, at: down)
            #expect(receiver.received.map(\.key) == [immediate])
            #expect(receiver.received.first?.phase == nil)

            receiver.begin(2, key: second, at: down)
            let early = try #require(receiver.received.last)
            #expect(receiver.received.count == 2)
            #expect(early.key == tracked)
            #expect(early.location.point == lastTracked.point)
            #expect(early.location.scaleY == lastTracked.scaleY)
            #expect(early.phase == .early)

            receiver.presses.move(1, to: up, hit: { _ in second })
            receiver.end(1, at: up, hit: { _ in second })
            receiver.end(3, at: up, hit: { _ in second })
            #expect(receiver.received.count == 2)
            receiver.end(2, at: up, hit: { _ in nil })
            #expect(receiver.events == [
                .startHold(1), .fired, .startHold(3), .fired, .startHold(2),
                .endHold(1), .endHold(3), .endHold(2), .fired,
            ])
            let released = try #require(receiver.received.last)
            #expect(receiver.received.count == 3)
            #expect(released.key == second)
            #expect(released.location.point == up.point)
            #expect(released.phase == .applied)
        }
    }
}
