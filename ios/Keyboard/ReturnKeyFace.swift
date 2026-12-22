/// The return key as the built-in keyboard of iOS 27 draws it for each return key type
/// (measured in the simulator): a symbol, blue for the types that act on the field.
struct ReturnKeyFace: Equatable {
    /// An SF Symbol name, or nil when `text` is drawn instead.
    let symbol: String?
    let text: String?
    let prominent: Bool
    let enabled: Bool

    static let plain = ReturnKeyFace(symbol: "return", text: nil, prominent: false, enabled: true)

    private init(symbol: String?, text: String?, prominent: Bool, enabled: Bool) {
        self.symbol = symbol
        self.text = text
        self.prominent = prominent
        self.enabled = enabled
    }

    /// `type` is the raw value of UIReturnKeyType, which this file leaves out to build without
    /// UIKit. With `autoDisable` (enablesReturnKeyAutomatically) the key is off in an empty field.
    init(type: Int, composing: Bool, emptyField: Bool, autoDisable: Bool) {
        if composing {
            self.init(symbol: nil, text: "確定", prominent: true, enabled: true)
            return
        }
        let enabled = !(autoDisable && emptyField)
        switch type {
        case 2, 6, 8: // google, search, yahoo
            self.init(symbol: "magnifyingglass", text: nil, prominent: true, enabled: enabled)
        case 1, 3, 5: // go, join, route
            self.init(symbol: "arrow.right", text: nil, prominent: true, enabled: enabled)
        case 7: // send
            self.init(symbol: "arrow.up", text: nil, prominent: true, enabled: enabled)
        case 9: // done
            self.init(symbol: "checkmark", text: nil, prominent: true, enabled: enabled)
        case 4, 11: // next, continue
            self.init(symbol: "chevron.right", text: nil, prominent: false, enabled: enabled)
        default:
            self.init(symbol: "return", text: nil, prominent: false, enabled: enabled)
        }
    }
}
