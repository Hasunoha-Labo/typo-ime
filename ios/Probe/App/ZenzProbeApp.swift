import Foundation
import SwiftUI
import UIKit

/// Runs one configuration per launch, from the environment variable PROBE_CONFIG (see Probe),
/// and appends the report to Documents/results.jsonl. It uses the models the keyboard bundles,
/// unless one was copied into Documents with devicectl, as small's Core AI models must be.
@main
struct ZenzProbeApp: App {
    @State private var status = "PROBE_CONFIG を待っています"

    var body: some Scene {
        WindowGroup {
            ScrollView {
                Text(status)
                    .font(.system(.footnote, design: .monospaced))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding()
            }
            .task {
                guard let config = ProcessInfo.processInfo.environment["PROBE_CONFIG"] else { return }
                status = "実行中: \(config)"
                UIApplication.shared.isIdleTimerDisabled = true
                let keyboard = Bundle.main.builtInPlugInsURL?.appending(path: "ZenzProbeKeyboard.appex")
                status = await Probe.run(
                    config, models: [.documentsDirectory] + [keyboard].compactMap { $0 }, results: .documentsDirectory
                )
                UIApplication.shared.isIdleTimerDisabled = false
                // `devicectl device process launch --console` returns when the process exits.
                if ProcessInfo.processInfo.environment["PROBE_EXIT"] != nil {
                    print(status)
                    fflush(stdout)
                    exit(0)
                }
            }
        }
    }
}
