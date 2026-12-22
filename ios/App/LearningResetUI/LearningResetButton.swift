import SwiftUI

#if SWIFT_PACKAGE
import Trials
#endif

extension LearningReset.Action {
    @MainActor static func button<Value>(
        for action: Self, respondToLearningReset: @escaping (Self) -> Void,
        make: (String, ButtonRole, @escaping () -> Void) -> Value
    ) -> Value {
        make(action.rawValue, action == .cancel ? .cancel : .destructive) {
            respondToLearningReset(action)
        }
    }
}
