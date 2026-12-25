#!/usr/bin/env bash
set -euo pipefail

RELEASE=0
ALL_ABIS=0
SKIP_RUST=0
SKIP_CHECKS=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --release)
            RELEASE=1
            shift
            ;;
        --all-abis)
            ALL_ABIS=1
            shift
            ;;
        --skip-rust)
            SKIP_RUST=1
            shift
            ;;
        --skip-checks)
            SKIP_CHECKS=1
            shift
            ;;
        -h|--help)
            echo "Usage: $0 [--release] [--all-abis] [--skip-rust] [--skip-checks]"
            exit 0
            ;;
        *)
            echo "Error: unknown argument '$1'" >&2
            echo "Usage: $0 [--release] [--all-abis] [--skip-rust] [--skip-checks]" >&2
            exit 1
            ;;
    esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
if [[ ! -d "${ANDROID_HOME}" ]]; then
    echo "Error: ANDROID_HOME directory not found: ${ANDROID_HOME}" >&2
    exit 1
fi

if [[ "${SKIP_RUST}" -eq 0 ]]; then
    if [[ "${SKIP_CHECKS}" -eq 0 ]]; then
        echo "Running Rust checks for android-bridge..."
        (
            cd "${REPO_ROOT}"
            cargo clippy -p android-bridge --all-targets -- -D warnings
            cargo test -p android-bridge
        )
    else
        echo "Skipping Rust checks (--skip-checks)."
    fi
    RUST_ARGS=()
    if [[ "${RELEASE}" -eq 1 ]]; then
        RUST_ARGS+=(--release)
    fi
    if [[ "${ALL_ABIS}" -eq 1 ]]; then
        RUST_ARGS+=(--all-abis)
    fi
    echo "Building native Rust library..."
    bash "${SCRIPT_DIR}/build-android-rust.sh" "${RUST_ARGS[@]}"
else
    echo "Skipping native Rust build (--skip-rust)."
fi

if [[ "${RELEASE}" -eq 1 ]]; then
    GRADLE_TASK="assembleRelease"
    APK_REL_DIR="apps/android/app/build/outputs/apk/release"
else
    GRADLE_TASK="assembleDebug"
    APK_REL_DIR="apps/android/app/build/outputs/apk/debug"
fi

if [[ "${SKIP_CHECKS}" -eq 0 ]]; then
    echo "Running Android unit tests and lint (testDebugUnitTest lintDebug)..."
    "${REPO_ROOT}/apps/android/gradlew" -p "${REPO_ROOT}/apps/android" testDebugUnitTest lintDebug --no-daemon
else
    echo "Skipping Android checks (--skip-checks)."
fi

echo "Building Android APK (${GRADLE_TASK}) with ANDROID_HOME=${ANDROID_HOME}..."
"${REPO_ROOT}/apps/android/gradlew" -p "${REPO_ROOT}/apps/android" "${GRADLE_TASK}" --no-daemon

APK_PATH="$(find "${REPO_ROOT}/${APK_REL_DIR}" -maxdepth 1 -name '*.apk' | sort | head -n 1)"
if [[ -z "${APK_PATH}" ]]; then
    echo "Error: APK build finished but no .apk found in ${REPO_ROOT}/${APK_REL_DIR}" >&2
    exit 1
fi

echo ""
echo "APK built successfully:"
echo "  ${APK_PATH}"
echo ""
echo "Install via adb:"
echo "  adb install -r \"${APK_PATH}\""
