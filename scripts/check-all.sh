#!/usr/bin/env bash
set -euo pipefail

SKIP_ANDROID=0
SKIP_WINDOWS=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-android)
            SKIP_ANDROID=1
            shift
            ;;
        --skip-windows)
            SKIP_WINDOWS=1
            shift
            ;;
        -h|--help)
            echo "Usage: $0 [--skip-android] [--skip-windows]"
            exit 0
            ;;
        *)
            echo "Error: unknown argument '$1'" >&2
            exit 1
            ;;
    esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

echo "==> [1/4] Workspace Clippy (Linux)"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> [2/4] Workspace Tests (Linux)"
cargo test --workspace

if [[ "${SKIP_WINDOWS}" -eq 0 ]]; then
    echo "==> [3/4] Windows Platform Cross-Check (x86_64-pc-windows-msvc)"
    cargo check --target x86_64-pc-windows-msvc -p platform-windows -p platform-desktop-common
else
    echo "==> [3/4] Skipping Windows cross-check (--skip-windows)"
fi

if [[ "${SKIP_ANDROID}" -eq 0 ]]; then
    echo "==> [4/4] Android Bridge & Kotlin Checks"
    cargo clippy -p android-bridge --all-targets -- -D warnings
    cargo test -p android-bridge
    ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
    if [[ -d "${ANDROID_HOME}" ]]; then
        ANDROID_HOME="${ANDROID_HOME}" "${REPO_ROOT}/apps/android/gradlew" \
            -p "${REPO_ROOT}/apps/android" testDebugUnitTest lintDebug --no-daemon
    else
        echo "Warning: ANDROID_HOME not found at ${ANDROID_HOME}; skipping Gradle checks."
    fi
else
    echo "==> [4/4] Skipping Android checks (--skip-android)"
fi

echo ""
echo "All requested checks passed!"
