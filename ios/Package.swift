// swift-tools-version: 6.0
import PackageDescription

// The keyboard's logic without UIKit, built for the Mac so `swift test` runs in seconds without a
// simulator. The sources stay in Keyboard/, where the Xcode targets compile them too, and Shared/,
// which the app compiles as well. The decoder links from the Mac build of rust/typo-ime-c, which
// `just ios-test` makes first.
let rustLibrary = Context.packageDirectory + "/../rust/target/debug"

let package = Package(
    name: "TypoKeyboard",
    platforms: [.macOS(.v15)],
    targets: [
        .systemLibrary(name: "TypoIMEFFI", path: "TypoIMEFFI"),
        .systemLibrary(name: "LearningResetPOSIX", path: "LearningResetPOSIX"),
        .target(
            name: "KeyboardCore",
            dependencies: ["TypoIMEFFI", "Trials"],
            path: "Keyboard",
            exclude: ["EmojiPanelView.swift", "EmojiRasterizer.swift", "KeyboardView.swift", "KeyboardViewController.swift", "emoji-order.txt", "emoji-test.txt", "layout.json", "romaji.tsv"],
            sources: ["CandidateList.swift", "ComposingField.swift", "Composer.swift", "CompositionInput.swift", "CursorDrag.swift", "Decoding.swift", "EmojiBitmap.swift", "EmojiCatalog.swift", "EmojiGrid.swift", "EmojiUsage.swift", "EnglishTyping.swift", "Layout.swift", "LocalDecoder.swift", "ProductRows.swift", "ReturnKeyFace.swift", "RomajiTable.swift"],
            swiftSettings: [.swiftLanguageMode(.v5)],
            linkerSettings: [.unsafeFlags(["-L", rustLibrary])]
        ),
        .target(
            name: "Trials",
            dependencies: ["LearningResetPOSIX"],
            path: "Shared",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .target(name: "LearningResetUI", dependencies: ["Trials"], path: "App/LearningResetUI",
                swiftSettings: [.swiftLanguageMode(.v5)]),
        .executableTarget(
            name: "game-report",
            dependencies: ["Trials"],
            path: "GameReport",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .executableTarget(
            name: "product-rows",
            dependencies: ["KeyboardCore"],
            path: "ProductRows",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .testTarget(
            name: "KeyboardTests",
            dependencies: ["KeyboardCore", "Trials", "LearningResetUI"],
            path: "KeyboardTests",
            exclude: ["romaji_cases.json"],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
