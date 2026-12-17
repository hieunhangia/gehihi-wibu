use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use avatar_core::{AvatarLoaderRegistry, AvatarModel};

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
pub struct AvatarEntry {
    pub label: String,
    pub path: PathBuf,
}

impl AvatarEntry {
    /// Returns `true` if `query` matches this entry's label or VRM file name/stem
    /// ASCII case-insensitively.
    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim();
        if q.is_empty() {
            return false;
        }
        if self.label.eq_ignore_ascii_case(q) {
            return true;
        }
        let name_matches = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(q));
        let stem_matches = self
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case(q));
        name_matches || stem_matches
    }

    /// Compares two entries by source identity, canonicalizing paths when possible.
    pub fn is_same_source(&self, other: &Self) -> bool {
        paths_match(&self.path, &other.path)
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

/// Classifies a filesystem path into a supported 3D VRM avatar catalog entry.
pub fn classify_avatar_path(path: &Path) -> Result<AvatarEntry> {
    if !path.exists() {
        bail!("Không tìm thấy tệp avatar: {}", path.display());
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
                path: path.to_path_buf(),
            });
        }

        bail!(
            "Định dạng tệp chưa được hỗ trợ (chỉ hỗ trợ tệp .vrm): {}",
            path.display()
        );
    }

    bail!(
        "Đường dẫn avatar phải là tệp .vrm hợp lệ: {}",
        path.display()
    );
}

#[derive(Debug, Clone, Default)]
pub struct AvatarCatalog {
    entries: Vec<AvatarEntry>,
}

impl AvatarCatalog {
    /// Ensures `dir` exists (creating it if missing) and scans immediate `.vrm` files,
    /// sorted deterministically.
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
            let is_candidate = path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("vrm"));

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
                "Chưa có model 3D VRM nào trong thư mục \"{}\". Hãy thêm 1 tệp .vrm vào đây nhé.",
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
    entry.path.to_string_lossy().to_ascii_lowercase()
}

/// Loads the 3D avatar model for a catalog entry.
pub fn load_avatar_entry(entry: &AvatarEntry) -> Result<Arc<AvatarModel>> {
    AvatarLoaderRegistry::with_default_loaders()
        .load_from_path(&entry.path)
        .map(Arc::new)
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

    if lower.contains("chưa được hỗ trợ") || lower.contains("phải là tệp .vrm") {
        return format!(
            "Định dạng \"{label}\" chưa hỗ trợ. Hệ thống chỉ hỗ trợ tệp 3D VRM (.vrm)."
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

    format!("Không thể tải model 3D VRM \"{label}\". Bạn thử lại với tệp .vrm hợp lệ nhé.")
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
    fn classify_avatar_path_handles_vrm_and_rejects_invalid() {
        let tmp = TempDirGuard::new("classify");

        // Mixed-case .VRM file
        let vrm_path = tmp.path.join("MikaChan.VRM");
        fs::write(&vrm_path, build_minimal_vrm_bytes()).unwrap();
        let vrm_entry = classify_avatar_path(&vrm_path).unwrap();
        assert_eq!(vrm_entry.label, "MikaChan");
        assert_eq!(vrm_entry.path, vrm_path);

        // Reject missing path
        let missing = tmp.path.join("does_not_exist.vrm");
        assert!(classify_avatar_path(&missing).is_err());

        // Reject unsupported file extensions (including legacy avatar.json)
        let txt_path = tmp.path.join("notes.txt");
        fs::write(&txt_path, "hello").unwrap();
        assert!(classify_avatar_path(&txt_path).is_err());

        let legacy_dir = tmp.path.join("legacy_folder");
        fs::create_dir_all(&legacy_dir).unwrap();
        let manifest_path = legacy_dir.join("avatar.json");
        fs::write(&manifest_path, "{}").unwrap();
        assert!(classify_avatar_path(&manifest_path).is_err());

        // Reject directories (both empty and containing avatar.json)
        let empty_dir = tmp.path.join("empty_folder");
        fs::create_dir_all(&empty_dir).unwrap();
        assert!(classify_avatar_path(&empty_dir).is_err());
        assert!(classify_avatar_path(&legacy_dir).is_err());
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

        // Populated dir with .vrm files, unrelated files, and a subdirectory (ignored)
        let models_dir = tmp.path.join("avatars");
        fs::create_dir_all(&models_dir).unwrap();
        fs::write(models_dir.join("Beta.vrm"), build_minimal_vrm_bytes()).unwrap();
        fs::write(models_dir.join("Alpha.vrm"), build_minimal_vrm_bytes()).unwrap();
        fs::write(models_dir.join("readme.txt"), "ignored").unwrap();
        let subdir = models_dir.join("ignored_subdir");
        fs::create_dir_all(&subdir).unwrap();
        fs::write(subdir.join("avatar.json"), "{}").unwrap();

        let catalog = AvatarCatalog::ensure_and_discover(&models_dir).unwrap();
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog.entries()[0].label, "Alpha");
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
        assert!(err_empty.contains("Chưa có model 3D VRM nào"));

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
        fs::write(two_dir.join("Alpha.vrm"), build_minimal_vrm_bytes()).unwrap();
        let two_catalog = AvatarCatalog::ensure_and_discover(&two_dir).unwrap();

        let err_multi = two_catalog.resolve_selected_entry(None, &two_dir).unwrap_err();
        assert!(err_multi.contains("Alpha"));
        assert!(err_multi.contains("Beta"));
        assert!(err_multi.contains("GEHIHI_AVATAR_MODEL"));

        // 2 models + matching query by stem / filename -> Ok
        assert_eq!(
            two_catalog
                .resolve_selected_entry(Some("ALPHA"), &two_dir)
                .unwrap()
                .label,
            "Alpha"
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
    fn load_avatar_entry_loads_minimal_vrm() {
        let tmp = TempDirGuard::new("load");

        let vrm_path = tmp.path.join("mini.vrm");
        fs::write(&vrm_path, build_minimal_vrm_bytes()).unwrap();
        let vrm_entry = classify_avatar_path(&vrm_path).unwrap();
        let model = load_avatar_entry(&vrm_entry).unwrap();
        assert_eq!(model.name, "CatalogTestVrm");
    }

    #[test]
    fn format_avatar_load_error_vietnamese_is_vrm_only() {
        let unsupported = anyhow::anyhow!("Định dạng tệp chưa được hỗ trợ (chỉ hỗ trợ tệp .vrm)");
        let msg_unsupported = format_avatar_load_error_vietnamese("ModelA", &unsupported);
        assert!(msg_unsupported.contains("3D VRM"));
        assert!(!msg_unsupported.contains("2D"));

        let generic = anyhow::anyhow!("some generic error");
        let msg_generic = format_avatar_load_error_vietnamese("ModelB", &generic);
        assert!(msg_generic.contains("3D VRM"));
        assert!(!msg_generic.contains("2D"));
    }
}
