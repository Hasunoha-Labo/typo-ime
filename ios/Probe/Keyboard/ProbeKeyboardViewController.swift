import Foundation
import UIKit

/// The probe inside a keyboard extension, whose memory limit and access to Metal and the Neural
/// Engine are what Stage 1 depends on. Each press of the button runs the next configuration of
/// `plan`; then the keyboard exits, so the next one starts in a fresh process when the keyboard
/// is opened again. The models are in the extension's own bundle, as the real keyboard bundles
/// its tables, so nothing needs Full Access. Reports go to the extension's
/// Documents/results.jsonl and the log, each run preceded by a line with the memory before it,
/// which gives the limit (phys_footprint + limit_remaining) even if the run is killed.
final class ProbeKeyboardViewController: UIInputViewController {
    static let plan = [
        #"{"runtime":"llama","model":"xsmall","threads":1,"max_pools":100}"#,
        #"{"runtime":"llama","model":"xsmall","threads":2,"max_pools":100}"#,
        #"{"runtime":"coreai","model":"xsmall","variant":"b8","compute":"gpu","clear_cache":true,"max_pools":100}"#,
        #"{"runtime":"coreai","model":"xsmall","variant":"b8","compute":"ane","clear_cache":true,"max_pools":100}"#,
        #"{"runtime":"coreai","model":"xsmall","variant":"b8","compute":"ane","max_pools":100}"#,
        #"{"runtime":"coreai","model":"xsmall","variant":"b8","compute":"default","max_pools":100}"#,
        #"{"runtime":"llama","model":"xsmall","gpu":true,"max_pools":100}"#,
        #"{"runtime":"llama","model":"small","threads":1,"max_pools":100}"#,
    ]

    private let status = UILabel()
    private let runButton = UIButton(type: .system)
    private let progress = URL.documentsDirectory.appending(path: "next-run")

    private var nextRun: Int {
        get { (try? String(contentsOf: progress, encoding: .utf8)).flatMap { Int($0) } ?? 0 }
        set { try? String(newValue).write(to: progress, atomically: true, encoding: .utf8) }
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        status.numberOfLines = 0
        status.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        runButton.titleLabel?.font = .boldSystemFont(ofSize: 17)
        runButton.addTarget(self, action: #selector(run), for: .touchUpInside)
        let reset = UIButton(type: .system)
        reset.setTitle("最初から", for: .normal)
        reset.addTarget(self, action: #selector(restart), for: .touchUpInside)
        let globe = UIButton(type: .system)
        globe.setImage(UIImage(systemName: "globe"), for: .normal)
        globe.addTarget(self, action: #selector(handleInputModeList(from:with:)), for: .allTouchEvents)
        let buttons = UIStackView(arrangedSubviews: [globe, reset, runButton])
        buttons.spacing = 24
        let stack = UIStackView(arrangedSubviews: [status, buttons])
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let height = view.heightAnchor.constraint(equalToConstant: 280)
        height.priority = .defaultHigh
        NSLayoutConstraint.activate([
            height,
            stack.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -12),
            stack.topAnchor.constraint(equalTo: view.topAnchor, constant: 12),
        ])
        showNext()
    }

    private func showNext() {
        let index = nextRun
        runButton.isEnabled = index < Self.plan.count
        runButton.setTitle(index < Self.plan.count ? "実行 \(index + 1)/\(Self.plan.count)" : "完了", for: .normal)
        status.text = index < Self.plan.count ? Self.plan[index] : "全 \(Self.plan.count) 件を記録しました"
    }

    @objc private func restart() {
        nextRun = 0
        showNext()
    }

    @objc private func run() {
        let index = nextRun
        guard index < Self.plan.count else { return }
        // Before running, so that a run the system kills for memory is not repeated.
        nextRun = index + 1
        let config = Self.plan[index]
        Probe.record(["start": index, "config": config, "memory": Probe.memory()], in: .documentsDirectory)
        runButton.isEnabled = false
        status.text = "実行中 \(index + 1)/\(Self.plan.count)\n\(config)"
        Task {
            let line = await Probe.run(config, models: [Bundle.main.bundleURL], results: .documentsDirectory)
            status.text = Self.brief(line)
            runButton.isEnabled = true
            runButton.setTitle("終了して次へ", for: .normal)
            runButton.removeTarget(self, action: #selector(run), for: .touchUpInside)
            runButton.addTarget(self, action: #selector(quit), for: .touchUpInside)
        }
    }

    @objc private func quit() {
        exit(0)
    }

    /// The numbers to read off the screen if the report cannot be copied off the phone.
    static func brief(_ line: String) -> String {
        guard let report = (try? JSONSerialization.jsonObject(with: Data(line.utf8))) as? [String: Any] else {
            return line
        }
        if let error = report["error"] { return "error: \(error)" }
        func value(_ path: String...) -> String {
            var node: Any? = report
            for key in path { node = (node as? [String: Any])?[key] }
            return node.map { "\($0)" } ?? "-"
        }
        return """
        \(value("runtime")) \(value("model")) \(value("compute"))
        top8 p50 \(value("top8", "p50_ms")) p95 \(value("top8", "p95_ms")) ms
        pool p50 \(value("pool", "p50_ms")) p95 \(value("pool", "p95_ms")) ms
        open \(report["open_ms"] ?? report["load_ms"] ?? "-") ms
        footprint \(value("memory", "before", "phys_footprint")) → \(value("memory", "end", "phys_footprint")) MiB
        peak \(value("memory", "end", "peak")) remaining \(value("memory", "end", "limit_remaining")) MiB
        same best \(value("agreement", "same_best_top8"))/\(value("agreement", "pools"))
        """
    }
}
