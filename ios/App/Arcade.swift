import Observation
import SwiftUI

/// The collection screen's look. Its colors are set here rather than through a dark color scheme,
/// since a dark trait on the field would turn Apple's keyboard and Gboard dark and maybe not Typo
/// 日本語.
enum Arcade {
    static let ink = Color(red: 0.07, green: 0.03, blue: 0.16)
    static let panel = Color.white.opacity(0.08)
    static let line = Color.white.opacity(0.16)
    static let dim = Color.white.opacity(0.65)
    static let pink = Color(red: 1.0, green: 0.27, blue: 0.62)
    static let violet = Color(red: 0.56, green: 0.36, blue: 1.0)
    static let cyan = Color(red: 0.22, green: 0.88, blue: 1.0)
    static let lime = Color(red: 0.64, green: 1.0, blue: 0.32)
    static let gold = Color(red: 1.0, green: 0.8, blue: 0.22)
    static let orange = Color(red: 1.0, green: 0.52, blue: 0.2)
    static let neon = [pink, violet, cyan, lime, gold]
    static let rainbow = AngularGradient(colors: neon + [pink], center: .center)

    static func color(_ rarity: Rarity) -> Color {
        switch rarity {
        case .normal: Color(white: 0.85)
        case .rare: cyan
        case .superRare: gold
        case .ultraRare: pink
        }
    }

    static func font(_ style: Font.TextStyle, _ weight: Font.Weight = .black) -> Font {
        .system(style, design: .rounded, weight: weight)
    }
}

/// Each change of the field, whatever made it: a key, a backspace, a conversion. Only the small
/// views that react to it read it, so a keystroke redraws them and not the screen.
@Observable
@MainActor
final class TypingPulse {
    private(set) var beats = 0
    private(set) var caret = CGPoint.zero
    private(set) var length = 0

    func beat(caret: CGPoint, length: Int) {
        self.caret = caret
        self.length = length
        beats += 1
    }

    func clear() { length = 0 }
}

struct Backdrop: View {
    let pulse: TypingPulse
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let beat = Double(pulse.beats)
        let reach = reduceMotion ? 0 : 0.09
        let wobble = { (rate: Double) in Float(sin(beat * rate) * reach) }
        MeshGradient(
            width: 3, height: 3,
            points: [
                [0, 0], [0.5, 0], [1, 0],
                [0, 0.5 + wobble(1.3)], [0.5 + wobble(1.7), 0.5 + wobble(2.3)], [1, 0.5 + wobble(1.1)],
                [0, 1], [0.5 + wobble(0.9), 1], [1, 1],
            ],
            colors: [
                Arcade.ink, Color(red: 0.32, green: 0.06, blue: 0.5), Arcade.ink,
                Color(red: 0.05, green: 0.16, blue: 0.48), Color(red: 0.55, green: 0.06, blue: 0.42), Color(red: 0.02, green: 0.32, blue: 0.42),
                Arcade.ink, Color(red: 0.2, green: 0.04, blue: 0.36), Arcade.ink,
            ]
        )
        .hueRotation(.degrees(beat * 5))
        .animation(.spring(duration: 0.7, bounce: 0.45), value: pulse.beats)
        .ignoresSafeArea()
    }
}

/// The card behind the field. It pulses with each change and glows brighter the longer the text
/// grows, by `Charge`.
struct FieldGlow: View {
    let pulse: TypingPulse
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let charge = Charge.level(length: pulse.length)
        let bump = reduceMotion ? 1.0 : 1.03
        RoundedRectangle(cornerRadius: 22)
            .fill(Color.black.opacity(0.35))
            .overlay {
                RoundedRectangle(cornerRadius: 22)
                    .strokeBorder(
                        AngularGradient(colors: Arcade.neon + [Arcade.pink], center: .center, angle: .degrees(Double(pulse.beats) * 14)),
                        lineWidth: 2 + 2.5 * charge
                    )
            }
            .shadow(color: Arcade.pink.opacity(0.25 + 0.55 * charge), radius: 6 + 18 * charge)
            .keyframeAnimator(initialValue: 1.0, trigger: pulse.beats) { card, scale in
                card.scaleEffect(scale)
            } keyframes: { _ in
                SpringKeyframe(bump, duration: 0.06)
                SpringKeyframe(1, duration: 0.4, spring: .bouncy)
            }
            .animation(.easeOut(duration: 0.3), value: pulse.beats)
            .overlay(alignment: .topLeading) {
                if pulse.length == 0 {
                    Text("ここに打つ")
                        .font(Arcade.font(.title3, .bold))
                        .foregroundStyle(Arcade.dim.opacity(0.6))
                        .padding(.horizontal, 18)
                        .padding(.vertical, 16)
                }
            }
    }
}

/// Sparks from the caret on each change of the field.
struct Sparks: View {
    let pulse: TypingPulse
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var particles: [Particle] = []

    var body: some View {
        ParticleField(particles: particles)
            .onChange(of: pulse.beats) {
                guard !reduceMotion else { return }
                let now = Date()
                particles = Array(particles.filter { $0.alive(at: now) }.suffix(40)) + Particle.sparks(at: pulse.caret, hue: pulse.beats, date: now)
            }
            .task(id: pulse.beats) {
                try? await Task.sleep(for: .seconds(Particle.sparkLife))
                particles.removeAll { !$0.alive(at: Date()) }
            }
    }
}

struct Particle {
    enum Shape { case dot, square, star }

    static let sparkLife = 0.55

    let birth: Date
    let life: Double
    let origin: CGPoint
    let velocity: CGVector
    let gravity: Double
    let spin: Double
    let size: CGFloat
    let color: Color
    let shape: Shape

    func alive(at date: Date) -> Bool { date.timeIntervalSince(birth) < life }

    static func sparks(at origin: CGPoint, hue: Int, date: Date) -> [Particle] {
        (0..<9).map { i in
            let angle = Double.random(in: 0..<(2 * .pi))
            let speed = Double.random(in: 90...210)
            return Particle(
                birth: date, life: sparkLife, origin: origin,
                velocity: CGVector(dx: cos(angle) * speed, dy: sin(angle) * speed - 40), gravity: 160,
                spin: Double.random(in: -6...6), size: CGFloat.random(in: 5...12),
                color: Arcade.neon[(hue + i) % Arcade.neon.count], shape: i.isMultiple(of: 3) ? .star : .dot
            )
        }
    }

    /// A burst that rises from `origin` and falls back down.
    static func confetti(_ count: Int, from origin: CGPoint, width: CGFloat, date: Date) -> [Particle] {
        (0..<count).map { i in
            Particle(
                birth: date + Double.random(in: 0...0.15), life: Double.random(in: 1.4...2.1), origin: origin,
                velocity: CGVector(dx: Double.random(in: -1...1) * width * 0.75, dy: -Double.random(in: 420...820)),
                gravity: 900, spin: Double.random(in: -9...9), size: CGFloat.random(in: 7...13),
                color: Arcade.neon[i % Arcade.neon.count], shape: [.square, .dot, .star][i % 3]
            )
        }
    }

    /// Confetti falling from the top across the screen.
    static func rain(_ count: Int, width: CGFloat, date: Date) -> [Particle] {
        (0..<count).map { i in
            Particle(
                birth: date + Double.random(in: 0...1.2), life: 2.4, origin: CGPoint(x: CGFloat.random(in: 0...width), y: -20),
                velocity: CGVector(dx: Double.random(in: -40...40), dy: Double.random(in: 120...260)),
                gravity: 220, spin: Double.random(in: -6...6), size: CGFloat.random(in: 7...12),
                color: Arcade.neon[i % Arcade.neon.count], shape: [.square, .star][i % 2]
            )
        }
    }
}

/// Draws particles on one canvas, ticking only while there are some.
struct ParticleField: View {
    let particles: [Particle]

    var body: some View {
        TimelineView(.animation(paused: particles.isEmpty)) { timeline in
            Canvas { context, _ in
                for particle in particles {
                    let t = timeline.date.timeIntervalSince(particle.birth)
                    guard t >= 0, t < particle.life else { continue }
                    var piece = context
                    piece.translateBy(
                        x: particle.origin.x + particle.velocity.dx * t,
                        y: particle.origin.y + particle.velocity.dy * t + particle.gravity * t * t / 2
                    )
                    piece.rotate(by: .radians(particle.spin * t))
                    piece.opacity = min(1, (particle.life - t) / 0.35)
                    let s = particle.size
                    let rect = CGRect(x: -s / 2, y: -s / 2, width: s, height: s)
                    let path = switch particle.shape {
                    case .dot: Path(ellipseIn: rect)
                    case .square: Path(CGRect(x: -s / 2, y: -s / 4, width: s, height: s / 2))
                    case .star: Self.star(in: rect)
                    }
                    piece.fill(path, with: .color(particle.color))
                }
            }
        }
        .allowsHitTesting(false)
    }

    private static func star(in rect: CGRect) -> Path {
        var path = Path()
        let c = CGPoint(x: rect.midX, y: rect.midY)
        let r = rect.width / 2
        for i in 0..<8 {
            let angle = Double(i) * .pi / 4 - .pi / 2
            let radius = i.isMultiple(of: 2) ? r : r * 0.32
            let point = CGPoint(x: c.x + cos(angle) * radius, y: c.y + sin(angle) * radius)
            if i == 0 { path.move(to: point) } else { path.addLine(to: point) }
        }
        path.closeSubpath()
        return path
    }
}

struct ChunkyButtonStyle: ButtonStyle {
    var colors: [Color]
    var compact = false
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        let fill = isEnabled ? colors : [Color(white: 0.32), Color(white: 0.26)]
        let pressed = configuration.isPressed
        configuration.label
            .font(Arcade.font(compact ? .subheadline : .headline))
            .lineLimit(1)
            .minimumScaleFactor(0.7)
            .foregroundStyle(.white.opacity(isEnabled ? 1 : 0.5))
            .padding(.vertical, 14)
            .padding(.horizontal, compact ? 12 : 18)
            .background {
                Capsule()
                    .fill(LinearGradient(colors: fill, startPoint: .top, endPoint: .bottom))
                    .overlay(Capsule().strokeBorder(.white.opacity(0.35), lineWidth: 1.5))
                    .background(Capsule().fill(.black.opacity(0.45)).offset(y: pressed ? 1 : 5))
            }
            .offset(y: pressed ? 4 : 0)
            .shadow(color: (isEnabled ? fill[0] : .clear).opacity(0.5), radius: 12)
            .animation(.spring(duration: 0.2, bounce: 0.5), value: pressed)
    }
}

struct Chip: View {
    let icon: String
    let text: String
    let color: Color

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: icon)
            Text(text).contentTransition(.numericText())
        }
        .font(Arcade.font(.subheadline))
        .foregroundStyle(color)
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(Capsule().fill(color.opacity(0.16)).overlay(Capsule().strokeBorder(color.opacity(0.5))))
    }
}

struct LevelMeter: View {
    let level: Level

    var body: some View {
        HStack(spacing: 8) {
            Text("Lv.\(level.number)")
                .font(Arcade.font(.subheadline))
                .contentTransition(.numericText())
                .foregroundStyle(.white)
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(Capsule().fill(LinearGradient(colors: [Arcade.pink, Arcade.violet], startPoint: .leading, endPoint: .trailing)))
            GeometryReader { geometry in
                ZStack(alignment: .leading) {
                    Capsule().fill(Arcade.line)
                    Capsule()
                        .fill(LinearGradient(colors: [Arcade.cyan, Arcade.lime], startPoint: .leading, endPoint: .trailing))
                        .frame(width: max(10, geometry.size.width * CGFloat(level.into) / CGFloat(level.span)))
                        .shadow(color: Arcade.cyan.opacity(0.7), radius: 5)
                }
            }
            .frame(height: 9)
        }
        .animation(.spring(duration: 0.8, bounce: 0.3), value: level)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("レベル \(level.number)、次まで \(level.span - level.into)")
    }
}

/// The setup's saved prompts out of all of them.
struct StageRing: View {
    let saved: Int
    let total: Int

    var body: some View {
        ZStack {
            Circle().stroke(Arcade.line, lineWidth: 7)
            Circle()
                .trim(from: 0, to: total > 0 ? CGFloat(saved) / CGFloat(total) : 0)
                .stroke(Arcade.rainbow, style: StrokeStyle(lineWidth: 7, lineCap: .round))
                .rotationEffect(.degrees(-90))
                .shadow(color: Arcade.pink.opacity(0.6), radius: 6)
            VStack(spacing: -3) {
                Text("\(saved)").font(Arcade.font(.title3)).contentTransition(.numericText())
                Text("/\(total)").font(Arcade.font(.caption2, .bold)).foregroundStyle(Arcade.dim)
            }
            .foregroundStyle(.white)
        }
        .animation(.spring(duration: 0.6, bounce: 0.4), value: saved)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(total) 文中 \(saved) 文")
    }
}
