import SwiftUI

/// The notices the licenses of the data and Rust code the app bundles ask it to carry.
struct LicensesView: View {
    private static let notices: [(title: String, text: String)] = [
        ("Mozc", "mozc"),
        ("SCOWL", "scowl"),
        ("Unicode Emoji", "unicode"),
        ("Rust の標準ライブラリ", "rust-std"),
        ("Rust のクレート", "rust-crates"),
    ].map { title, name in
        let url = Bundle.main.url(forResource: name, withExtension: "txt")
        return (title, url.flatMap { try? String(contentsOf: $0, encoding: .utf8) }.map(reflow) ?? "")
    }

    /// The files keep the licenses' 72-column lines, which wrap raggedly on a phone, so the lines of
    /// a paragraph are joined unless one starts a list item or a copyright line.
    private static func reflow(_ text: String) -> String {
        text.components(separatedBy: "\n\n").map { paragraph in
            paragraph.split(separator: "\n")
                .map { $0.trimmingCharacters(in: .whitespaces) }
                .reduce(into: "") { joined, line in
                    if joined.isEmpty {
                        joined = line
                    } else {
                        joined += (line.prefixMatch(of: #/(\*|\d+\.|Copyright) /#) == nil ? " " : "\n") + line
                    }
                }
        }
        .joined(separator: "\n\n")
    }

    var body: some View {
        List(Self.notices, id: \.title) { notice in
            Section(notice.title) {
                Text(notice.text)
                    .font(.footnote)
                    .textSelection(.enabled)
            }
        }
        .navigationTitle("ライセンス")
    }
}
