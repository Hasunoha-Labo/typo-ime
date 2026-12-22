set shell := ["bash", "-euo", "pipefail", "-c"]

# cargo from rustup: ~/.cargo/bin when rustup-init installed it, the keg when Homebrew did.
export PATH := env("HOME") / ".cargo/bin:/opt/homebrew/opt/rustup/bin:" + env("PATH")

default:
    @{{ just_executable() }} --list

setup: fetch-mozc fetch-scowl
    if [[ "$(uname)" == Darwin ]]; then rustup target add aarch64-apple-ios aarch64-apple-ios-sim; fi

fetch-mozc:
    ./scripts/fetch_mozc.sh

fetch-scowl:
    ./scripts/fetch_scowl.sh

test: lexicon english
    cargo test --manifest-path rust/Cargo.toml --workspace --quiet

# Build data/lexicon/mozc.tlex from data/mozc, unless it is of the version the code reads and newer
# than the dictionary and the code that builds it. The version is checked too, since a file copied
# from another checkout can be newer than the code and still of an older version.
lexicon:
    #!/usr/bin/env bash
    set -euo pipefail
    out=data/lexicon/mozc.tlex
    want=$(sed -nE 's/^const VERSION: u64 = ([0-9]+);$/\1/p' rust/typo-ime/src/lexicon.rs)
    have=$(od -An -tu8 -j8 -N8 "$out" 2>/dev/null | tr -d ' ' || true)
    if [[ -f "$out" && "$have" == "$want" && -z "$(find data/mozc rust/typo-ime/src/lexicon.rs rust/typo-ime/src/lexicon -newer "$out" -print -quit)" ]]; then
        exit 0
    fi
    cargo run --quiet --manifest-path rust/Cargo.toml -p typo-ime-cli -- build-lexicon

# Build data/english from data/scowl: the word list and the letter n-grams the English hypothesis
# prices keys with, unless they are newer than the dictionary, the cases they leave out and the code
# that builds them. About 2 s.
english:
    #!/usr/bin/env bash
    set -euo pipefail
    out=data/english/words.tew
    if [[ -f "$out" && -f data/english/letters.tng && -f data/english/letters-within.tng && -z "$(find data/scowl eval/cases/handwritten.toml rust/typo-ime/src/english.rs rust/typo-ime/src/ngram.rs rust/typo-ime-cli/src/scowl.rs -newer "$out" -print -quit)" ]]; then
        exit 0
    fi
    cargo run --quiet --manifest-path rust/Cargo.toml -p typo-ime-cli -- build-english

# Build the decoder and the dictionaries for the device and simulator.
ios-rust targets="--target aarch64-apple-ios --target aarch64-apple-ios-sim": lexicon english
    #!/usr/bin/env bash
    set -euo pipefail
    # The app's notice for the standard library names the Rust release that builds it.
    rust=$(rustc --version | cut -d' ' -f2)
    if ! grep -q "^The Rust Standard Library $rust " ios/App/Licenses/rust-std.txt; then
        echo "ios-rust: ios/App/Licenses/rust-std.txt names another release than Rust $rust; update it from that toolchain's share/doc/rust" >&2
        exit 1
    fi
    cargo build --release --manifest-path rust/Cargo.toml -p typo-ime-c {{ targets }}

# Write the layout and the romaji table the iOS keyboard bundles, the prompts of the app's
# collection screen and the scenarios of its typing game. A test fails while any is stale.
ios-data:
    cargo run --release --quiet --manifest-path rust/Cargo.toml -p typo-ime-cli -- export-ios

# Print the typing game's measures from game.jsonl files exported from the app, per keyboard and
# category, and each pair of keyboards on the courses both finished. Needs macOS.
game-report *files:
    DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}" swift run --quiet --package-path ios game-report {{ files }}

# Build the iOS app and its keyboards for the simulator. Needs Xcode.
ios-build: ios-rust
    DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}" xcodebuild -project ios/TypoIME.xcodeproj -scheme TypoIME -destination 'generic/platform=iOS Simulator' -derivedDataPath ios/build build

# Evaluate on the development split.
[positional-arguments]
eval *args: lexicon english
    cargo run --release --quiet --manifest-path rust/Cargo.toml -p typo-ime-cli -- eval "$@"
