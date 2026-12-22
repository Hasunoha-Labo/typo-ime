import Foundation

/// The collection screen's sounds, synthesized so the app ships no audio files.
enum Chime {
    struct Note: Equatable {
        /// Semitones from A4.
        let pitch: Int
        let at: Double
        let length: Double

        var frequency: Double { 440 * pow(2, Double(pitch) / 12) }
    }

    static func notes(for peak: Peak) -> [Note] {
        func run(_ pitches: [Int], step: Double, length: Double = 0.5) -> [Note] {
            pitches.enumerated().map { Note(pitch: $1, at: Double($0) * step, length: length) }
        }
        // C6 is 15 semitones above A4.
        switch peak {
        case .save: return run([19, 26], step: 0.07, length: 0.35)
        case .rare: return run([15, 19, 22, 27], step: 0.06)
        case .superRare: return run([15, 19, 22, 27, 31, 34], step: 0.055)
        case .levelUp:
            return run([10, 15, 19, 22, 27], step: 0.08) + [27, 31, 34].map { Note(pitch: $0, at: 0.45, length: 0.8) }
        case .ultraRare:
            return run([15, 19, 22, 27, 31, 34, 39, 43], step: 0.05, length: 0.7)
        case .stageClear:
            return run([15, 15, 15], step: 0.12, length: 0.15) + [22, 27, 31].map { Note(pitch: $0, at: 0.4, length: 0.9) }
        }
    }

    /// Bell-like notes as a mono 16-bit PCM WAV file.
    static func wav(_ notes: [Note], sampleRate: Int = 44_100) -> Data {
        let end = notes.map { $0.at + $0.length }.max() ?? 0
        let count = Int((end * Double(sampleRate)).rounded(.up))
        var mix = [Double](repeating: 0, count: count)
        for note in notes {
            let first = Int(note.at * Double(sampleRate))
            let last = min(count, first + Int(note.length * Double(sampleRate)))
            for i in first..<last {
                let t = Double(i - first) / Double(sampleRate)
                let envelope = min(1, t / 0.004) * exp(-t * 7 / note.length)
                let phase = 2 * Double.pi * note.frequency * t
                mix[i] += envelope * (sin(phase) + 0.35 * sin(2 * phase) + 0.12 * sin(3 * phase))
            }
        }
        let loudest = mix.map(abs).max() ?? 0
        let scale = loudest > 0 ? 0.7 / loudest : 0
        var data = Data()
        func append<T: FixedWidthInteger>(_ value: T) { withUnsafeBytes(of: value.littleEndian) { data.append(contentsOf: $0) } }
        data.append(contentsOf: Array("RIFF".utf8))
        append(UInt32(36 + count * 2))
        data.append(contentsOf: Array("WAVEfmt ".utf8))
        append(UInt32(16))
        append(UInt16(1))
        append(UInt16(1))
        append(UInt32(sampleRate))
        append(UInt32(sampleRate * 2))
        append(UInt16(2))
        append(UInt16(16))
        data.append(contentsOf: Array("data".utf8))
        append(UInt32(count * 2))
        for sample in mix { append(Int16((sample * scale * Double(Int16.max)).rounded())) }
        return data
    }
}
