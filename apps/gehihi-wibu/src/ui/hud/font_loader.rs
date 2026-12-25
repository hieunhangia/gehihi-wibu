//! Platform-specific Vietnamese system font discovery for the egui HUD.

use std::path::Path;

const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

fn read_font_file_checked(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FONT_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

pub fn load_vietnamese_system_font() -> Option<(&'static str, Vec<u8>)> {
    #[cfg(target_os = "windows")]
    {
        let windir = std::env::var_os("WINDIR")
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
        let fonts_dir = Path::new(&windir).join("Fonts");
        let candidates = [
            ("Segoe UI", "segoeui.ttf"),
            ("Arial", "arial.ttf"),
            ("Tahoma", "tahoma.ttf"),
            ("Calibri", "calibri.ttf"),
        ];
        for (label, file_name) in candidates {
            let path = fonts_dir.join(file_name);
            if let Some(bytes) = read_font_file_checked(&path) {
                return Some((label, bytes));
            }
        }
        None
    }

    #[cfg(target_os = "linux")]
    {
        let candidates = [
            ("NotoSans-Regular", "/usr/share/fonts/noto/NotoSans-Regular.ttf"),
            (
                "NotoSans-Regular",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            ),
            ("DejaVuSans", "/usr/share/fonts/TTF/DejaVuSans.ttf"),
            (
                "DejaVuSans",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            ),
            (
                "LiberationSans-Regular",
                "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
            ),
            (
                "LiberationSans-Regular",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            ),
            (
                "AdwaitaSans-Regular",
                "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
            ),
            ("Roboto-Regular", "/usr/share/fonts/TTF/Roboto-Regular.ttf"),
            ("FreeSans", "/usr/share/fonts/gnu-free/FreeSans.ttf"),
        ];
        for (label, path_str) in candidates {
            if let Some(bytes) = read_font_file_checked(Path::new(path_str)) {
                return Some((label, bytes));
            }
        }

        if let Ok(output) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "sans-serif:lang=vi"])
            .output()
            && output.status.success()
        {
            let matched = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let lower = matched.to_ascii_lowercase();
            if (lower.ends_with(".ttf") || lower.ends_with(".otf"))
                && let Some(bytes) = read_font_file_checked(Path::new(&matched))
            {
                return Some(("fc-match", bytes));
            }
        }
        None
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

