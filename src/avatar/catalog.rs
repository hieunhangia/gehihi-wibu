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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AvatarSourceKind {
    Vrm,
    Pmx,
}

impl AvatarSourceKind {
    pub fn from_extension(ext: &str) -> Option<Self> {
        if ext.eq_ignore_ascii_case("vrm") {
            Some(Self::Vrm)
        } else if ext.eq_ignore_ascii_case("pmx") {
            Some(Self::Pmx)
        } else {
            None
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Vrm => "VRM",
            Self::Pmx => "PMX",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarEntry {
    pub label: String,
    pub path: PathBuf,
    pub kind: AvatarSourceKind,
}

impl AvatarEntry {
    /// Returns `true` if `query` matches this entry's label, file name/stem,
    /// or `<parent_dir>/<file_name|file_stem>` ASCII case-insensitively.
    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().replace('\\', "/");
        if q.is_empty() {
            return false;
        }
        if self.label.eq_ignore_ascii_case(&q) {
            return true;
        }

        let file_name = self.path.file_name().and_then(|n| n.to_str());
        let file_stem = self.path.file_stem().and_then(|s| s.to_str());
        if file_name.is_some_and(|n| n.eq_ignore_ascii_case(&q))
            || file_stem.is_some_and(|s| s.eq_ignore_ascii_case(&q))
        {
            return true;
        }

        if let Some(parent_name) = self
            .path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
        {
            if let Some(name) = file_name
                && format!("{parent_name}/{name}").eq_ignore_ascii_case(&q)
            {
                return true;
            }
            if let Some(stem) = file_stem
                && format!("{parent_name}/{stem}").eq_ignore_ascii_case(&q)
            {
                return true;
            }
        }

        false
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

fn path_stem_or_fallback(path: &Path, fallback: &str) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn scan_immediate_pmx_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let read_dir = fs::read_dir(dir)
        .with_context(|| format!("Không thể đọc thư mục model \"{}\"", dir.display()))?;
    let mut pmx_files: Vec<(String, PathBuf)> = read_dir
        .flatten()
        .filter_map(|item| {
            let path = item.path();
            if !path.is_file() {
                return None;
            }
            let is_pmx = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| AvatarSourceKind::from_extension(e) == Some(AvatarSourceKind::Pmx));
            if !is_pmx {
                return None;
            }
            let sort_key = item.file_name().to_string_lossy().to_ascii_lowercase();
            Some((sort_key, path))
        })
        .collect();
    pmx_files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(pmx_files.into_iter().map(|(_, path)| path).collect())
}

/// Classifies a filesystem path into a supported 3D avatar catalog entry (`.vrm`, `.pmx`,
/// or a model directory containing a single `.pmx` file).
pub fn classify_avatar_path(path: &Path) -> Result<AvatarEntry> {
    if !path.exists() {
        bail!("Không tìm thấy tệp avatar: {}", path.display());
    }

    if path.is_file() {
        if let Some(kind) = path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(AvatarSourceKind::from_extension)
        {
            let label = path_stem_or_fallback(path, "Avatar 3D");
            return Ok(AvatarEntry {
                label,
                path: path.to_path_buf(),
                kind,
            });
        }

        bail!(
            "Định dạng tệp chưa được hỗ trợ (chỉ hỗ trợ tệp .vrm hoặc .pmx): {}",
            path.display()
        );
    }

    if path.is_dir() {
        let pmx_files = scan_immediate_pmx_files(path)?;
        return match pmx_files.len() {
            0 => bail!(
                "Đường dẫn avatar phải là tệp .vrm/.pmx hợp lệ hoặc thư mục chứa tệp .pmx: {}",
                path.display()
            ),
            1 => {
                let pmx_path = pmx_files.into_iter().next().unwrap();
                let dir_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| path_stem_or_fallback(&pmx_path, "Avatar 3D"));
                Ok(AvatarEntry {
                    label: dir_name,
                    path: pmx_path,
                    kind: AvatarSourceKind::Pmx,
                })
            }
            _ => bail!(
                "Thư mục chứa nhiều tệp .pmx, vui lòng chỉ định rõ một tệp .pmx cụ thể: {}",
                path.display()
            ),
        };
    }

    bail!(
        "Đường dẫn avatar phải là tệp .vrm/.pmx hợp lệ hoặc thư mục chứa tệp .pmx: {}",
        path.display()
    );
}

#[derive(Debug, Clone, Default)]
pub struct AvatarCatalog {
    entries: Vec<AvatarEntry>,
}

impl AvatarCatalog {
    /// Ensures `dir` exists (creating it if missing) and scans immediate `.vrm`/`.pmx`
    /// files as well as `.pmx` model subdirectories (skipping `animations/`),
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
            if path.is_file() {
                let is_supported = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .and_then(AvatarSourceKind::from_extension)
                    .is_some();
                if is_supported && let Ok(entry) = classify_avatar_path(&path) {
                    discovered.push(entry);
                }
            } else if path.is_dir() {
                let Some(subdir_name) = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if subdir_name.eq_ignore_ascii_case(avatar_core::DEFAULT_ANIMATIONS_SUBDIR) {
                    continue;
                }

                let Ok(pmx_files) = scan_immediate_pmx_files(&path) else {
                    continue;
                };
                match pmx_files.len() {
                    0 => {}
                    1 => {
                        discovered.push(AvatarEntry {
                            label: subdir_name.to_string(),
                            path: pmx_files.into_iter().next().unwrap(),
                            kind: AvatarSourceKind::Pmx,
                        });
                    }
                    _ => {
                        for pmx_file in pmx_files {
                            let stem = path_stem_or_fallback(&pmx_file, "model");
                            discovered.push(AvatarEntry {
                                label: format!("{subdir_name}/{stem}"),
                                path: pmx_file,
                                kind: AvatarSourceKind::Pmx,
                            });
                        }
                    }
                }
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
            if let Some(entry) = self
                .entries
                .iter()
                .find(|e| e.label.eq_ignore_ascii_case(name))
                .or_else(|| self.entries.iter().find(|e| e.matches_query(name)))
            {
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
                "Chưa có model 3D (.vrm hoặc .pmx) nào trong thư mục \"{}\". Hãy thêm 1 tệp .vrm hoặc thư mục model .pmx vào đây nhé.",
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

    if lower.contains("chưa được hỗ trợ")
        || lower.contains("phải là tệp .vrm")
        || lower.contains("phải là tệp .pmx")
    {
        return format!(
            "Định dạng \"{label}\" chưa hỗ trợ. Hệ thống hỗ trợ tệp 3D VRM (.vrm) và PMX (.pmx)."
        );
    }

    if lower.contains("pmx") || lower.contains("mmd") {
        return format!(
            "Không thể tải model 3D PMX \"{label}\". Tệp có thể bị hỏng, sai định dạng PMX hoặc thiếu texture đi kèm."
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

    format!("Không thể tải model 3D \"{label}\". Bạn thử lại với tệp .vrm hoặc .pmx hợp lệ nhé.")
}

/// Formats an error message in Vietnamese when a 3D avatar is missing its mandatory `idle.vrma`.
pub fn format_missing_vrma_idle_error_vietnamese(animations_dir: &Path) -> String {
    format!(
        "Model 3D bắt buộc phải có tệp hoạt ảnh \"idle.vrma\" trong thư mục \"{}\". Hãy đặt ít nhất tệp idle.vrma (chuẩn VRM Animation 1.0) vào thư mục này rồi khởi động lại ứng dụng.",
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
    fn classify_avatar_path_handles_vrm_pmx_folders_and_rejects_invalid() {
        let tmp = TempDirGuard::new("classify");

        // Mixed-case .VRM file
        let vrm_path = tmp.path.join("MikaChan.VRM");
        fs::write(&vrm_path, build_minimal_vrm_bytes()).unwrap();
        let vrm_entry = classify_avatar_path(&vrm_path).unwrap();
        assert_eq!(vrm_entry.label, "MikaChan");
        assert_eq!(vrm_entry.path, vrm_path);
        assert_eq!(vrm_entry.kind, AvatarSourceKind::Vrm);

        // Mixed-case .PMX file
        let pmx_path = tmp.path.join("Kaito.PMX");
        fs::write(&pmx_path, b"PMX ").unwrap();
        let pmx_entry = classify_avatar_path(&pmx_path).unwrap();
        assert_eq!(pmx_entry.label, "Kaito");
        assert_eq!(pmx_entry.path, pmx_path);
        assert_eq!(pmx_entry.kind, AvatarSourceKind::Pmx);

        // Directory with 1 .pmx file -> label = dir name
        let single_pmx_dir = tmp.path.join("miku_folder");
        fs::create_dir_all(&single_pmx_dir).unwrap();
        let single_pmx_file = single_pmx_dir.join("model.pmx");
        fs::write(&single_pmx_file, b"PMX ").unwrap();
        let dir_entry = classify_avatar_path(&single_pmx_dir).unwrap();
        assert_eq!(dir_entry.label, "miku_folder");
        assert_eq!(dir_entry.path, single_pmx_file);
        assert_eq!(dir_entry.kind, AvatarSourceKind::Pmx);

        // Directory with >1 .pmx files -> Err (must specify exact file)
        let multi_pmx_dir = tmp.path.join("multi_pmx");
        fs::create_dir_all(&multi_pmx_dir).unwrap();
        fs::write(multi_pmx_dir.join("normal.pmx"), b"PMX ").unwrap();
        fs::write(multi_pmx_dir.join("winter.pmx"), b"PMX ").unwrap();
        assert!(classify_avatar_path(&multi_pmx_dir).is_err());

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

        // Reject empty or non-PMX directories
        let empty_dir = tmp.path.join("empty_folder");
        fs::create_dir_all(&empty_dir).unwrap();
        assert!(classify_avatar_path(&empty_dir).is_err());
        assert!(classify_avatar_path(&legacy_dir).is_err());
    }

    #[test]
    fn ensure_and_discover_discovers_vrm_and_pmx_while_skipping_animations_and_empty_dirs() {
        let tmp = TempDirGuard::new("discover");

        // Missing dir -> auto-created and returns 0 entries
        let missing_dir = tmp.path.join("nested/missing_avatars");
        assert!(!missing_dir.exists());
        let empty_catalog = AvatarCatalog::ensure_and_discover(&missing_dir).unwrap();
        assert!(missing_dir.is_dir());
        assert_eq!(empty_catalog.len(), 0);
        assert!(empty_catalog.is_empty());

        // Populated dir with .vrm, immediate .pmx, single-PMX subdir, multi-PMX subdir,
        // reserved animations/ dir (with a stray .pmx inside), and legacy empty/non-PMX dir.
        let models_dir = tmp.path.join("avatars");
        fs::create_dir_all(&models_dir).unwrap();
        fs::write(models_dir.join("Beta.vrm"), build_minimal_vrm_bytes()).unwrap();
        fs::write(models_dir.join("Alpha.vrm"), build_minimal_vrm_bytes()).unwrap();
        fs::write(models_dir.join("SoloPmx.pmx"), b"PMX ").unwrap();
        fs::write(models_dir.join("readme.txt"), "ignored").unwrap();

        let single_subdir = models_dir.join("rin");
        fs::create_dir_all(&single_subdir).unwrap();
        fs::write(single_subdir.join("Rin_Act2.PMX"), b"PMX ").unwrap();

        let multi_subdir = models_dir.join("miku");
        fs::create_dir_all(&multi_subdir).unwrap();
        fs::write(multi_subdir.join("winter.pmx"), b"PMX ").unwrap();
        fs::write(multi_subdir.join("normal.pmx"), b"PMX ").unwrap();

        // Reserved animations directory MUST be skipped even if a .pmx is inside
        let anim_dir = models_dir.join(avatar_core::DEFAULT_ANIMATIONS_SUBDIR);
        fs::create_dir_all(&anim_dir).unwrap();
        fs::write(anim_dir.join("stray.pmx"), b"PMX ").unwrap();

        // Legacy/empty directories are silently ignored
        let legacy_subdir = models_dir.join("ignored_subdir");
        fs::create_dir_all(&legacy_subdir).unwrap();
        fs::write(legacy_subdir.join("avatar.json"), "{}").unwrap();
        fs::create_dir_all(models_dir.join("empty_subdir")).unwrap();

        let catalog = AvatarCatalog::ensure_and_discover(&models_dir).unwrap();
        let labels_and_kinds: Vec<(&str, AvatarSourceKind)> = catalog
            .entries()
            .iter()
            .map(|e| (e.label.as_str(), e.kind))
            .collect();
        assert_eq!(
            labels_and_kinds,
            vec![
                ("Alpha", AvatarSourceKind::Vrm),
                ("Beta", AvatarSourceKind::Vrm),
                ("miku/normal", AvatarSourceKind::Pmx),
                ("miku/winter", AvatarSourceKind::Pmx),
                ("rin", AvatarSourceKind::Pmx),
                ("SoloPmx", AvatarSourceKind::Pmx),
            ]
        );
    }

    #[test]
    fn resolve_selected_entry_enforces_strict_selection_and_exact_label_precedence() {
        let tmp = TempDirGuard::new("resolve");
        let empty_dir = tmp.path.join("empty_avatars");
        let empty_catalog = AvatarCatalog::ensure_and_discover(&empty_dir).unwrap();

        // 0 models -> Err
        let err_empty = empty_catalog
            .resolve_selected_entry(None, &empty_dir)
            .unwrap_err();
        assert!(err_empty.contains("Chưa có model 3D (.vrm hoặc .pmx) nào"));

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

        // Exact label precedence: "a_other" has "miku.pmx", while folder "miku" has "model.pmx".
        // Querying "miku" must select the folder with label "miku" over "a_other/miku.pmx".
        let prec_dir = tmp.path.join("precedence");
        fs::create_dir_all(prec_dir.join("a_other")).unwrap();
        fs::write(prec_dir.join("a_other").join("miku.pmx"), b"PMX ").unwrap();
        fs::create_dir_all(prec_dir.join("miku")).unwrap();
        fs::write(prec_dir.join("miku").join("model.pmx"), b"PMX ").unwrap();

        let prec_catalog = AvatarCatalog::ensure_and_discover(&prec_dir).unwrap();
        let selected_miku = prec_catalog
            .resolve_selected_entry(Some("miku"), &prec_dir)
            .unwrap();
        assert_eq!(selected_miku.label, "miku");
        assert!(selected_miku.path.ends_with("model.pmx"));

        // Parent/file query with Windows backslashes works too
        let selected_other = prec_catalog
            .resolve_selected_entry(Some(r"a_other\miku.pmx"), &prec_dir)
            .unwrap();
        assert_eq!(selected_other.label, "a_other");

        let selected_other_stem = prec_catalog
            .resolve_selected_entry(Some("A_OTHER/MIKU"), &prec_dir)
            .unwrap();
        assert_eq!(selected_other_stem.label, "a_other");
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
    fn format_avatar_load_error_vietnamese_handles_vrm_pmx_and_unsupported() {
        let unsupported = anyhow::anyhow!(
            "Định dạng tệp chưa được hỗ trợ (chỉ hỗ trợ tệp .vrm hoặc .pmx)"
        );
        let msg_unsupported = format_avatar_load_error_vietnamese("ModelA", &unsupported);
        assert!(msg_unsupported.contains(".vrm"));
        assert!(msg_unsupported.contains(".pmx"));
        assert!(!msg_unsupported.contains("2D"));

        let pmx_err = anyhow::anyhow!("Invalid PMX magic header");
        let msg_pmx = format_avatar_load_error_vietnamese("Miku", &pmx_err);
        assert!(msg_pmx.contains("PMX"));
        assert!(msg_pmx.contains("Miku"));

        let vrm_err = anyhow::anyhow!("Broken glTF / VRM humanoid node");
        let msg_vrm = format_avatar_load_error_vietnamese("Aria", &vrm_err);
        assert!(msg_vrm.contains("VRM"));
        assert!(msg_vrm.contains("Aria"));

        let generic = anyhow::anyhow!("some generic error");
        let msg_generic = format_avatar_load_error_vietnamese("ModelB", &generic);
        assert!(msg_generic.contains(".vrm"));
        assert!(msg_generic.contains(".pmx"));
        assert!(!msg_generic.contains("2D"));
    }
}
