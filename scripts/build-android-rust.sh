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

NDK_VERSION="30.0.16248370"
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

ensure_page_size_rustflags() {
    local var_name="$1"
    local current="${!var_name:-}"
    local flag

    for flag in \
        "-C link-arg=-Wl,-z,max-page-size=16384" \
        "-C link-arg=-Wl,-z,common-page-size=16384"; do
        local needle="${flag#-C link-arg=-Wl,-z,}"
        if [[ "${current}" != *"${needle}"* ]]; then
            if [[ -n "${current}" ]]; then
                current="${current} ${flag}"
            else
                current="${flag}"
            fi
        fi
    done

    export "${var_name}=${current}"
}

find_llvm_readelf() {
    local candidate
    for candidate in "${ANDROID_NDK_HOME}"/toolchains/llvm/prebuilt/*/bin/llvm-readelf; do
        if [[ -x "${candidate}" ]]; then
            echo "${candidate}"
            return 0
        fi
    done
    return 1
}

verify_16kb_alignment() {
    local readelf_bin="$1"
    local so_path="$2"

    if [[ ! -f "${so_path}" ]]; then
        echo "Error: expected built library not found: ${so_path}" >&2
        return 1
    fi

    local load_lines
    load_lines="$("${readelf_bin}" -lW "${so_path}" | awk '$1 == "LOAD"')"
    if [[ -z "${load_lines}" ]]; then
        echo "Error: no LOAD segments found in ${so_path}" >&2
        return 1
    fi

    local line align_hex align_dec min_align=$((0x4000)) failed=0
    while IFS= read -r line; do
        align_hex="$(awk '{print $NF}' <<< "${line}")"
        if [[ ! "${align_hex}" =~ ^0x[0-9a-fA-F]+$ ]]; then
            echo "Error: unable to parse LOAD alignment from '${line}' in ${so_path}" >&2
            failed=1
            continue
        fi
        align_dec=$((align_hex))
        if (( align_dec < min_align )); then
            echo "Error: ${so_path} has LOAD segment with alignment ${align_hex} (< 0x4000):" >&2
            echo "  ${line}" >&2
            failed=1
        fi
    done <<< "${load_lines}"

    if (( failed != 0 )); then
        echo "Hint: rebuild with -C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384" >&2
        return 1
    fi

    echo "Verified 16KB page-size LOAD alignment (0x4000+): ${so_path}"
}

TARGET_ARGS=(-t arm64-v8a)
BUILT_ABIS=(arm64-v8a)
ensure_page_size_rustflags CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS
ensure_page_size_rustflags CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS
if [[ "${ALL_ABIS}" -eq 1 ]]; then
    TARGET_ARGS+=(-t x86_64)
    BUILT_ABIS+=(x86_64)
fi

BUILD_ARGS=(build -p android-bridge)
if [[ "${RELEASE}" -eq 1 ]]; then
    BUILD_ARGS+=(--release)
fi

OUT_DIR="${REPO_ROOT}/apps/android/app/src/main/jniLibs"
mkdir -p "${OUT_DIR}"

# Remove stale ABI directories from earlier builds not in BUILT_ABIS.
for abi_dir in "${OUT_DIR}"/*; do
    [[ -d "${abi_dir}" ]] || continue
    abi_name="$(basename "${abi_dir}")"
    keep_abi=0
    for built_abi in "${BUILT_ABIS[@]}"; do
        if [[ "${abi_name}" == "${built_abi}" ]]; then
            keep_abi=1
            break
        fi
    done
    if [[ "${keep_abi}" -eq 0 ]]; then
        echo "Removing stale jniLibs ABI directory: ${abi_dir}"
        rm -rf "${abi_dir}"
    fi
done

cd "${REPO_ROOT}"
echo "Using ANDROID_NDK_HOME=${ANDROID_NDK_HOME}"
echo "Building android-bridge into ${OUT_DIR}..."
cargo ndk -P 30 -o "${OUT_DIR}" "${TARGET_ARGS[@]}" "${BUILD_ARGS[@]}"

if READELF_BIN="$(find_llvm_readelf)"; then
    echo "Checking 16KB ELF LOAD alignment with ${READELF_BIN}..."
    for abi in "${BUILT_ABIS[@]}"; do
        verify_16kb_alignment "${READELF_BIN}" "${OUT_DIR}/${abi}/libandroid_bridge.so"
    done
else
    echo "Warning: llvm-readelf not found under ${ANDROID_NDK_HOME}/toolchains/llvm/prebuilt/*/bin; skipping 16KB alignment check." >&2
fi

BINDINGS_OUT="${REPO_ROOT}/apps/android/uniffi-bindings/src/main/java"
mkdir -p "${BINDINGS_OUT}"
BINDGEN_LIB="${OUT_DIR}/arm64-v8a/libandroid_bridge.so"
if [[ "${RELEASE}" -eq 1 ]]; then
    echo "Building unstripped host android-bridge library for UniFFI metadata extraction..."
    cargo build --offline -p android-bridge --lib
    if [[ -f "${REPO_ROOT}/target/debug/libandroid_bridge.so" ]]; then
        BINDGEN_LIB="${REPO_ROOT}/target/debug/libandroid_bridge.so"
    elif [[ -f "${REPO_ROOT}/target/debug/libandroid_bridge.dylib" ]]; then
        BINDGEN_LIB="${REPO_ROOT}/target/debug/libandroid_bridge.dylib"
    else
        echo "Error: host libandroid_bridge library not found under ${REPO_ROOT}/target/debug" >&2
        exit 1
    fi
fi
echo "Generating UniFFI Kotlin bindings into ${BINDINGS_OUT}..."
cargo run --offline -p android-bridge --features bindgen-cli --bin uniffi-bindgen -- generate \
    --library "${BINDGEN_LIB}" \
    --language kotlin \
    --no-format \
    --config "${REPO_ROOT}/platforms/android-bridge/uniffi.toml" \
    --out-dir "${BINDINGS_OUT}"
