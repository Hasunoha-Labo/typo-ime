import Foundation
import os
import ZenzProbeFFI

/// One configuration of the probe, from JSON: runtime (llama or coreai), model (xsmall or small)
/// and the runtime's options. The app and the keyboard both run it, each in a fresh process,
/// since llama.cpp initializes once per process and memory before and after opening a model
/// means something only in a fresh one.
enum Probe {
    private static let log = Logger(subsystem: "local.ime-poc.zenzprobe", category: "probe")

    /// Runs `config` with the models and fixtures found first in `models`, appends its report to
    /// `results`/results.jsonl and returns it.
    static func run(_ config: String, models: [URL], results: URL) async -> String {
        let thermalStart = ProcessInfo.processInfo.thermalState
        var report: [String: Any]
        do {
            guard let options = try JSONSerialization.jsonObject(with: Data(config.utf8)) as? [String: Any],
                  let model = options["model"] as? String
            else { throw ProbeError("PROBE_CONFIG needs a model") }
            func file(_ name: String) -> URL {
                let candidates = models.map { $0.appending(path: name) }
                return candidates.first { FileManager.default.fileExists(atPath: $0.path) } ?? candidates[0]
            }
            let pools = file("pools-\(model).json")
            switch options["runtime"] as? String {
            case "llama":
                let gguf = file("zenz-v3.2-\(model)-Q5_K_M.gguf")
                report = try await Task.detached(priority: .userInitiated) {
                    try llama(gguf: gguf, pools: pools, options: config)
                }.value
            case "coreai":
                let variant = options["variant"] as? String ?? "b8"
                let url = file("zenz-\(model)-\(variant).aimodel")
                report = try await CoreAIProbe.run(model: url, pools: pools, options: options)
            default:
                throw ProbeError("runtime is llama or coreai")
            }
        } catch {
            report = ["error": "\(error)"]
        }
        report["config"] = config
        report["thermal_start"] = thermalStart.rawValue
        return record(report, in: results)
    }

    /// Adds the date and OS to `report`, appends it to `directory`/results.jsonl, logs it and
    /// returns the line.
    @discardableResult
    static func record(_ report: [String: Any], in directory: URL) -> String {
        var report = report
        report["date"] = ISO8601DateFormatter().string(from: Date())
        report["os"] = ProcessInfo.processInfo.operatingSystemVersionString
        report["thermal_end"] = ProcessInfo.processInfo.thermalState.rawValue
        let line = (try? JSONSerialization.data(withJSONObject: report, options: [.sortedKeys]))
            .map { String(decoding: $0, as: UTF8.self) } ?? "{\"error\": \"unserializable report\"}"
        let url = directory.appending(path: "results.jsonl")
        let data = Data((line + "\n").utf8)
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            _ = try? handle.seekToEnd()
            try? handle.write(contentsOf: data)
        } else {
            try? data.write(to: url)
        }
        log.notice("\(line, privacy: .public)")
        return line
    }

    private static func llama(gguf: URL, pools: URL, options: String) throws -> [String: Any] {
        guard let raw = zenz_probe_run(gguf.path, pools.path, options) else { throw ProbeError("no report") }
        defer { zenz_probe_free(raw) }
        let object = try JSONSerialization.jsonObject(with: Data(String(cString: raw).utf8))
        guard let report = object as? [String: Any] else { throw ProbeError("report is not an object") }
        return report
    }

    static func memory() -> Any {
        guard let raw = zenz_probe_memory() else { return NSNull() }
        defer { zenz_probe_free(raw) }
        return (try? JSONSerialization.jsonObject(with: Data(String(cString: raw).utf8))) ?? NSNull()
    }
}

struct ProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ description: String) { self.description = description }
}
