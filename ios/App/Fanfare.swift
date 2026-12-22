#if !targetEnvironment(simulator)
import AVFoundation
#endif
import UIKit

/// Plays a save's haptics and, when the user turned sound on, its chime. Only saves play anything:
/// a key is the keyboard's to answer, and each keyboard answers it its own way.
@MainActor
final class Fanfare {
    private enum Buzz {
        case success
        case impact(UIImpactFeedbackGenerator.FeedbackStyle)
    }

    #if !targetEnvironment(simulator)
    private var players: [Peak: AVAudioPlayer] = [:]
    #endif
    private let notification = UINotificationFeedbackGenerator()

    func play(_ peak: Peak, sound: Bool) {
        for (delay, buzz) in Self.pattern(peak) {
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in self?.buzz(buzz) }
        }
        #if !targetEnvironment(simulator)
        guard sound else { return }
        // Ambient follows the silent switch and plays over music instead of stopping it.
        try? AVAudioSession.sharedInstance().setCategory(.ambient)
        try? AVAudioSession.sharedInstance().setActive(true)
        if players[peak] == nil {
            players[peak] = try? AVAudioPlayer(data: Chime.wav(Chime.notes(for: peak)))
        }
        players[peak]?.currentTime = 0
        players[peak]?.play()
        #endif
    }

    private static func pattern(_ peak: Peak) -> [(Double, Buzz)] {
        switch peak {
        case .save: [(0, .success)]
        case .rare: [(0, .success), (0.12, .impact(.light))]
        case .superRare: [(0, .success), (0.12, .impact(.heavy)), (0.24, .impact(.heavy))]
        case .levelUp: [(0, .success), (0.15, .impact(.rigid)), (0.3, .impact(.rigid)), (0.45, .impact(.heavy))]
        case .ultraRare:
            [(0, .impact(.heavy)), (0.1, .impact(.heavy)), (0.2, .impact(.heavy)), (0.35, .impact(.rigid)), (0.5, .success)]
        case .stageClear:
            [(0, .success), (0.15, .impact(.heavy)), (0.3, .impact(.heavy)), (0.45, .impact(.heavy)), (0.75, .success)]
        }
    }

    private func buzz(_ buzz: Buzz) {
        switch buzz {
        case .success: notification.notificationOccurred(.success)
        case .impact(let style): UIImpactFeedbackGenerator(style: style).impactOccurred()
        }
    }
}
