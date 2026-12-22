import CoreAI
import Foundation

/// zenz through Core AI. The converted models (ios/Probe/zenz_coreai.py) take
/// token ids and return logits for every position, so a conversion's score is the sum of its
/// tokens' log-softmax after the prompt, computed here as llama.cpp's scorer computes it.
/// The `dyn` variant scores one conversion per call at its own length; `b8` scores up to 8 per
/// call, each padded to 48 tokens, since the Neural Engine wants static shapes.
enum CoreAIProbe {
    struct Fixture: Decodable {
        let model: String
        let pools: [Pool]
    }

    struct Pool: Decodable {
        let reading: String
        let prompt: [Int32]
        let candidates: [Candidate]
    }

    struct Candidate: Decodable {
        let surface: String
        let tokens: [Int32]
        let top8: Bool
        let score: Double
    }

    static let batch = 8
    static let width = 48
    static let vocab = 6000

    static func run(model url: URL, pools: URL, options: [String: Any]) async throws -> [String: Any] {
        let fixture = try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: pools))
        let maxPools = options["max_pools"] as? Int ?? fixture.pools.count
        let poolsUsed = Array(fixture.pools.prefix(maxPools))
        var specialization: SpecializationOptions = switch options["compute"] as? String {
        case "cpu": .cpuOnly
        case "gpu": SpecializationOptions(preferredComputeUnitKind: .gpu)
        case "ane": SpecializationOptions(preferredComputeUnitKind: .neuralEngine)
        default: .default
        }
        let batched = url.lastPathComponent.contains("-b8")
        specialization.expectFrequentReshapes = !batched && (options["reshapes"] as? Bool ?? false)
        // AIModelCache.model(for:options:) would answer whether a specialization is cached, but
        // it returns the model, loaded; the cache's size on disk answers without loading.
        let clearCache = options["clear_cache"] as? Bool ?? false
        if clearCache { try AIModelCache.default.deleteEntries(for: url) }
        let cacheBefore = Self.cacheMiB()
        let before = Probe.memory()
        let clock = ContinuousClock()
        let loadStart = clock.now
        let model = try await AIModel.specialize(contentsOf: url, options: specialization)
        guard let function = try model.loadFunction(named: "main") else { throw ProbeError("no main function") }
        let loadMs = ms(clock.now - loadStart)
        let loaded = Probe.memory()
        let scorer = Scorer(function: function, batched: batched, reuseOutput: options["output_views"] as? Bool ?? false)

        let firstStart = clock.now
        _ = try await scorer.score(poolsUsed[0], top8Only: true)
        let firstMs = ms(clock.now - firstStart)
        let first = Probe.memory()

        var runs: [String: Any] = [:]
        var diffs: [Double] = []
        var sameBest = 0
        var footprints: [Any] = []
        var top8Done: Any = NSNull()
        for (label, top8Only) in [("top8", true), ("pool", false)] {
            var times: [Double] = []
            var inference: [Double] = []
            var entries = 0
            for (index, pool) in poolsUsed.enumerated() {
                if index % 50 == 0 { footprints.append((Probe.memory() as? [String: Any])?["phys_footprint"] ?? NSNull()) }
                let start = clock.now
                let (scores, used, inferenceMs) = try await scorer.score(pool, top8Only: top8Only)
                times.append(ms(clock.now - start))
                inference.append(inferenceMs)
                entries += used.count
                if !top8Only {
                    for (s, c) in zip(scores, pool.candidates) { diffs.append(abs(s - c.score)) }
                    let top8 = pool.candidates.indices.filter { pool.candidates[$0].top8 }
                    let ours = top8.max { scores[$0] < scores[$1] }
                    let mac = top8.max { pool.candidates[$0].score < pool.candidates[$1].score }
                    if ours == mac { sameBest += 1 }
                }
            }
            var summary = Self.summary(times)
            summary["entries_per_pool"] = Double(entries) / Double(poolsUsed.count)
            summary["inference_p50_ms"] = Self.summary(inference)["p50_ms"]
            runs[label] = summary
            if top8Only { top8Done = Probe.memory() }
        }
        diffs.sort()
        return [
            "runtime": "coreai",
            "model": fixture.model,
            "variant": url.lastPathComponent,
            "compute": options["compute"] as? String ?? "default",
            "allowed_compute": specialization.allowedComputeUnitKinds.map { "\($0)" }.sorted(),
            "available_compute": ComputeUnitKind.availableKinds.map { "\($0)" }.sorted(),
            "architecture": AIModel.deviceArchitectureName,
            "cache_cleared": clearCache,
            "cache_mib_before": cacheBefore,
            "cache_mib_after": Self.cacheMiB(),
            "load_ms": loadMs,
            "first_pool_ms": firstMs,
            "memory": ["before": before, "opened": loaded, "first_pool": first, "top8_done": top8Done, "end": Probe.memory()],
            "footprint_every_50_pools": footprints,
            "output_views": scorer.reuseOutput,
            "top8": runs["top8"] ?? [:],
            "pool": runs["pool"] ?? [:],
            "agreement": [
                "median_abs_diff": diffs[diffs.count / 2],
                "max_abs_diff": diffs[diffs.count - 1],
                "same_best_top8": sameBest,
                "pools": poolsUsed.count,
            ],
        ]
    }

    static func ms(_ d: Duration) -> Double { d / .milliseconds(1) }

    /// MiB of specialized models under the container's Library, where Core AI keeps them
    /// (`<container>/<Caches or Application Support>/coreai-cache/…`).
    static func cacheMiB() -> Double {
        let files = FileManager.default.enumerator(
            at: URL.libraryDirectory, includingPropertiesForKeys: [.totalFileAllocatedSizeKey]
        )
        var bytes = 0
        while let file = files?.nextObject() as? URL {
            guard file.path.contains("/coreai-cache/") else { continue }
            bytes += (try? file.resourceValues(forKeys: [.totalFileAllocatedSizeKey]))?.totalFileAllocatedSize ?? 0
        }
        return Double(bytes) / 1_048_576
    }

    static func summary(_ values: [Double]) -> [String: Any] {
        let sorted = values.sorted()
        let at = { (q: Double) in sorted[Int((Double(sorted.count - 1) * q).rounded())] }
        return ["pools": sorted.count, "p50_ms": at(0.5), "p95_ms": at(0.95), "max_ms": sorted[sorted.count - 1]]
    }

    final class Scorer {
        let function: InferenceFunction
        let batched: Bool
        /// Whether b8 writes into one logits array of ours (`outputViews:`) instead of one Core AI
        /// allocates per call.
        let reuseOutput: Bool
        private var output: NDArray?

        init(function: InferenceFunction, batched: Bool, reuseOutput: Bool) {
            self.function = function
            self.batched = batched
            self.reuseOutput = batched && reuseOutput
        }

        /// The scores of the pool's conversions (its top8 ones only with `top8Only`), the
        /// conversions scored, and the milliseconds spent inside Core AI.
        func score(_ pool: Pool, top8Only: Bool) async throws -> ([Double], [Candidate], Double) {
            let used = top8Only ? pool.candidates.filter(\.top8) : pool.candidates
            var scores: [Double] = []
            var inference = 0.0
            let clock = ContinuousClock()
            if batched {
                for start in stride(from: 0, to: used.count, by: CoreAIProbe.batch) {
                    let group = Array(used[start ..< min(start + CoreAIProbe.batch, used.count)])
                    var ids = [Int32](repeating: 0, count: CoreAIProbe.batch * CoreAIProbe.width)
                    for (row, c) in group.enumerated() {
                        for (i, t) in (pool.prompt + c.tokens.dropLast()).enumerated() {
                            ids[row * CoreAIProbe.width + i] = t
                        }
                    }
                    let input = NDArray(scalars: ids, shape: [CoreAIProbe.batch, CoreAIProbe.width])
                    let t = clock.now
                    let logits: NDArray
                    if reuseOutput {
                        // take() leaves the array uniquely referenced, so mutableView does not copy it.
                        var buffer = output.take()
                            ?? NDArray(shape: [CoreAIProbe.batch, CoreAIProbe.width, CoreAIProbe.vocab], scalarType: .float16)
                        var views = InferenceFunction.MutableViews()
                        views.insert(buffer.mutableView(as: Float16.self), for: "logits")
                        _ = try await function.run(inputs: ["tokens": input], outputViews: views)
                        logits = buffer
                        output = buffer
                    } else {
                        var outputs = try await function.run(inputs: ["tokens": input])
                        guard let array = outputs.remove("logits")?.ndArray else { throw ProbeError("no logits") }
                        logits = array
                    }
                    inference += CoreAIProbe.ms(clock.now - t)
                    for (row, c) in group.enumerated() {
                        scores.append(try Self.logProb(logits, row: row, prompt: pool.prompt.count, tokens: c.tokens))
                    }
                }
            } else {
                for c in used {
                    let ids = pool.prompt + c.tokens.dropLast()
                    let input = NDArray(scalars: ids, shape: [1, ids.count])
                    let t = clock.now
                    var outputs = try await function.run(inputs: ["tokens": input])
                    inference += CoreAIProbe.ms(clock.now - t)
                    guard let logits = outputs.remove("logits")?.ndArray else { throw ProbeError("no logits") }
                    scores.append(try Self.logProb(logits, row: 0, prompt: pool.prompt.count, tokens: c.tokens))
                }
            }
            return (scores, used, inference)
        }

        /// log P(tokens | prompt) from logits [batch, positions, vocab]: the token at position
        /// prompt + j is predicted at position prompt + j - 1.
        static func logProb(_ logits: NDArray, row: Int, prompt: Int, tokens: [Int32]) throws -> Double {
            let shape = logits.shape
            guard shape.count == 3 else { throw ProbeError("logits shape \(shape)") }
            let (positions, vocab) = (shape[1], shape[2])
            func sum<T: BinaryFloatingPoint>(_ p: UnsafePointer<T>) -> Double {
                var total = 0.0
                for (j, token) in tokens.enumerated() {
                    let base = (row * positions + prompt - 1 + j) * vocab
                    var top = -Float.infinity
                    for v in 0 ..< vocab { top = max(top, Float(p[base + v])) }
                    var exps: Float = 0
                    for v in 0 ..< vocab { exps += expf(Float(p[base + v]) - top) }
                    total += Double(Float(p[base + Int(token)]) - top) - Double(logf(exps))
                }
                return total
            }
            switch logits.scalarType {
            case .float16:
                return logits.view(as: Float16.self).withUnsafePointer { p, _, _ in sum(p) }
            case .float32:
                return logits.view(as: Float.self).withUnsafePointer { p, _, _ in sum(p) }
            default:
                throw ProbeError("logits are \(logits.scalarType)")
            }
        }
    }
}
