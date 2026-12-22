import Foundation
import Trials

// Prints what the app's タイピング計測 screen shows for an exported game.jsonl, per keyboard and
// category, and each pair of keyboards on the courses both finished.
let paths = CommandLine.arguments.dropFirst()
guard !paths.isEmpty else {
    FileHandle.standardError.write(Data("usage: game-report FILE...\n".utf8))
    exit(2)
}
print(GameReport.text(files: Array(paths)), terminator: "")
