#!/usr/bin/env bash
set -euo pipefail

RELEASE=0
ALL_ABIS=0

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
        -h|--help)
            echo "Usage: $0 [--release] [--all-abis]"
            exit 0
            ;;
        *)
            echo "Error: unknown argument '$1'" >&2
            echo "Usage: $0 [--release] [--all-abis]" >&2
            exit 1
            ;;
    esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

if ! command -v cargo-ndk >/dev/null 2>&1; then
    echo "Error: cargo-ndk is not installed or not on PATH." >&2
    echo "Install it with: cargo install cargo-ndk" >&2
    exit 1
fi

NDK_VERSION="28.2.13676358"
if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
    if [[ -n "${ANDROID_HOME:-}" && -d "${ANDROID_HOME}/ndk/${NDK_VERSION}" ]]; then
        export ANDROID_NDK_HOME="${ANDROID_HOME}/ndk/${NDK_VERSION}"
    elif [[ -d "${HOME}/Android/Sdk/ndk/${NDK_VERSION}" ]]; then
        export ANDROID_NDK_HOME="${HOME}/Android/Sdk/ndk/${NDK_VERSION}"
    fi
fi

if [[ -z "${ANDROID_NDK_HOME:-}" || ! -d "${ANDROID_NDK_HOME}" ]]; then
    echo "Error: ANDROID_NDK_HOME is not set and NDK ${NDK_VERSION} was not found." >&2
    echo "Checked \$ANDROID_HOME/ndk/${NDK_VERSION} and \$HOME/Android/Sdk/ndk/${NDK_VERSION}." >&2
    exit 1
fi

TARGET_ARGS=(-t arm64-v8a)
if [[ "${ALL_ABIS}" -eq 1 ]]; then
    TARGET_ARGS+=(-t x86_64)
fi

BUILD_ARGS=(build -p android-bridge)
if [[ "${RELEASE}" -eq 1 ]]; then
    BUILD_ARGS+=(--release)
fi

OUT_DIR="${REPO_ROOT}/apps/android/app/src/main/jniLibs"
mkdir -p "${OUT_DIR}"

cd "${REPO_ROOT}"
echo "Using ANDROID_NDK_HOME=${ANDROID_NDK_HOME}"
echo "Building android-bridge into ${OUT_DIR}..."
cargo ndk -P 30 -o "${OUT_DIR}" "${TARGET_ARGS[@]}" "${BUILD_ARGS[@]}"
