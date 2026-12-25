# Cài đặt, Phát triển & Build Release

## 1. Yêu cầu hệ thống

### Linux (Ubuntu/Debian, Arch/CachyOS, Fedora)

Cần cài đặt Rust toolchain cùng các thư viện phát triển cho PipeWire, ALSA, D-Bus, Wayland và bộ công cụ `clang` / `lld` / `llvm` (phục vụ `pipewire-sys`/`bindgen`, `sonora` và cross-compile Windows):

- **Ubuntu / Debian:**
  ```bash
  sudo apt update && sudo apt install -y \
    build-essential pkg-config clang libclang-dev lld llvm \
    libasound2-dev libpipewire-0.3-dev libdbus-1-dev \
    libwayland-dev libxkbcommon-dev
  ```
- **Arch / CachyOS:**
  ```bash
  sudo pacman -S --needed base-devel pkgconf clang lld llvm \
    pipewire alsa-lib dbus wayland libxkbcommon
  ```
- **Fedora:**
  ```bash
  sudo dnf install -y gcc gcc-c++ pkgconf-pkg-config clang clang-devel lld llvm \
    alsa-lib-devel pipewire-devel dbus-devel wayland-devel libxkbcommon-devel
  ```

### Windows (nếu build trực tiếp trên Windows)

- Cài đặt **Rust** (`rustup`) với toolchain `x86_64-pc-windows-msvc`.
- Cài đặt **Visual Studio Build Tools** (chọn workload *Desktop development with C++* và Windows SDK).

---

## 2. Chạy phát triển & Kiểm thử

```bash
cp .env.example .env
cargo run
```

Nhờ cấu hình `default-members = ["apps/gehihi-servant"]`, lệnh `cargo run` tại thư mục gốc sẽ khởi chạy trực tiếp ứng dụng `gehihi-servant`.

Chạy kiểm tra mã nguồn và unit/integration test trên toàn bộ 15 crates của Cargo workspace 3 tầng (`crates/`, `platforms/`, `apps/`):

```bash
# Chạy tất cả kiểm tra (Linux clippy/test, Windows cross-check, Android Rust & Gradle)
bash scripts/check-all.sh

# Hoặc chạy từng phần:
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --target x86_64-pc-windows-msvc -p platform-windows -p platform-desktop-common
```

---

## 3. Build 1 file thực thi tối ưu (trực tiếp trên Linux)

`Cargo.toml` đã cấu hình sẵn `[profile.release]` (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`).

### Cho Linux (1 file binary)

```bash
cargo build --release --locked
```

- File đầu ra: `target/release/gehihi-servant`
- **Cách chạy:** Đặt file `.env` cùng thư mục (hoặc tại thư mục làm việc hiện tại) rồi chạy:
  ```bash
  ./gehihi-servant
  ```
- **Lưu ý:** Bản binary Linux vẫn liên kết động với các thư viện hệ thống chuẩn có sẵn trên desktop Linux như `pipewire`, `alsa`, `wayland`, `glibc`.

### Cross-compile từ Linux sang Windows (1 file `.exe` độc lập)

Tạo ra 1 file `.exe` duy nhất liên kết tĩnh CRT (không cần cài VC++ Redistributable hay kèm DLL MinGW), đồng thời tự động ẩn cửa sổ console đen ở bản release.

1. **Cài đặt 1 lần trên Linux** (đã cài `clang`, `lld`, `llvm` ở mục Yêu cầu hệ thống):
   ```bash
   rustup target add x86_64-pc-windows-msvc
   cargo install --locked cargo-xwin
   ```
2. **Build 1 file `.exe` tối ưu:**
   ```bash
   RUSTFLAGS="-C target-feature=+crt-static" cargo xwin build --release --locked --target x86_64-pc-windows-msvc
   ```
3. **File đầu ra:** `target/x86_64-pc-windows-msvc/release/gehihi-servant.exe`
   - Chỉ cần copy đúng file `.exe` này kèm file `.env` đặt cùng thư mục trên máy Windows là mở chạy ngay, không hiện cửa sổ đen console.

---

## 4. Build Android APK

Yêu cầu môi trường: **JDK 17**, **Android SDK 37**, **Android NDK `30.0.16248370`**, **`cargo-ndk`** (`cargo install cargo-ndk`) và Rust target `aarch64-linux-android` (thêm `x86_64-linux-android` nếu build cho emulator).

```bash
# Build APK Debug (mặc định ABI arm64-v8a)
bash scripts/build-android-apk.sh

# Build APK Release
bash scripts/build-android-apk.sh --release

# Build kèm ABI x86_64 cho máy ảo emulator
bash scripts/build-android-apk.sh --all-abis

# Build lại nhanh phần Kotlin/Gradle (bỏ qua bước compile Rust)
bash scripts/build-android-apk.sh --skip-rust

# Bỏ qua bước clippy / unit test / lint để build nhanh
bash scripts/build-android-apk.sh --skip-checks
```

- **File đầu ra:**
  - Debug: `apps/android/app/build/outputs/apk/debug/app-debug.apk` (tự ký debug, cài trực tiếp qua `adb install -r`)
  - Release: `apps/android/app/build/outputs/apk/release/app-release-unsigned.apk` (cần ký bằng `apksigner` hoặc cấu hình `signingConfigs` trước khi cài lên máy thật)
- Xem hướng dẫn chi tiết về kiến trúc **UniFFI 0.32**, kiểm tra căn chỉnh 16KB và 5 quyền Android tại [docs/android.md](android.md).
