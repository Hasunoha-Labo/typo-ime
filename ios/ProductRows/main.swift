import Foundation
import KeyboardCore

do {
    guard CommandLine.arguments.count == 2 else {
        throw CLIError.usage
    }
    try await ProductRows.run(
        input: URL(filePath: CommandLine.arguments[1]),
        root: URL(filePath: FileManager.default.currentDirectoryPath, directoryHint: .isDirectory)
    )
} catch {
    FileHandle.standardError.write(Data("product-rows: \(error)\n".utf8))
    exit(1)
}

enum CLIError: Error, CustomStringConvertible {
    case usage

    var description: String { "usage: just product-rows TYPINGS.jsonl" }
}
