use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use crate::avatar::pack2d::{LoadedAvatarPack2D, parse_manifest_json};
use crate::avatar::vrm::VrmModel;

pub const DEFAULT_AVATAR_DIR: &str = "avatars";

/// Resolves the default `avatars/` directory next to the current executable,
/// falling back to a relative `avatars/` path if the executable path cannot be determined.
pub fn default_avatar_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|dir| dir.join(DEFAULT_AVATAR_DIR)))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_AVATAR_DIR))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarConfig {
    pub avatar_dir: PathBuf,
    pub avatar_model: Option<String>,
}

impl Default for AvatarConfig {
    fn default() -> Self {
        Self {
            avatar_dir: default_avatar_dir(),
            avatar_model: None,
        }
    }
}

impl AvatarConfig {
    /// Load avatar configuration from `.env` (if present) and process environment variables.
    pub fn from_env() -> Self {
        dotenvy::dotenv().ok();
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Load avatar configuration using a custom key-lookup function.
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let get_trimmed = |key: &str| -> Option<String> {
            lookup(key).and_then(|v| {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            })
        };

        let avatar_dir = get_trimmed("GEHIHI_AVATAR_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(default_avatar_dir);
        let avatar_model = get_trimmed("GEHIHI_AVATAR_MODEL");

        Self {
            avatar_dir,
            avatar_model,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvatarEntryKind {
    CustomPack2D(PathBuf),
    Vrm3D(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarEntry {
    pub label: String,
    pub kind: AvatarEntryKind,
}

#[derive(Debug, Clone)]
pub enum LoadedAvatarAsset {
    Pack2D(Arc<LoadedAvatarPack2D>),
    Vrm3D(Arc<VrmModel>),
}

impl AvatarEntry {
    /// Returns `true` if `query` matches this entry's label, file name/stem (VRM), or folder name (2D pack)
    /// ASCII case-insensitively.
    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim();
        if q.is_empty() {
            return false;
        }
        if self.label.eq_ignore_ascii_case(q) {
            return true;
        }
        match &self.kind {
            AvatarEntryKind::Vrm3D(path) => {
                let name_matches = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(q));
                let stem_matches = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(q));
                name_matches || stem_matches
            }
            AvatarEntryKind::CustomPack2D(dir) => dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(q)),
        }
    }

    /// Compares two entries by source identity, canonicalizing paths when possible.
    pub fn is_same_source(&self, other: &Self) -> bool {
        match (&self.kind, &other.kind) {
            (AvatarEntryKind::CustomPack2D(a), AvatarEntryKind::CustomPack2D(b))
            | (AvatarEntryKind::Vrm3D(a), AvatarEntryKind::Vrm3D(b)) => paths_match(a, b),
            _ => false,
        }
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn pack_label_from_dir(dir: &Path) -> String {
    let manifest_path = dir.join("avatar.json");
    if let Ok(raw) = fs::read_to_string(&manifest_path)
        && let Ok(manifest) = parse_manifest_json(&raw)
    {
        let trimmed = manifest.name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    dir.file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Pack 2D")
        .to_string()
}

/// Classifies a filesystem path into a supported avatar catalog entry.
pub fn classify_avatar_path(path: &Path) -> Result<AvatarEntry> {
    if !path.exists() {
        bail!("Không tìm thấy tệp hoặc thư mục avatar: {}", path.display());
    }

    if path.is_file() {
        let ext_is_vrm = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("vrm"));
        if ext_is_vrm {
            let label = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("VRM 3D")
                .to_string();
            return Ok(AvatarEntry {
                label,
                kind: AvatarEntryKind::Vrm3D(path.to_path_buf()),
            });
        }

        let is_avatar_json = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("avatar.json"));
        if is_avatar_json && let Some(parent) = path.parent() {
            let label = pack_label_from_dir(parent);
            return Ok(AvatarEntry {
                label,
                kind: AvatarEntryKind::CustomPack2D(parent.to_path_buf()),
            });
        }

        bail!(
            "Định dạng tệp chưa được hỗ trợ (cần .vrm hoặc avatar.json): {}",
            path.display()
        );
    }

    if path.is_dir() {
        if path.join("avatar.json").is_file() {
            let label = pack_label_from_dir(path);
            return Ok(AvatarEntry {
                label,
                kind: AvatarEntryKind::CustomPack2D(path.to_path_buf()),
            });
        }
        bail!("Thư mục không chứa tệp avatar.json");
    }

    bail!("Đường dẫn avatar không hợp lệ: {}", path.display());
}

#[derive(Debug, Clone, Default)]
pub struct AvatarCatalog {
    entries: Vec<AvatarEntry>,
}

impl AvatarCatalog {
    /// Ensures `dir` exists (creating it if missing) and scans immediate `.vrm` files
    /// and 2D pack subdirectories containing `avatar.json`, sorted deterministically.
    pub fn ensure_and_discover(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)
            .with_context(|| format!("Không thể tạo thư mục model \"{}\"", dir.display()))?;
        if !dir.is_dir() {
            bail!("Đường dẫn \"{}\" không phải là thư mục", dir.display());
        }

        let read_dir = fs::read_dir(dir)
            .with_context(|| format!("Không thể đọc thư mục model \"{}\"", dir.display()))?;

        let mut discovered = Vec::new();
        for item in read_dir.flatten() {
            let path = item.path();
            let is_candidate = if path.is_file() {
                path.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("vrm"))
            } else if path.is_dir() {
                path.join("avatar.json").is_file()
            } else {
                false
            };

            if is_candidate && let Ok(entry) = classify_avatar_path(&path) {
                discovered.push(entry);
            }
        }

        discovered.sort_by(|a, b| {
            let key_a = (a.label.to_ascii_lowercase(), entry_sort_path(a));
            let key_b = (b.label.to_ascii_lowercase(), entry_sort_path(b));
            key_a.cmp(&key_b)
        });

        let mut catalog = Self::default();
        for entry in discovered {
            catalog.upsert(entry);
        }

        Ok(catalog)
    }

    /// Resolves the startup avatar entry according to strict `GEHIHI_AVATAR_MODEL` rules.
    pub fn resolve_selected_entry<'a>(
        &'a self,
        configured_model: Option<&str>,
        dir: &Path,
    ) -> Result<&'a AvatarEntry, String> {
        if let Some(name) = configured_model.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(entry) = self.entries.iter().find(|e| e.matches_query(name)) {
                return Ok(entry);
            }
            if self.entries.is_empty() {
                return Err(format!(
                    "Không tìm thấy model \"{name}\" trong thư mục \"{}\". Thư mục hiện đang trống.",
                    dir.display()
                ));
            }
            let available = self
                .entries
                .iter()
                .map(|e| e.label.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "Không tìm thấy model \"{name}\" trong thư mục \"{}\". Các model hiện có: {available}.",
                dir.display()
            ));
        }

        match self.entries.len() {
            0 => Err(format!(
                "Chưa có model nào trong thư mục \"{}\". Hãy thêm 1 file .vrm hoặc thư mục pack 2D (có avatar.json) vào đây nhé.",
                dir.display()
            )),
            1 => Ok(&self.entries[0]),
            _ => {
                let available = self
                    .entries
                    .iter()
                    .map(|e| e.label.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(format!(
                    "Có nhiều model trong thư mục \"{}\" ({available}). Vui lòng đặt GEHIHI_AVATAR_MODEL=<tên_model> trong .env để chọn model mặc định.",
                    dir.display()
                ))
            }
        }
    }

    pub fn entries(&self) -> &[AvatarEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, idx: usize) -> Option<&AvatarEntry> {
        self.entries.get(idx)
    }

    pub fn find_index(&self, target: &AvatarEntry) -> Option<usize> {
        self.entries.iter().position(|e| e.is_same_source(target))
    }

    pub fn upsert(&mut self, entry: AvatarEntry) -> usize {
        if let Some(idx) = self.find_index(&entry) {
            return idx;
        }
        self.entries.push(entry);
        self.entries.len() - 1
    }
}

fn entry_sort_path(entry: &AvatarEntry) -> String {
    match &entry.kind {
        AvatarEntryKind::CustomPack2D(p) | AvatarEntryKind::Vrm3D(p) => {
            p.to_string_lossy().to_ascii_lowercase()
        }
    }
}

/// Loads the avatar asset for a catalog entry.
pub fn load_avatar_entry(entry: &AvatarEntry) -> Result<LoadedAvatarAsset> {
    match &entry.kind {
        AvatarEntryKind::CustomPack2D(dir) => {
            LoadedAvatarPack2D::load_from_dir(dir).map(|p| LoadedAvatarAsset::Pack2D(Arc::new(p)))
        }
        AvatarEntryKind::Vrm3D(path) => {
            VrmModel::load_from_path(path).map(|m| LoadedAvatarAsset::Vrm3D(Arc::new(m)))
        }
    }
}

/// Formats avatar loading errors into concise, user-friendly Vietnamese messages.
pub fn format_avatar_load_error_vietnamese(label: &str, err: &anyhow::Error) -> String {
    let lower = format!("{err:#}").to_ascii_lowercase();

    if lower.contains("không tìm thấy")
        || lower.contains("not found")
        || lower.contains("no such file")
    {
        return format!("Không tìm thấy model \"{label}\". Bạn kiểm tra lại đường dẫn nhé.");
    }

    if lower.contains("chưa được hỗ trợ") || lower.contains("không chứa tệp avatar.json") {
        return format!(
            "Định dạng \"{label}\" chưa hỗ trợ. Hãy chọn file .vrm hoặc thư mục pack 2D có avatar.json."
        );
    }

    if lower.contains("vrm")
        || lower.contains("glb")
        || lower.contains("gltf")
        || lower.contains("humanoid")
    {
        return format!(
            "Không thể tải model 3D VRM \"{label}\". Tệp có thể bị hỏng hoặc không đúng chuẩn VRM."
        );
    }

    if lower.contains("avatar.json")
        || lower.contains("manifest")
        || lower.contains("layer")
        || lower.contains("png")
        || lower.contains("image")
        || lower.contains("dimension")
    {
        return format!(
            "Không thể tải pack 2D \"{label}\". Kiểm tra lại avatar.json và các ảnh PNG bên trong nhé."
        );
    }

    format!("Không thể tải model \"{label}\". Bạn thử lại với file .vrm hoặc pack 2D hợp lệ nhé.")
}

/// Formats an error message in Vietnamese when a 3D VRM avatar is missing its mandatory `idle.vrma`.
pub fn format_missing_vrma_idle_error_vietnamese(animations_dir: &Path) -> String {
    format!(
        "Model 3D VRM bắt buộc phải có tệp hoạt ảnh \"idle.vrma\" trong thư mục \"{}\". Hãy đặt ít nhất tệp idle.vrma (chuẩn VRM Animation 1.0) vào thư mục này rồi khởi động lại ứng dụng.",
        animations_dir.display()
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{SystemTime, UNIX_EPOCH};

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
                "gehihi_catalog_test_{prefix}_{}_{}",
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

    fn write_tiny_png(path: &Path) {
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 200, 180, 255]));
        img.save(path).unwrap();
    }

    fn build_minimal_vrm_bytes() -> Vec<u8> {
        let mut json_bytes = serde_json::to_vec(&serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "CatalogTestVrm" },
                    "humanoid": { "humanBones": { "head": { "node": 0 } } }
                }
            },
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "translation": [0.0, 1.5, 0.0], "mesh": 0 }],
            "buffers": [{ "byteLength": 36 }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3",
                "min": [0.0, 0.0, 0.0],
                "max": [0.1, 0.1, 0.0]
            }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }]
        }))
        .unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let bin: Vec<u8> = [0.0f32, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.1, 0.0]
            .into_iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);
        glb
    }

    fn write_sample_pack2d(dir: &Path, name: &str) {
        fs::create_dir_all(dir).unwrap();
        write_tiny_png(&dir.join("head.png"));
        let manifest = serde_json::json!({
            "version": 1,
            "name": name,
            "canvas_width": 64.0,
            "canvas_height": 64.0,
            "layers": [
                {
                    "id": "head",
                    "file": "head.png",
                    "role": "head"
                }
            ]
        });
        fs::write(
            dir.join("avatar.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    fn map_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn avatar_config_from_lookup_handles_defaults_whitespace_and_overrides() {
        let expected_default = default_avatar_dir();

        let def = AvatarConfig::from_lookup(map_lookup(&[]));
        assert_eq!(def.avatar_dir, expected_default);
        assert_eq!(def.avatar_model, None);

        let blank = AvatarConfig::from_lookup(map_lookup(&[
            ("GEHIHI_AVATAR_DIR", "   \t "),
            ("GEHIHI_AVATAR_MODEL", "  \n "),
        ]));
        assert_eq!(blank.avatar_dir, expected_default);
        assert_eq!(blank.avatar_model, None);

        let custom = AvatarConfig::from_lookup(map_lookup(&[
            ("GEHIHI_AVATAR_DIR", "  ./my_models  "),
            ("GEHIHI_AVATAR_MODEL", "  aria.vrm "),
        ]));
        assert_eq!(custom.avatar_dir, PathBuf::from("./my_models"));
        assert_eq!(custom.avatar_model, Some("aria.vrm".to_string()));
    }

    #[test]
    fn classify_avatar_path_handles_vrm_pack2d_manifest_and_rejects_invalid() {
        let tmp = TempDirGuard::new("classify");

        // Mixed-case .VRM file
        let vrm_path = tmp.path.join("MikaChan.VRM");
        fs::write(&vrm_path, build_minimal_vrm_bytes()).unwrap();
        let vrm_entry = classify_avatar_path(&vrm_path).unwrap();
        assert_eq!(vrm_entry.label, "MikaChan");
        assert!(matches!(vrm_entry.kind, AvatarEntryKind::Vrm3D(_)));

        // 2D pack folder and direct avatar.json file
        let pack_dir = tmp.path.join("chibi_pack");
        write_sample_pack2d(&pack_dir, "Chibi Sora");
        let dir_entry = classify_avatar_path(&pack_dir).unwrap();
        assert_eq!(dir_entry.label, "Chibi Sora");
        assert!(matches!(dir_entry.kind, AvatarEntryKind::CustomPack2D(_)));

        let manifest_entry = classify_avatar_path(&pack_dir.join("avatar.json")).unwrap();
        assert_eq!(manifest_entry.label, "Chibi Sora");
        assert!(dir_entry.is_same_source(&manifest_entry));

        // Reject missing path
        let missing = tmp.path.join("does_not_exist.vrm");
        assert!(classify_avatar_path(&missing).is_err());

        // Reject unsupported file extension
        let txt_path = tmp.path.join("notes.txt");
        fs::write(&txt_path, "hello").unwrap();
        assert!(classify_avatar_path(&txt_path).is_err());

        // Reject directory without avatar.json
        let empty_dir = tmp.path.join("empty_folder");
        fs::create_dir_all(&empty_dir).unwrap();
        assert!(classify_avatar_path(&empty_dir).is_err());
    }

    #[test]
    fn ensure_and_discover_auto_creates_missing_dir_and_returns_sorted_entries() {
        let tmp = TempDirGuard::new("discover");

        // Missing dir -> auto-created and returns 0 entries
        let missing_dir = tmp.path.join("nested/missing_avatars");
        assert!(!missing_dir.exists());
        let empty_catalog = AvatarCatalog::ensure_and_discover(&missing_dir).unwrap();
        assert!(missing_dir.is_dir());
        assert_eq!(empty_catalog.len(), 0);
        assert!(empty_catalog.is_empty());

        // Populated dir with .vrm, 2D pack, and unrelated files
        let models_dir = tmp.path.join("avatars");
        fs::create_dir_all(&models_dir).unwrap();
        let beta_vrm = models_dir.join("Beta.vrm");
        fs::write(&beta_vrm, build_minimal_vrm_bytes()).unwrap();
        write_sample_pack2d(&models_dir.join("alpha_dir"), "Alpha 2D");
        fs::write(models_dir.join("readme.txt"), "ignored").unwrap();

        let catalog = AvatarCatalog::ensure_and_discover(&models_dir).unwrap();
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog.entries()[0].label, "Alpha 2D");
        assert_eq!(catalog.entries()[1].label, "Beta");
    }

    #[test]
    fn resolve_selected_entry_enforces_strict_selection_rules() {
        let tmp = TempDirGuard::new("resolve");
        let empty_dir = tmp.path.join("empty_avatars");
        let empty_catalog = AvatarCatalog::ensure_and_discover(&empty_dir).unwrap();

        // 0 models -> Err
        let err_empty = empty_catalog
            .resolve_selected_entry(None, &empty_dir)
            .unwrap_err();
        assert!(err_empty.contains("Chưa có model nào"));

        // 1 model + None -> Ok (auto-selected)
        let one_dir = tmp.path.join("one_avatar");
        fs::create_dir_all(&one_dir).unwrap();
        fs::write(one_dir.join("Aria.vrm"), build_minimal_vrm_bytes()).unwrap();
        let one_catalog = AvatarCatalog::ensure_and_discover(&one_dir).unwrap();
        let auto_selected = one_catalog.resolve_selected_entry(None, &one_dir).unwrap();
        assert_eq!(auto_selected.label, "Aria");

        // 1 model + matching query (label/stem/filename case-insensitively) -> Ok
        assert_eq!(
            one_catalog
                .resolve_selected_entry(Some("aria"), &one_dir)
                .unwrap()
                .label,
            "Aria"
        );
        assert_eq!(
            one_catalog
                .resolve_selected_entry(Some("ARIA.VRM"), &one_dir)
                .unwrap()
                .label,
            "Aria"
        );

        // 1 model + non-existent configured model -> Err (MUST NOT fall back to the 1 existing model)
        let err_missing_one = one_catalog
            .resolve_selected_entry(Some("missing"), &one_dir)
            .unwrap_err();
        assert!(err_missing_one.contains("missing"));
        assert!(err_missing_one.contains("Aria"));

        // 2 models + None -> Err (lists both names and mentions GEHIHI_AVATAR_MODEL)
        let two_dir = tmp.path.join("two_avatars");
        fs::create_dir_all(&two_dir).unwrap();
        fs::write(two_dir.join("Beta.vrm"), build_minimal_vrm_bytes()).unwrap();
        write_sample_pack2d(&two_dir.join("alpha_folder"), "Alpha 2D");
        let two_catalog = AvatarCatalog::ensure_and_discover(&two_dir).unwrap();

        let err_multi = two_catalog.resolve_selected_entry(None, &two_dir).unwrap_err();
        assert!(err_multi.contains("Alpha 2D"));
        assert!(err_multi.contains("Beta"));
        assert!(err_multi.contains("GEHIHI_AVATAR_MODEL"));

        // 2 models + matching query by folder name / label / filename -> Ok
        assert_eq!(
            two_catalog
                .resolve_selected_entry(Some("ALPHA_FOLDER"), &two_dir)
                .unwrap()
                .label,
            "Alpha 2D"
        );
        assert_eq!(
            two_catalog
                .resolve_selected_entry(Some("beta.vrm"), &two_dir)
                .unwrap()
                .label,
            "Beta"
        );
    }

    #[test]
    fn load_avatar_entry_loads_pack2d_and_minimal_vrm() {
        let tmp = TempDirGuard::new("load");

        let pack_dir = tmp.path.join("pack");
        write_sample_pack2d(&pack_dir, "Test Pack");
        let pack_entry = classify_avatar_path(&pack_dir).unwrap();
        match load_avatar_entry(&pack_entry).unwrap() {
            LoadedAvatarAsset::Pack2D(pack) => {
                assert_eq!(pack.name, "Test Pack");
                assert_eq!(pack.layers.len(), 1);
            }
            other => panic!("expected Pack2D, got {other:?}"),
        }

        let vrm_path = tmp.path.join("mini.vrm");
        fs::write(&vrm_path, build_minimal_vrm_bytes()).unwrap();
        let vrm_entry = classify_avatar_path(&vrm_path).unwrap();
        match load_avatar_entry(&vrm_entry).unwrap() {
            LoadedAvatarAsset::Vrm3D(model) => {
                assert_eq!(model.name, "CatalogTestVrm");
            }
            other => panic!("expected Vrm3D, got {other:?}"),
        }
    }
}
