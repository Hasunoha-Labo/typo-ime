import SwiftUI

struct Celebration: Identifiable, Equatable {
    let id = UUID()
    let reward: Reward
}

/// Confetti and a flash across the screen. It never takes a touch, so the next prompt can be typed
/// through it.
struct ConfettiLayer: View {
    let reward: Reward
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var particles: [Particle] = []
    @State private var flash = 0.0

    var body: some View {
        GeometryReader { geometry in
            ZStack {
                Arcade.color(reward.sticker.rarity).opacity(flash).ignoresSafeArea()
                ParticleField(particles: particles)
            }
            .onAppear {
                guard !reduceMotion else { return }
                let size = geometry.size
                let now = Date()
                let peak = reward.peak
                particles = Particle.confetti(peak.confetti, from: CGPoint(x: size.width / 2, y: size.height - 30), width: size.width, date: now)
                if peak == .stageClear { particles += Particle.rain(80, width: size.width, date: now) }
                if peak >= .superRare {
                    flash = 0.5
                    withAnimation(.easeOut(duration: 0.7)) { flash = 0 }
                }
            }
        }
        .allowsHitTesting(false)
    }
}

/// What a save earned: its big words and the sticker it drew. It sits over the level and the setup,
/// so it never hides the prompt, the field or a notice.
struct RewardBanner: View {
    let reward: Reward
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var shown = false
    @State private var sweep = false

    /// Biggest first.
    private var headlines: [String] {
        var lines: [String] = []
        if reward.milestone == .stageClear { lines.append("STAGE CLEAR!") }
        if reward.leveledUp { lines.append("LEVEL UP!  Lv.\(reward.level.number)") }
        if case .count(let saved) = reward.milestone { lines.append("\(saved) 文とっぱ!") }
        if reward.firstToday { lines.append(reward.streak > 1 ? "🔥 \(reward.streak) 日れんぞく!" : "🔥 今日もスタート!") }
        return lines
    }

    var body: some View {
        let rarity = reward.sticker.rarity
        let color = Arcade.color(rarity)
        VStack(alignment: .leading, spacing: 6) {
            if let headline = headlines.first {
                Text(headline)
                    .font(Arcade.font(.title))
                    .foregroundStyle(LinearGradient(colors: [Arcade.gold, Arcade.pink, Arcade.cyan], startPoint: .leading, endPoint: .trailing))
                    .shadow(color: Arcade.pink.opacity(0.8), radius: 10)
                    .lineLimit(1)
                    .minimumScaleFactor(0.6)
                    // A phase animator ends on its first phase.
                    .phaseAnimator([1.0, 1.25, 0.94], trigger: shown) { text, scale in
                        text.scaleEffect(reduceMotion ? 1 : scale, anchor: .leading)
                    } animation: { _ in .spring(duration: 0.28, bounce: 0.5) }
            }
            HStack(spacing: 12) {
                Text(reward.sticker.emoji)
                    .font(.system(size: 42))
                    .phaseAnimator([0.0, -18, 16, -9, 0], trigger: shown) { emoji, angle in
                        emoji
                            .rotationEffect(.degrees(reduceMotion ? 0 : angle))
                            .scaleEffect(reduceMotion || angle == 0 ? 1 : 1.15)
                    } animation: { _ in .spring(duration: 0.2, bounce: 0.4) }
                VStack(alignment: .leading, spacing: 1) {
                    HStack(spacing: 6) {
                        Text(rarity.label)
                            .font(Arcade.font(.caption))
                            .foregroundStyle(Arcade.ink)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(Capsule().fill(color))
                        Text(reward.isNew ? "NEW!" : "×\(reward.copies)")
                            .font(Arcade.font(.caption))
                            .foregroundStyle(reward.isNew ? Arcade.lime : Arcade.dim)
                        Text(reward.sticker.name).font(Arcade.font(.headline)).foregroundStyle(.white)
                    }
                    Text(headlines.dropFirst().first ?? "\(rarity.name)をゲット")
                        .font(Arcade.font(.caption, .bold))
                        .foregroundStyle(Arcade.dim)
                }
                .lineLimit(1)
                .minimumScaleFactor(0.7)
                Spacer(minLength: 4)
                Text("+\(reward.xp) XP").font(Arcade.font(.headline)).foregroundStyle(Arcade.lime)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 24).fill(Arcade.ink.opacity(0.95)))
        .overlay {
            if rarity == .ultraRare && !reduceMotion {
                TimelineView(.animation) { timeline in
                    RoundedRectangle(cornerRadius: 24).strokeBorder(
                        AngularGradient(colors: Arcade.neon + [Arcade.pink], center: .center, angle: .degrees(timeline.date.timeIntervalSinceReferenceDate * 300)),
                        lineWidth: 3.5
                    )
                }
            } else {
                RoundedRectangle(cornerRadius: 24).strokeBorder(rarity == .ultraRare ? AnyShapeStyle(Arcade.rainbow) : AnyShapeStyle(color), lineWidth: 2.5)
            }
        }
        .overlay {
            if rarity >= .rare && !reduceMotion {
                GeometryReader { geometry in
                    LinearGradient(colors: [.clear, .white.opacity(0.45), .clear], startPoint: .leading, endPoint: .trailing)
                        .frame(width: 70)
                        .rotationEffect(.degrees(18))
                        .offset(x: sweep ? geometry.size.width + 70 : -140)
                }
                .clipShape(RoundedRectangle(cornerRadius: 24))
            }
        }
        .shadow(color: color.opacity(0.65), radius: 18)
        .padding(.horizontal, 12)
        .allowsHitTesting(false)
        .accessibilityElement(children: .combine)
        .onAppear {
            shown = true
            withAnimation(.easeInOut(duration: 0.9).delay(0.15)) { sweep = true }
        }
    }
}

/// Every sticker, the missing ones as shadows.
struct StickerBook: View {
    let book: RewardBook
    let today: Int
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    HStack(alignment: .firstTextBaseline) {
                        Text("\(book.collected)").font(Arcade.font(.largeTitle))
                        Text("/ \(Sticker.all.count) しゅるい").font(Arcade.font(.headline, .bold)).foregroundStyle(Arcade.dim)
                    }
                    .foregroundStyle(.white)
                    HStack(spacing: 8) {
                        Chip(icon: "star.fill", text: "Lv.\(book.level.number)", color: Arcade.pink)
                        Chip(icon: "flag.checkered", text: "ステージ \(book.stages)", color: Arcade.gold)
                        Chip(icon: "sun.max.fill", text: "今日 \(book.saves(on: today))", color: Arcade.cyan)
                    }
                    ForEach(Rarity.allCases.reversed(), id: \.self) { rarity in
                        VStack(alignment: .leading, spacing: 8) {
                            Text("\(rarity.label)  \(rarity.name)")
                                .font(Arcade.font(.headline))
                                .foregroundStyle(Arcade.color(rarity))
                            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 10), count: 4), spacing: 10) {
                                ForEach(Sticker.all.filter { $0.rarity == rarity }) { sticker in
                                    tile(sticker, copies: book.stickers[sticker.id] ?? 0)
                                }
                            }
                        }
                    }
                }
                .padding(16)
            }
            .background(Arcade.ink.ignoresSafeArea())
            .navigationTitle("ずかん")
            .navigationBarTitleDisplayMode(.inline)
            .toolbarBackground(Arcade.ink, for: .navigationBar)
            .toolbarBackground(.visible, for: .navigationBar)
            .toolbarColorScheme(.dark, for: .navigationBar)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("閉じる") { dismiss() }.tint(Arcade.cyan) }
            }
        }
    }

    private func tile(_ sticker: Sticker, copies: Int) -> some View {
        let color = Arcade.color(sticker.rarity)
        return VStack(spacing: 4) {
            Text(sticker.emoji)
                .font(.system(size: 36))
                .colorMultiply(copies > 0 ? .white : .black)
                .opacity(copies > 0 ? 1 : 0.35)
            Text(copies > 0 ? sticker.name : "？？？")
                .font(Arcade.font(.caption2, .bold))
                .lineLimit(1)
                .minimumScaleFactor(0.6)
                .foregroundStyle(copies > 0 ? .white : Arcade.dim)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 14).fill(Arcade.panel))
        .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(copies > 0 ? color.opacity(0.8) : Arcade.line, lineWidth: copies > 0 ? 2 : 1))
        .overlay(alignment: .topTrailing) {
            if copies > 1 {
                Text("×\(copies)")
                    .font(Arcade.font(.caption2))
                    .foregroundStyle(Arcade.ink)
                    .padding(.horizontal, 5)
                    .background(Capsule().fill(color))
                    .offset(x: 4, y: -6)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(copies > 0 ? "\(sticker.name)、\(sticker.rarity.name)、\(copies) 枚" : "まだ持っていない\(sticker.rarity.name)")
    }
}
