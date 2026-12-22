use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use zip::ZipArchive;

use crate::assets::{AssetResolver, AssetSource};
use crate::formats::pmx::compiler::compile_pmx_document;
use crate::formats::pmx::parser::parse_pmx;
use crate::loader::AvatarFormatLoader;
use crate::model::{AvatarModel, AvatarTexture};

/// Maximum uncompressed byte size allowed for a `.pmx` document inside a ZIP archive (128 MiB).
pub const MAX_PMX_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum uncompressed byte size allowed for a single texture inside a ZIP archive (64 MiB).
pub const MAX_TEXTURE_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 16_384;

/// Metadata describing a `.pmx` model entry discovered inside a `.zip` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PmxZipEntryInfo {
    /// Normalized forward-slash relative path inside the archive (e.g. `"Tda Miku/miku.pmx"`).
    pub inner_path: String,
    /// File stem of the `.pmx` entry (e.g. `"miku"`).
    pub stem: String,
}

/// Decodes a raw ZIP entry filename, using UTF-8 when valid and falling back to
/// Shift-JIS (CP932) for legacy Japanese MMD archives.
pub(crate) fn decode_zip_entry_name(raw_bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw_bytes) {
        return s.to_string();
    }
    encoding_rs::SHIFT_JIS
        .decode_without_bom_handling(raw_bytes)
        .0
        .into_owned()
}

fn normalize_zip_entry_components(raw_name: &str) -> Option<Vec<String>> {
    if raw_name.ends_with('/') || raw_name.ends_with('\\') {
        return None;
    }
    let components = AssetResolver::normalize_relative_components(raw_name)?;
    if components
        .iter()
        .any(|c| c.eq_ignore_ascii_case("__MACOSX"))
    {
        return None;
    }
    if components.last().is_some_and(|name| name.starts_with("._")) {
        return None;
    }
    Some(components)
}

fn resolve_relative_in_archive(base_components: &[String], raw_rel_path: &str) -> Option<String> {
    let trimmed = raw_rel_path.trim();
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

    let mut stack = base_components.to_vec();
    let normalized = trimmed.replace('\\', "/");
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

    if stack.is_empty() {
        None
    } else {
        Some(stack.join("/"))
    }
}

fn read_zip_entry_bounded<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>> {
    let entry = archive
        .by_index(index)
        .with_context(|| format!("Không thể mở tệp \"{label}\" trong gói ZIP"))?;
    let declared_size = entry.size();
    if declared_size > max_bytes {
        bail!("Tệp \"{label}\" trong gói ZIP vượt quá giới hạn dung lượng cho phép");
    }

    let mut buf = Vec::with_capacity(declared_size.min(1024 * 1024) as usize);
    entry
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .with_context(|| format!("Không thể giải nén tệp \"{label}\" trong gói ZIP"))?;
    if (buf.len() as u64) > max_bytes {
        bail!("Tệp \"{label}\" trong gói ZIP vượt quá giới hạn dung lượng giải nén");
    }
    Ok(buf)
}

fn is_pmx_file_name(file_name: &str) -> bool {
    let bytes = file_name.as_bytes();
    bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".pmx")
}

struct ZipEntryIndex {
    exact_map: HashMap<String, usize>,
    lower_map: HashMap<String, usize>,
    pmx_entries: Vec<PmxZipEntryInfo>,
}

impl ZipEntryIndex {
    fn build<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Result<Self> {
        let len = archive.len();
        if len > MAX_ZIP_ENTRIES {
            bail!("Gói ZIP chứa quá nhiều tệp ({len} > {MAX_ZIP_ENTRIES})");
        }

        let mut normalized_entries: Vec<(String, usize)> = Vec::with_capacity(len);
        for i in 0..len {
            let raw_entry = archive
                .by_index_raw(i)
                .with_context(|| format!("Không thể đọc mục thứ {i} trong gói ZIP"))?;
            if raw_entry.is_dir() {
                continue;
            }
            let decoded = decode_zip_entry_name(raw_entry.name_raw());
            let Some(components) = normalize_zip_entry_components(&decoded) else {
                continue;
            };
            normalized_entries.push((components.join("/"), i));
        }

        normalized_entries.sort_by(|a, b| {
            a.0.to_lowercase()
                .cmp(&b.0.to_lowercase())
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| a.1.cmp(&b.1))
        });

        let mut exact_map = HashMap::with_capacity(normalized_entries.len());
        let mut lower_map = HashMap::with_capacity(normalized_entries.len());
        let mut pmx_entries = Vec::new();

        for (norm_path, index) in normalized_entries {
            let is_new_exact = !exact_map.contains_key(&norm_path);
            exact_map.entry(norm_path.clone()).or_insert(index);
            lower_map.entry(norm_path.to_lowercase()).or_insert(index);

            if is_new_exact {
                let file_name = norm_path.rsplit('/').next().unwrap_or(&norm_path);
                if is_pmx_file_name(file_name) {
                    let stem = Path::new(&norm_path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("model")
                        .to_string();
                    pmx_entries.push(PmxZipEntryInfo {
                        inner_path: norm_path,
                        stem,
                    });
                }
            }
        }

        Ok(Self {
            exact_map,
            lower_map,
            pmx_entries,
        })
    }
}

/// Inspects a `.zip` archive from a seekable reader and returns all valid `.pmx`
/// entries in deterministic sorted order, filtering out `__MACOSX` and `._*` junk.
pub fn inspect_pmx_zip_entries_from_reader<R: Read + Seek>(
    reader: R,
) -> Result<Vec<PmxZipEntryInfo>> {
    let mut archive =
        ZipArchive::new(reader).context("Tệp ZIP không hợp lệ hoặc bị hỏng")?;
    let index = ZipEntryIndex::build(&mut archive)?;
    Ok(index.pmx_entries)
}

/// Inspects a `.zip` archive on disk and returns all valid `.pmx` entries in
/// deterministic sorted order, filtering out `__MACOSX` and `._*` junk.
pub fn inspect_pmx_zip_entries(zip_path: &Path) -> Result<Vec<PmxZipEntryInfo>> {
    let file = File::open(zip_path)
        .with_context(|| format!("Không thể mở tệp ZIP \"{}\"", zip_path.display()))?;
    inspect_pmx_zip_entries_from_reader(BufReader::new(file))
}

/// In-memory [`AssetSource`] backed by a [`ZipArchive`] for resolving relative
/// PMX textures without extracting files to disk.
pub struct ZipAssetSource<R: Read + Seek> {
    archive: RefCell<ZipArchive<R>>,
    base_components: Vec<String>,
    exact_map: HashMap<String, usize>,
    lower_map: HashMap<String, usize>,
}

impl<R: Read + Seek> AssetSource for ZipAssetSource<R> {
    fn load_rgba_texture(&self, raw_rel_path: &str) -> Result<AvatarTexture> {
        let rel = resolve_relative_in_archive(&self.base_components, raw_rel_path).ok_or_else(
            || {
                anyhow!(
                    "Đường dẫn texture \"{raw_rel_path}\" không hợp lệ hoặc vượt ra ngoài gói ZIP"
                )
            },
        )?;

        let idx = self
            .exact_map
            .get(&rel)
            .or_else(|| self.lower_map.get(&rel.to_lowercase()))
            .copied()
            .ok_or_else(|| anyhow!("Không tìm thấy tệp texture \"{rel}\" trong gói ZIP"))?;

        let bytes = {
            let mut archive = self.archive.borrow_mut();
            read_zip_entry_bounded(&mut archive, idx, MAX_TEXTURE_UNCOMPRESSED_BYTES, &rel)?
        };

        AssetResolver::decode_texture_bytes(&bytes, Some(Path::new(&rel))).with_context(|| {
            format!("Không thể giải mã tệp texture \"{rel}\" trong gói ZIP")
        })
    }
}

/// Loads a PMX avatar model directly from a `.zip` archive reader without
/// extracting temporary files to disk.
pub fn load_pmx_from_zip_reader<R: Read + Seek>(
    reader: R,
    inner_pmx_path: Option<&str>,
) -> Result<AvatarModel> {
    let mut archive =
        ZipArchive::new(reader).context("Tệp ZIP không hợp lệ hoặc bị hỏng")?;
    let index = ZipEntryIndex::build(&mut archive)?;

    let selected = match inner_pmx_path {
        Some(target_raw) => {
            let target_norm = normalize_zip_entry_components(target_raw)
                .map(|c| c.join("/"))
                .ok_or_else(|| anyhow!("Đường dẫn tệp .pmx \"{target_raw}\" không hợp lệ"))?;
            let target_lower = target_norm.to_lowercase();
            index
                .pmx_entries
                .iter()
                .find(|entry| entry.inner_path == target_norm)
                .or_else(|| {
                    index
                        .pmx_entries
                        .iter()
                        .find(|entry| entry.inner_path.to_lowercase() == target_lower)
                })
                .cloned()
                .ok_or_else(|| {
                    anyhow!("Không tìm thấy tệp PMX \"{target_norm}\" trong gói ZIP")
                })?
        }
        None => match index.pmx_entries.len() {
            0 => bail!("Gói ZIP không chứa tệp PMX (.pmx) nào"),
            1 => index.pmx_entries[0].clone(),
            _ => {
                let choices: Vec<String> = index
                    .pmx_entries
                    .iter()
                    .map(|e| format!("{} ({})", e.stem, e.inner_path))
                    .collect();
                bail!(
                    "Gói ZIP chứa nhiều tệp .pmx ({}); cần chỉ định rõ tệp .pmx bên trong",
                    choices.join(", ")
                );
            }
        },
    };

    let pmx_archive_idx = index
        .exact_map
        .get(&selected.inner_path)
        .copied()
        .ok_or_else(|| {
            anyhow!(
                "Không tìm thấy chỉ mục của tệp PMX \"{}\" trong gói ZIP",
                selected.inner_path
            )
        })?;

    let pmx_bytes = read_zip_entry_bounded(
        &mut archive,
        pmx_archive_idx,
        MAX_PMX_UNCOMPRESSED_BYTES,
        &selected.inner_path,
    )?;
    let doc = parse_pmx(&pmx_bytes).context("failed to parse PMX document from ZIP")?;

    let mut base_components: Vec<String> = selected
        .inner_path
        .split('/')
        .map(str::to_string)
        .collect();
    let _ = base_components.pop();

    let zip_assets = ZipAssetSource {
        archive: RefCell::new(archive),
        base_components,
        exact_map: index.exact_map,
        lower_map: index.lower_map,
    };

    compile_pmx_document(&doc, Some(&zip_assets as &dyn AssetSource))
}

/// Loads a PMX avatar model directly from a `.zip` archive file on disk without
/// extracting temporary files.
pub fn load_pmx_from_zip(
    zip_path: &Path,
    inner_pmx_path: Option<&str>,
) -> Result<AvatarModel> {
    let file = File::open(zip_path)
        .with_context(|| format!("Không thể mở tệp ZIP \"{}\"", zip_path.display()))?;
    load_pmx_from_zip_reader(BufReader::new(file), inner_pmx_path)
}

/// Format loader for `.zip` archives containing a single PMX model.
#[derive(Debug, Clone, Copy, Default)]
pub struct PmxZipLoader;

impl AvatarFormatLoader for PmxZipLoader {
    fn format_name(&self) -> &'static str {
        "PMX (ZIP)"
    }

    fn supported_extensions(&self) -> &'static [&'static str] {
        &["zip"]
    }

    fn can_load_path(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    }

    fn load_from_path(&self, path: &Path) -> Result<AvatarModel> {
        load_pmx_from_zip(path, None)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use image::{ImageFormat, Rgba, RgbaImage};
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::model::AvatarFormat;

    fn encode_test_image(format: ImageFormat, rgba: [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_fn(2, 2, |_, _| Rgba(rgba));
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), format).unwrap();
        buf
    }

    fn build_pmx_with_textures(name: &str, texture_paths: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"PMX ");
        buf.extend_from_slice(&2.0f32.to_le_bytes());
        buf.push(8);
        // [encoding=1 (UTF-8), additional_vec4=0, vertex_idx_size=1, tex_idx_size=1,
        //  mat_idx_size=1, bone_idx_size=1, morph_idx_size=1, rigid_idx_size=1]
        buf.extend_from_slice(&[1, 0, 1, 1, 1, 1, 1, 1]);

        let push_str = |b: &mut Vec<u8>, s: &str| {
            b.extend_from_slice(&(s.len() as i32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        };

        push_str(&mut buf, name);
        push_str(&mut buf, name);
        push_str(&mut buf, "");
        push_str(&mut buf, "");

        // 3 vertices forming 1 triangle
        buf.extend_from_slice(&3i32.to_le_bytes());
        let verts = [
            ([-1.0f32, 0.0, 0.0], [0.0f32, 0.0]),
            ([0.0f32, 1.0, 0.0], [0.5f32, 1.0]),
            ([1.0f32, 0.0, 0.0], [1.0f32, 0.0]),
        ];
        for (pos, uv) in verts {
            for f in pos {
                buf.extend_from_slice(&f.to_le_bytes());
            }
            for f in [0.0f32, 0.0, 1.0] {
                buf.extend_from_slice(&f.to_le_bytes());
            }
            for f in uv {
                buf.extend_from_slice(&f.to_le_bytes());
            }
            buf.push(0); // BDEF1
            buf.push(0); // bone 0
            buf.extend_from_slice(&1.0f32.to_le_bytes()); // edge_scale
        }

        // 3 indices
        buf.extend_from_slice(&3i32.to_le_bytes());
        buf.extend_from_slice(&[0u8, 1, 2]);

        // Textures
        buf.extend_from_slice(&(texture_paths.len() as i32).to_le_bytes());
        for tex in texture_paths {
            push_str(&mut buf, tex);
        }

        // 1 Material referencing texture 0 (if present) and toon texture 1 (if present)
        buf.extend_from_slice(&1i32.to_le_bytes());
        push_str(&mut buf, "Mat0");
        push_str(&mut buf, "Mat0");
        for f in [1.0f32, 1.0, 1.0, 1.0] {
            buf.extend_from_slice(&f.to_le_bytes()); // diffuse
        }
        for f in [0.0f32, 0.0, 0.0] {
            buf.extend_from_slice(&f.to_le_bytes()); // specular
        }
        buf.extend_from_slice(&1.0f32.to_le_bytes()); // specular_strength
        for f in [0.5f32, 0.5, 0.5] {
            buf.extend_from_slice(&f.to_le_bytes()); // ambient
        }
        buf.push(0); // flags
        for f in [0.0f32, 0.0, 0.0, 1.0] {
            buf.extend_from_slice(&f.to_le_bytes()); // edge_color
        }
        buf.extend_from_slice(&1.0f32.to_le_bytes()); // edge_scale
        buf.push(if texture_paths.is_empty() { 255 } else { 0 }); // texture_index
        buf.push(255); // env_texture_index (-1)
        buf.push(0); // env_blend_mode = Disabled
        if texture_paths.len() > 1 {
            buf.push(0); // toon flag = Texture
            buf.push(1); // toon texture index 1
        } else {
            buf.push(1); // toon flag = Shared
            buf.push(0);
        }
        push_str(&mut buf, ""); // memo
        buf.extend_from_slice(&3i32.to_le_bytes()); // index_count

        // 1 Bone (Root)
        buf.extend_from_slice(&1i32.to_le_bytes());
        push_str(&mut buf, "センター");
        push_str(&mut buf, "Center");
        for f in [0.0f32, 0.0, 0.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        buf.push(255); // parent_index (-1)
        buf.extend_from_slice(&0i32.to_le_bytes()); // layer
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        for f in [0.0f32, 1.0, 0.0] {
            buf.extend_from_slice(&f.to_le_bytes()); // tail offset
        }

        // morphs, display frames, rigid bodies, joints = 0
        for _ in 0..4 {
            buf.extend_from_slice(&0i32.to_le_bytes());
        }

        buf
    }

    fn write_zip_entries(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn single_pmx_wrapped_folder_filters_macosx_and_loads_case_insensitive_textures() {
        let pmx_bytes = build_pmx_with_textures("WrappedMiku", &[r"Tex\Face.PNG", r"TEX\TOON.TGA"]);
        let face_png = encode_test_image(ImageFormat::Png, [255, 10, 20, 255]);
        let toon_tga = encode_test_image(ImageFormat::Tga, [30, 40, 255, 255]);

        let zip_bytes = write_zip_entries(&[
            ("Tda Miku/miku.pmx", &pmx_bytes),
            ("Tda Miku/tex/face.png", &face_png),
            ("Tda Miku/tex/toon.tga", &toon_tga),
            ("__MACOSX/Tda Miku/._miku.pmx", b"appledouble junk"),
        ]);

        let inspected = inspect_pmx_zip_entries_from_reader(Cursor::new(&zip_bytes)).unwrap();
        assert_eq!(
            inspected,
            vec![PmxZipEntryInfo {
                inner_path: "Tda Miku/miku.pmx".to_string(),
                stem: "miku".to_string(),
            }]
        );

        let model = load_pmx_from_zip_reader(Cursor::new(&zip_bytes), None).unwrap();
        assert_eq!(model.format, AvatarFormat::Pmx);
        assert_eq!(model.name, "WrappedMiku");
        assert_eq!(model.textures.len(), 2);
        assert_eq!(&model.textures[0].rgba[0..4], &[255, 10, 20, 255]);
        assert_eq!(&model.textures[1].rgba[0..4], &[30, 40, 255, 255]);
    }

    #[test]
    fn decodes_shift_jis_zip_entry_filenames_and_loads_japanese_texture() {
        let (sjis_bytes, _, had_errors) = encoding_rs::SHIFT_JIS.encode("テクスチャ/顔.png");
        assert!(!had_errors);
        let placeholder = "x".repeat(sjis_bytes.len());
        assert_eq!(placeholder.len(), sjis_bytes.len());

        let pmx_bytes = build_pmx_with_textures("SjisMiku", &["テクスチャ/顔.png"]);
        let face_png = encode_test_image(ImageFormat::Png, [11, 22, 33, 255]);

        let mut zip_bytes = write_zip_entries(&[
            ("model.pmx", &pmx_bytes),
            (&placeholder, &face_png),
        ]);

        // Patch both Local File Header (PK\x03\x04) and Central Directory Header (PK\x01\x02)
        // to use raw Shift-JIS bytes and clear the UTF-8 general-purpose bit flag (0x0800).
        let needle = placeholder.as_bytes();
        let mut patched_lfh = false;
        let mut patched_cdh = false;
        let mut pos = 0usize;
        while let Some(rel) = zip_bytes[pos..]
            .windows(needle.len())
            .position(|w| w == needle)
        {
            let name_off = pos + rel;
            if name_off >= 30 && &zip_bytes[name_off - 30..name_off - 26] == b"PK\x03\x04" {
                let flag_off = name_off - 24;
                let flags = u16::from_le_bytes([zip_bytes[flag_off], zip_bytes[flag_off + 1]]);
                zip_bytes[flag_off..flag_off + 2].copy_from_slice(&(flags & !0x0800).to_le_bytes());
                zip_bytes[name_off..name_off + needle.len()].copy_from_slice(&sjis_bytes);
                patched_lfh = true;
            } else if name_off >= 46 && &zip_bytes[name_off - 46..name_off - 42] == b"PK\x01\x02" {
                let flag_off = name_off - 38;
                let flags = u16::from_le_bytes([zip_bytes[flag_off], zip_bytes[flag_off + 1]]);
                zip_bytes[flag_off..flag_off + 2].copy_from_slice(&(flags & !0x0800).to_le_bytes());
                zip_bytes[name_off..name_off + needle.len()].copy_from_slice(&sjis_bytes);
                patched_cdh = true;
            }
            pos = name_off + needle.len();
        }
        assert!(patched_lfh && patched_cdh, "expected both ZIP headers to be patched");

        assert_eq!(decode_zip_entry_name(&sjis_bytes), "テクスチャ/顔.png");

        let model = load_pmx_from_zip_reader(Cursor::new(&zip_bytes), None).unwrap();
        assert_eq!(model.name, "SjisMiku");
        assert_eq!(model.textures.len(), 1);
        assert_eq!(&model.textures[0].rgba[0..4], &[11, 22, 33, 255]);
    }

    #[test]
    fn multi_pmx_zip_inspection_disambiguation_and_parent_relative_textures() {
        let normal_pmx = build_pmx_with_textures("Normal", &[]);
        let winter_pmx = build_pmx_with_textures("Winter", &[]);
        let alt_pmx = build_pmx_with_textures("Alt", &["../tex/face.png"]);
        let face_png = encode_test_image(ImageFormat::Png, [77, 88, 99, 255]);

        let zip_bytes = write_zip_entries(&[
            ("pack/winter.pmx", &winter_pmx),
            ("pack/models/alt.pmx", &alt_pmx),
            ("pack/normal.pmx", &normal_pmx),
            ("pack/tex/face.png", &face_png),
        ]);

        let inspected = inspect_pmx_zip_entries_from_reader(Cursor::new(&zip_bytes)).unwrap();
        let paths: Vec<&str> = inspected.iter().map(|e| e.inner_path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["pack/models/alt.pmx", "pack/normal.pmx", "pack/winter.pmx"]
        );

        let err = load_pmx_from_zip_reader(Cursor::new(&zip_bytes), None).unwrap_err();
        assert!(err.to_string().contains("nhiều tệp .pmx"));

        let alt_model =
            load_pmx_from_zip_reader(Cursor::new(&zip_bytes), Some("pack/models/alt.pmx")).unwrap();
        assert_eq!(alt_model.name, "Alt");
        assert_eq!(alt_model.textures.len(), 1);
        assert_eq!(&alt_model.textures[0].rgba[0..4], &[77, 88, 99, 255]);
    }

    #[test]
    fn security_and_malformed_zip_inputs_are_rejected() {
        let base = vec!["pack".to_string(), "models".to_string()];
        assert_eq!(
            resolve_relative_in_archive(&base, r"..\tex\face.png").as_deref(),
            Some("pack/tex/face.png")
        );
        assert_eq!(
            resolve_relative_in_archive(&base, "../../../escape.png"),
            None
        );
        assert_eq!(resolve_relative_in_archive(&base, "/etc/passwd"), None);
        assert_eq!(resolve_relative_in_archive(&base, r"\Windows\win.ini"), None);
        assert_eq!(
            resolve_relative_in_archive(&base, r"C:\textures\body.png"),
            None
        );

        // ZIP with 0 .pmx files
        let no_pmx_zip = write_zip_entries(&[("readme.txt", b"hello")]);
        let err_empty = load_pmx_from_zip_reader(Cursor::new(&no_pmx_zip), None).unwrap_err();
        assert!(err_empty.to_string().contains("không chứa tệp PMX"));

        // Corrupted bytes
        assert!(load_pmx_from_zip_reader(Cursor::new(b"not a zip archive"), None).is_err());
        assert!(inspect_pmx_zip_entries_from_reader(Cursor::new(b"not a zip archive")).is_err());
    }
}
