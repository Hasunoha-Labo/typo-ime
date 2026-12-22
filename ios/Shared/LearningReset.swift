import Foundation
import LearningResetPOSIX

public struct LearningReset {
    public enum Action: String, CaseIterable {
        case cancel = "キャンセル"
        case confirm = "リセット"

        func respond(to reset: LearningReset) throws -> Bool {
            guard self == .confirm else { return false }
            guard let file = reset.file else { throw CocoaError(.fileWriteNoPermission) }
            try Data(UUID().uuidString.utf8).write(to: file, options: .atomic)
            return true
        }
    }

    private let group: () -> URL?
    private var file: URL? { group()?.appending(path: "learning-reset") }

    init(appBundleID: String?) {
        self.init(group: {
            appBundleID.flatMap {
                FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: AppGroup.identifier(appBundleID: $0))
            }
        })
    }

    public init(group: @escaping () -> URL?) { self.group = group }

    public static func directory() -> URL? {
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first?
            .appending(path: "Learning", directoryHint: .isDirectory)
    }

    public func read() -> UUID? {
        guard let file else { return nil }
        let fd = typo_open_reset_request(file.path)
        guard fd >= 0 else { return nil }
        let handle = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        guard let bytes = try? handle.read(upToCount: 37), bytes.count == 36 else { return nil }
        return UUID(uuidString: String(decoding: bytes, as: UTF8.self))
    }
}
