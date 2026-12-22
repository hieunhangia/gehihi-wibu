use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use image::ImageFormat;

use crate::model::AvatarTexture;

/// Abstraction for loading relative external texture assets (from a directory,
/// a `.zip` archive, or custom virtual storage).
pub trait AssetSource {
    fn load_rgba_texture(&self, raw_rel_path: &str) -> Result<AvatarTexture>;
}

/// Resolves relative texture and external asset paths for directory-based 3D models
/// (such as PMX or external glTF) in a cross-platform, case-insensitive, and
/// path-traversal-safe manner.
#[derive(Debug, Clone)]
pub struct AssetResolver {
    base_dir: PathBuf,
}

impl AssetResolver {
    /// Creates an [`AssetResolver`] rooted at `base_dir`.
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
        }
    }

    /// Creates an [`AssetResolver`] rooted at `model_path`'s parent directory,
    /// falling back to `"."` when `model_path` has no non-empty parent.
    pub fn from_model_path(model_path: &Path) -> Self {
        let base_dir = model_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self { base_dir }
    }

    /// Returns the base directory against which relative assets are resolved.
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Normalizes a raw relative asset path into clean path components.
    ///
    /// Returns `None` for empty strings, absolute paths (Unix `/`, UNC/Windows `\`,
    /// or drive letters like `C:\...`), or paths that attempt to escape `base_dir`
    /// via leading or excessive `..` segments.
    pub fn normalize_relative_components(raw: &str) -> Option<Vec<String>> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('/') || trimmed.starts_with('\\') {
            return None;
        }
        let bytes = trimmed.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return None;
        }

        let normalized = trimmed.replace('\\', "/");
        let mut stack: Vec<String> = Vec::new();
        for seg in normalized.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                stack.pop()?;
                continue;
            }
            stack.push(seg.to_string());
        }

        if stack.is_empty() { None } else { Some(stack) }
    }

    /// Resolves `raw_rel_path` inside `base_dir`, falling back to case-insensitive
    /// component-by-component directory matching on case-sensitive filesystems.
    pub fn resolve(&self, raw_rel_path: &str) -> Option<PathBuf> {
        let components = Self::normalize_relative_components(raw_rel_path)?;

        let direct = components
            .iter()
            .fold(self.base_dir.clone(), |acc, comp| acc.join(comp));
        if direct.is_file() {
            return self.passes_containment_check(&direct).then_some(direct);
        }

        let mut current = self.base_dir.clone();
        let last_idx = components.len() - 1;
        for (idx, comp) in components.iter().enumerate() {
            let is_last = idx == last_idx;
            let exact = current.join(comp);
            let exact_ok = if is_last {
                exact.is_file()
            } else {
                exact.is_dir()
            };
            if exact_ok {
                current = exact;
                continue;
            }

            let entries = fs::read_dir(&current).ok()?;
            let comp_lower = comp.to_lowercase();
            let mut matches: Vec<(String, PathBuf)> = entries
                .flatten()
                .filter_map(|entry| {
                    let path = entry.path();
                    let kind_ok = if is_last {
                        path.is_file()
                    } else {
                        path.is_dir()
                    };
                    if !kind_ok {
                        return None;
                    }
                    let file_name = entry.file_name().to_string_lossy().into_owned();
                    if file_name.to_lowercase() == comp_lower {
                        Some((file_name, path))
                    } else {
                        None
                    }
                })
                .collect();

            matches.sort_by(|a, b| a.0.cmp(&b.0));
            let (_, next_path) = matches.into_iter().next()?;
            current = next_path;
        }

        self.passes_containment_check(&current).then_some(current)
    }

    fn passes_containment_check(&self, resolved: &Path) -> bool {
        match (fs::canonicalize(&self.base_dir), fs::canonicalize(resolved)) {
            (Ok(canon_base), Ok(canon_resolved)) => canon_resolved.starts_with(&canon_base),
            _ => true,
        }
    }

    /// Decodes image bytes into an RGBA8 [`AvatarTexture`], using an optional file path
    /// extension hint so headerless formats like TGA decode reliably while still
    /// falling back to magic-byte probing for misnamed files.
    pub fn decode_texture_bytes(bytes: &[u8], path_hint: Option<&Path>) -> Result<AvatarTexture> {
        let hinted_format = path_hint.and_then(|p| ImageFormat::from_path(p).ok());
        let dyn_img = match hinted_format {
            Some(fmt) => image::load_from_memory_with_format(bytes, fmt)
                .or_else(|_| image::load_from_memory(bytes))
                .context("Không thể giải mã dữ liệu ảnh texture")?,
            None => image::load_from_memory(bytes)
                .context("Không thể giải mã dữ liệu ảnh texture")?,
        };

        let rgba = dyn_img.to_rgba8();
        let (width, height) = rgba.dimensions();
        if width == 0 || height == 0 {
            bail!("Ảnh texture có kích thước không hợp lệ ({width}x{height})");
        }

        Ok(AvatarTexture {
            width,
            height,
            rgba: rgba.into_raw(),
        })
    }

    /// Resolves `raw_rel_path` under `base_dir`, reads its bytes, and decodes it as
    /// an RGBA8 [`AvatarTexture`].
    pub fn load_rgba_texture(&self, raw_rel_path: &str) -> Result<AvatarTexture> {
        let resolved = self.resolve(raw_rel_path).ok_or_else(|| {
            anyhow!(
                "Không tìm thấy tệp texture \"{raw_rel_path}\" trong thư mục \"{}\"",
                self.base_dir.display()
            )
        })?;

        let bytes = fs::read(&resolved).with_context(|| {
            format!("Không thể đọc tệp texture \"{}\"", resolved.display())
        })?;

        Self::decode_texture_bytes(&bytes, Some(&resolved)).with_context(|| {
            format!("Không thể giải mã tệp texture \"{}\"", resolved.display())
        })
    }
}

impl AssetSource for AssetResolver {
    fn load_rgba_texture(&self, raw_rel_path: &str) -> Result<AvatarTexture> {
        AssetResolver::load_rgba_texture(self, raw_rel_path)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::time::{SystemTime, UNIX_EPOCH};

    use image::{ImageFormat, Rgba, RgbaImage};

    use super::*;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "avatar_core_assets_test_{prefix}_{}_{}",
                std::process::id(),
                unique
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn encode_test_rgba(format: ImageFormat, rgba: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_fn(2, 2, |_, _| Rgba(rgba));
        let mut buf = Vec::new();
        if format == ImageFormat::Jpeg {
            let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
            rgb.write_to(&mut Cursor::new(&mut buf), format).unwrap();
        } else {
            img.write_to(&mut Cursor::new(&mut buf), format).unwrap();
        }
        buf
    }

    #[test]
    fn from_model_path_extracts_parent_or_dot() {
        let nested = AssetResolver::from_model_path(Path::new("avatars/miku/miku.pmx"));
        assert_eq!(nested.base_dir(), Path::new("avatars/miku"));

        let bare = AssetResolver::from_model_path(Path::new("miku.pmx"));
        assert_eq!(bare.base_dir(), Path::new("."));
    }

    #[test]
    fn normalize_relative_components_handles_valid_and_rejects_unsafe_paths() {
        assert_eq!(
            AssetResolver::normalize_relative_components(r"  Tex\SubDir\Body.TGA  "),
            Some(vec![
                "Tex".to_string(),
                "SubDir".to_string(),
                "Body.TGA".to_string(),
            ])
        );
        assert_eq!(
            AssetResolver::normalize_relative_components(r"./tex//./a/../b/face.png"),
            Some(vec!["tex".to_string(), "b".to_string(), "face.png".to_string()])
        );

        // Empty / current-dir only
        assert_eq!(AssetResolver::normalize_relative_components(""), None);
        assert_eq!(AssetResolver::normalize_relative_components("   "), None);
        assert_eq!(AssetResolver::normalize_relative_components("."), None);
        assert_eq!(AssetResolver::normalize_relative_components("./"), None);

        // Escaping base_dir
        assert_eq!(AssetResolver::normalize_relative_components("../secret.png"), None);
        assert_eq!(
            AssetResolver::normalize_relative_components(r"tex\..\..\outside.png"),
            None
        );

        // Absolute Unix, UNC/backslash, and Windows drive-letter paths
        assert_eq!(AssetResolver::normalize_relative_components("/etc/passwd"), None);
        assert_eq!(
            AssetResolver::normalize_relative_components(r"\Windows\win.ini"),
            None
        );
        assert_eq!(
            AssetResolver::normalize_relative_components(r"C:\textures\body.png"),
            None
        );
        assert_eq!(
            AssetResolver::normalize_relative_components("d:/textures/body.png"),
            None
        );
    }

    #[test]
    fn resolve_supports_exact_and_case_insensitive_nested_paths() {
        let tmp = TempDirGuard::new("resolve");
        let nested_dir = tmp.path.join("tex").join("sub");
        fs::create_dir_all(&nested_dir).unwrap();
        let target_file = nested_dir.join("body.tga");
        fs::write(&target_file, b"dummy").unwrap();

        let resolver = AssetResolver::new(&tmp.path);

        // Exact path
        assert_eq!(
            resolver.resolve("tex/sub/body.tga").as_deref(),
            Some(target_file.as_path())
        );

        // Mixed-case directory + filename with Windows backslashes
        assert_eq!(
            resolver.resolve(r"Tex\Sub\Body.TGA").as_deref(),
            Some(target_file.as_path())
        );

        // Non-existent path and traversal path
        assert!(resolver.resolve(r"Tex\Sub\Missing.tga").is_none());
        assert!(resolver.resolve(r"..\outside.tga").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn resolve_blocks_symlinks_escaping_base_dir() {
        let tmp = TempDirGuard::new("symlink_escape");
        let base = tmp.path.join("model");
        fs::create_dir_all(&base).unwrap();
        let outside = tmp.path.join("secret.png");
        fs::write(&outside, encode_test_rgba(ImageFormat::Png, [1, 2, 3, 255])).unwrap();

        let symlink_path = base.join("escape.png");
        std::os::unix::fs::symlink(&outside, &symlink_path).unwrap();

        let resolver = AssetResolver::new(&base);
        assert!(resolver.resolve("escape.png").is_none());
    }

    #[test]
    fn decode_and_load_rgba_texture_supports_png_jpeg_bmp_tga_and_misnamed_fallback() {
        let tmp = TempDirGuard::new("decode");
        let tex_dir = tmp.path.join("textures");
        fs::create_dir_all(&tex_dir).unwrap();

        let png_bytes = encode_test_rgba(ImageFormat::Png, [255, 0, 0, 255]);
        let jpg_bytes = encode_test_rgba(ImageFormat::Jpeg, [0, 255, 0, 255]);
        let bmp_bytes = encode_test_rgba(ImageFormat::Bmp, [0, 0, 255, 255]);
        let tga_bytes = encode_test_rgba(ImageFormat::Tga, [12, 34, 56, 200]);

        fs::write(tex_dir.join("albedo.png"), &png_bytes).unwrap();
        fs::write(tex_dir.join("diffuse.jpg"), &jpg_bytes).unwrap();
        fs::write(tex_dir.join("toon.bmp"), &bmp_bytes).unwrap();
        fs::write(tex_dir.join("hair.tga"), &tga_bytes).unwrap();
        // PNG bytes saved with a .tga extension (tests fallback)
        fs::write(tex_dir.join("misnamed.tga"), &png_bytes).unwrap();

        let resolver = AssetResolver::new(&tmp.path);

        let png_tex = resolver.load_rgba_texture(r"Textures\Albedo.PNG").unwrap();
        assert_eq!((png_tex.width, png_tex.height), (2, 2));
        assert_eq!(&png_tex.rgba[0..4], &[255, 0, 0, 255]);

        let jpg_tex = resolver.load_rgba_texture("textures/diffuse.jpg").unwrap();
        assert_eq!((jpg_tex.width, jpg_tex.height), (2, 2));
        assert_eq!(jpg_tex.rgba.len(), 2 * 2 * 4);

        let bmp_tex = resolver.load_rgba_texture(r"TEXTURES\TOON.BMP").unwrap();
        assert_eq!((bmp_tex.width, bmp_tex.height), (2, 2));
        assert_eq!(&bmp_tex.rgba[0..4], &[0, 0, 255, 255]);

        let tga_tex = resolver.load_rgba_texture(r"Textures\Hair.TGA").unwrap();
        assert_eq!((tga_tex.width, tga_tex.height), (2, 2));
        assert_eq!(&tga_tex.rgba[0..4], &[12, 34, 56, 200]);

        // Direct decode_texture_bytes on TGA with path hint succeeds,
        // and misnamed PNG stored as .tga falls back to magic-byte detection.
        let direct_tga =
            AssetResolver::decode_texture_bytes(&tga_bytes, Some(Path::new("Hair.TGA"))).unwrap();
        assert_eq!((direct_tga.width, direct_tga.height), (2, 2));
        assert_eq!(&direct_tga.rgba[0..4], &[12, 34, 56, 200]);

        let misnamed_tex = resolver.load_rgba_texture("textures/misnamed.tga").unwrap();
        assert_eq!((misnamed_tex.width, misnamed_tex.height), (2, 2));
        assert_eq!(&misnamed_tex.rgba[0..4], &[255, 0, 0, 255]);
    }
}
