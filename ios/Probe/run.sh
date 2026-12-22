#!/usr/bin/env bash
# Drives the zenz probe on a phone over devicectl ("Zenz on the phone" in docs/experiments.md).
#   PROBE_DEVICE=<name or id from `devicectl list devices`> ios/Probe/run.sh build [norepack]
#   ... install | push FILE... | run 'CONFIG JSON' | pull DEST | pull-keyboard DEST
# PROBE_APP installs a copy of an earlier build instead, such as a norepack one.
# `run` launches the app with PROBE_CONFIG and waits until it has appended its report to
# Documents/results.jsonl and exited; the phone must be unlocked. The keyboard runs its own plan
# (ProbeKeyboardViewController) from its bundled models when the user presses its button.
# `pull-keyboard` copies its reports from what devicectl reads as the extension's container, which
# on iOS 27.0.1 stayed empty, and a sysdiagnose held none of them either. The bundle ID comes from
# ios/Local.xcconfig and is kept out of the output.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
APP="${PROBE_APP:-$ROOT/ios/build/probe/Build/Products/Release-iphoneos/ZenzProbe.app}"
: "${PROBE_DEVICE:?set PROBE_DEVICE to a device name or identifier}"

bundle() {
    /usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Info.plist"
}

# devicectl echoes the bundle ID and paths that hold it.
quiet() {
    local id
    id=$(bundle)
    "$@" 2>&1 | sed "s/$id/<bundle>/g"
}

case "${1:-}" in
build)
    lib="$ROOT/rust/target"
    if [[ "${2:-}" == norepack ]]; then lib="$lib/norepack"; export GGML_CPU_REPACK=OFF; fi
    # ggml picks its CPU kernels and weight repacking by compile-time features, and the bare iOS
    # target enables neither dotprod nor i8mm. GGML_CPU_ARM_ARCH (armv8.6-a+fp16+dotprod+i8mm for
    # A15 and later) builds into a directory of its own.
    if [[ -n "${GGML_CPU_ARM_ARCH:-}" ]]; then lib="$lib/$GGML_CPU_ARM_ARCH"; fi
    export PATH="$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:$PATH" IPHONEOS_DEPLOYMENT_TARGET=27.0 CARGO_TARGET_DIR="$lib"
    cargo rustc --quiet --manifest-path "$ROOT/rust/Cargo.toml" -p typo-ime-cli --lib --release \
        --features zenz --target aarch64-apple-ios --crate-type staticlib
    local_config="$ROOT/ios/Local.xcconfig"
    setting() { sed -nE "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*([^[:space:]]+)[[:space:]]*$/\1/p" "$local_config" 2>/dev/null | tail -1; }
    key_id=$(setting TYPO_ASC_KEY_ID)
    issuer_id=$(setting TYPO_ASC_ISSUER_ID)
    # The API key keeps signing working when Xcode's Apple Account session has expired, as
    # `just ios-testflight` does.
    auth=()
    if [[ -n "$key_id" && -n "$issuer_id" ]]; then
        auth=(-authenticationKeyPath "$HOME/.appstoreconnect/private_keys/AuthKey_$key_id.p8"
            -authenticationKeyID "$key_id" -authenticationKeyIssuerID "$issuer_id")
    fi
    # Signing errors can name the team and the bundle ID.
    secrets=$(sed -nE 's/^[[:space:]]*[A-Za-z_]+(\[[^]]*\])?[[:space:]]*=[[:space:]]*([^[:space:]]+).*$/\2/p' "$local_config" 2>/dev/null |
        sed -E 's/[][\\.*^$+?(){}|#]/\\&/g' | paste -sd'|' -)
    redact() { if [[ -n "$secrets" ]]; then sed -E "s#$secrets#<local>#g"; else cat; fi; }
    set +e
    xcodebuild -quiet -project "$ROOT/ios/Probe/ZenzProbe.xcodeproj" -scheme ZenzProbe -configuration Release \
        -destination 'generic/platform=iOS' -derivedDataPath "$ROOT/ios/build/probe" -allowProvisioningUpdates \
        ${auth[@]+"${auth[@]}"} ZENZ_PROBE_LIB="$lib/aarch64-apple-ios/release" build 2>&1 |
        grep -v appintentsmetadataprocessor | redact
    status=${PIPESTATUS[0]}
    set -e
    exit "$status"
    ;;
install)
    quiet xcrun devicectl device install app --device "$PROBE_DEVICE" "$APP" | grep -E -i "error|installed" || true
    ;;
push)
    shift
    for f in "$@"; do
        quiet xcrun devicectl device copy to --device "$PROBE_DEVICE" --domain-type appDataContainer \
            --domain-identifier "$(bundle)" --source "$f" --destination "Documents/$(basename "$f")" | grep -E -i "error|copied" || true
    done
    ;;
run)
    DEVICECTL_CHILD_PROBE_CONFIG="$2" DEVICECTL_CHILD_PROBE_EXIT=1 \
        quiet xcrun devicectl device process launch --device "$PROBE_DEVICE" --timeout 3600 --terminate-existing --console "$(bundle)" |
        grep -E '^\{' || true
    ;;
pull)
    quiet xcrun devicectl device copy from --device "$PROBE_DEVICE" --domain-type appDataContainer \
        --domain-identifier "$(bundle)" --source Documents/results.jsonl --destination "$2" | grep -E -i "error" || true
    ;;
pull-keyboard)
    quiet xcrun devicectl device copy from --device "$PROBE_DEVICE" --domain-type appDataContainer \
        --domain-identifier "$(bundle).keyboard" --source Documents/results.jsonl --destination "$2" | grep -E -i "error" || true
    ;;
*)
    sed -n '2,11p' "$0"
    exit 1
    ;;
esac
