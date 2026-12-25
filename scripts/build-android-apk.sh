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

if [[ "${ALL_ABIS}" -eq 1 ]]; then
    ANDROID_ABIS="arm64-v8a,x86_64"
else
    ANDROID_ABIS="arm64-v8a"
fi

if [[ "${RELEASE}" -eq 1 ]]; then
    GRADLE_TASK="assembleRelease"
    APK_REL_DIR="apps/android/app/build/outputs/apk/release"
    rm -f "${REPO_ROOT}/${APK_REL_DIR}/app-release-unsigned.apk"
else
    GRADLE_TASK="assembleDebug"
    APK_REL_DIR="apps/android/app/build/outputs/apk/debug"
fi

if [[ "${SKIP_CHECKS}" -eq 0 ]]; then
    echo "Running Android unit tests and lint (testDebugUnitTest lintDebug)..."
    "${REPO_ROOT}/apps/android/gradlew" -p "${REPO_ROOT}/apps/android" "-PandroidAbis=${ANDROID_ABIS}" testDebugUnitTest lintDebug --no-daemon
else
    echo "Skipping Android checks (--skip-checks)."
fi

echo "Building Android APK (${GRADLE_TASK}, ABIs=${ANDROID_ABIS}) with ANDROID_HOME=${ANDROID_HOME}..."
"${REPO_ROOT}/apps/android/gradlew" -p "${REPO_ROOT}/apps/android" "-PandroidAbis=${ANDROID_ABIS}" "${GRADLE_TASK}" --no-daemon

if [[ "${RELEASE}" -eq 1 ]]; then
    if [[ -f "${REPO_ROOT}/${APK_REL_DIR}/app-release.apk" ]]; then
        APK_PATH="${REPO_ROOT}/${APK_REL_DIR}/app-release.apk"
    else
        APK_PATH="$(find "${REPO_ROOT}/${APK_REL_DIR}" -maxdepth 1 -name '*.apk' ! -name '*-unsigned.apk' | sort | head -n 1)"
    fi
else
    APK_PATH="$(find "${REPO_ROOT}/${APK_REL_DIR}" -maxdepth 1 -name '*.apk' | sort | head -n 1)"
fi
if [[ -z "${APK_PATH}" ]]; then
    echo "Error: APK build finished but no signed .apk found in ${REPO_ROOT}/${APK_REL_DIR}" >&2
    exit 1
fi

APK_SIZE="$(du -h "${APK_PATH}" | awk '{print $1}')"
echo ""
echo "APK built successfully (${APK_SIZE}):"
echo "  ${APK_PATH}"

# Verify 16KB ELF LOAD alignment on every native library inside the APK (including libjnidispatch.so).
NDK_DIR="${ANDROID_NDK_HOME:-${ANDROID_HOME}/ndk/30.0.16248370}"
READELF_BIN=""
for candidate in "${NDK_DIR}"/toolchains/llvm/prebuilt/*/bin/llvm-readelf; do
    if [[ -x "${candidate}" ]]; then
        READELF_BIN="${candidate}"
        break
    fi
done
if [[ -n "${READELF_BIN}" ]]; then
    TMP_SO_DIR="$(mktemp -d)"
    trap 'rm -rf "${TMP_SO_DIR}"' EXIT
    python3 -c '
import sys, zipfile
apk, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(apk) as z:
    for n in z.namelist():
        if n.startswith("lib/") and n.endswith(".so"):
            z.extract(n, out)
' "${APK_PATH}" "${TMP_SO_DIR}"
    SO_FAILED=0
    while IFS= read -r so_file; do
        [[ -z "${so_file}" ]] && continue
        LOAD_LINES="$("${READELF_BIN}" -lW "${so_file}" | awk '$1 == "LOAD"')"
        while IFS= read -r line; do
            [[ -z "${line}" ]] && continue
            align_hex="$(awk '{print $NF}' <<< "${line}")"
            if [[ "${align_hex}" =~ ^0x[0-9a-fA-F]+$ ]]; then
                align_dec=$((align_hex))
                if (( align_dec < 0x4000 )); then
                    echo "Error: APK library ${so_file#"${TMP_SO_DIR}/"} has LOAD alignment ${align_hex} (< 0x4000)!" >&2
                    SO_FAILED=1
                fi
            fi
        done <<< "${LOAD_LINES}"
        echo "  Verified 16KB alignment: ${so_file#"${TMP_SO_DIR}/"}"
    done < <(find "${TMP_SO_DIR}" -name '*.so' | sort)
    if (( SO_FAILED != 0 )); then
        exit 1
    fi
else
    echo "Warning: llvm-readelf not found under ${NDK_DIR}/toolchains/llvm/prebuilt/*/bin; skipping APK 16KB alignment check." >&2
fi

# Verify APK signature with apksigner (required for direct adb install).
APKSIGNER_BIN=""
if [[ -x "${ANDROID_HOME}/build-tools/37.0.0/apksigner" ]]; then
    APKSIGNER_BIN="${ANDROID_HOME}/build-tools/37.0.0/apksigner"
else
    APKSIGNER_BIN="$(find "${ANDROID_HOME}/build-tools" -maxdepth 2 -name apksigner -type f -executable 2>/dev/null | sort -V | tail -n 1 || true)"
fi
if [[ -z "${APKSIGNER_BIN}" ]]; then
    echo "Error: apksigner not found under ${ANDROID_HOME}/build-tools." >&2
    exit 1
fi
"${APKSIGNER_BIN}" verify --print-certs "${APK_PATH}"
echo "  Verified APK signature with apksigner (${APKSIGNER_BIN})"

echo ""
echo "Install via adb:"
echo "  adb install -r \"${APK_PATH}\""
