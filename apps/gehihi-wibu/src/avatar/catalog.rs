use std::collections::HashMap;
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
    PmxDir,
    PmxZip,
}

impl AvatarSourceKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Vrm => "VRM",
            Self::PmxDir => "PMX",
            Self::PmxZip => "PMX (ZIP)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarEntry {
    pub label: String,
    pub path: PathBuf,
    pub kind: AvatarSourceKind,
    /// Relative `.pmx` path inside the `.zip` archive when `kind == AvatarSourceKind::PmxZip`.
    pub inner_path: Option<String>,
}

fn has_ascii_extension(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn strip_pmx_suffix(inner_path: &str) -> &str {
    let bytes = inner_path.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".pmx") {
        &inner_path[..inner_path.len() - 4]
    } else {
        inner_path
    }
}

impl AvatarEntry {
    /// Returns `true` if `query` matches this entry's label or unambiguous source identifiers
    /// (file/folder/ZIP names and variant paths) ASCII case-insensitively.
    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().replace('\\', "/");
        if q.is_empty() {
            return false;
        }
        if self.label.eq_ignore_ascii_case(&q) {
            return true;
        }

        match self.kind {
            AvatarSourceKind::Vrm | AvatarSourceKind::PmxDir => {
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
            AvatarSourceKind::PmxZip => {
                let zip_name = self.path.file_name().and_then(|n| n.to_str());
                let zip_stem = self.path.file_stem().and_then(|s| s.to_str());
                let is_single_variant = !self.label.contains('/');

                if is_single_variant {
                    if zip_name.is_some_and(|n| n.eq_ignore_ascii_case(&q))
                        || zip_stem.is_some_and(|s| s.eq_ignore_ascii_case(&q))
                    {
                        return true;
                    }
                    if let Some(inner) = self.inner_path.as_deref() {
                        if inner.eq_ignore_ascii_case(&q) {
                            return true;
                        }
                        let inner_path = Path::new(inner);
                        if inner_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.eq_ignore_ascii_case(&q))
                            || inner_path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .is_some_and(|s| s.eq_ignore_ascii_case(&q))
                        {
                            return true;
                        }
                        if let Some(stem) = zip_stem
                            && format!("{stem}/{inner}").eq_ignore_ascii_case(&q)
                        {
                            return true;
                        }
                        if let Some(name) = zip_name
                            && format!("{name}/{inner}").eq_ignore_ascii_case(&q)
                        {
                            return true;
                        }
                    }
                } else if let Some(inner) = self.inner_path.as_deref() {
                    if inner.eq_ignore_ascii_case(&q) {
                        return true;
                    }
                    let inner_stem = strip_pmx_suffix(inner);
                    if let Some(stem) = zip_stem
                        && (format!("{stem}/{inner}").eq_ignore_ascii_case(&q)
                            || format!("{stem}/{inner_stem}").eq_ignore_ascii_case(&q))
                    {
                        return true;
                    }
                    if let Some(name) = zip_name {
                        if format!("{name}/{inner}").eq_ignore_ascii_case(&q)
                            || format!("{name}/{inner_stem}").eq_ignore_ascii_case(&q)
                        {
                            return true;
                        }
                        if let Some((_, variant)) = self.label.split_once('/')
                            && format!("{name}/{variant}").eq_ignore_ascii_case(&q)
                        {
                            return true;
                        }
                    }
                }

                false
            }
        }
    }

    /// Compares two entries by source identity, canonicalizing paths when possible and
    /// preserving distinct `.pmx` variants inside the same `.zip` archive.
    pub fn is_same_source(&self, other: &Self) -> bool {
        paths_match(&self.path, &other.path) && self.inner_path == other.inner_path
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
            let is_pmx = has_ascii_extension(&path, "pmx");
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

/// Classifies a filesystem path into a supported 3D avatar catalog entry (`.vrm`, a `.zip`
/// containing a single PMX model, or a model directory containing a single `.pmx` file).
pub fn classify_avatar_path(path: &Path) -> Result<AvatarEntry> {
    if !path.exists() {
        bail!("Không tìm thấy tệp avatar: {}", path.display());
    }

    if path.is_file() {
        if has_ascii_extension(path, "vrm") {
            let label = path_stem_or_fallback(path, "Avatar 3D");
            return Ok(AvatarEntry {
                label,
                path: path.to_path_buf(),
                kind: AvatarSourceKind::Vrm,
                inner_path: None,
            });
        }

        if has_ascii_extension(path, "zip") {
            let pmx_entries = avatar_core::inspect_pmx_zip_entries(path)?;
            return match pmx_entries.len() {
                0 => bail!("Gói ZIP không chứa tệp .pmx hợp lệ: {}", path.display()),
                1 => {
                    let entry = pmx_entries.into_iter().next().unwrap();
                    let label = path_stem_or_fallback(path, "Avatar 3D");
                    Ok(AvatarEntry {
                        label,
                        path: path.to_path_buf(),
                        kind: AvatarSourceKind::PmxZip,
                        inner_path: Some(entry.inner_path),
                    })
                }
                _ => bail!(
                    "Gói ZIP chứa nhiều tệp .pmx, vui lòng chỉ định rõ một biến thể qua GEHIHI_AVATAR_MODEL trong thư mục avatars: {}",
                    path.display()
                ),
            };
        }

        if has_ascii_extension(path, "pmx") {
            bail!(
                "Không hỗ trợ tệp .pmx rời (không đi kèm texture). Hãy đặt tệp .pmx cùng thư mục texture vào một thư mục con hoặc đóng gói thành tệp .zip: {}",
                path.display()
            );
        }

        bail!(
            "Định dạng tệp chưa được hỗ trợ (chỉ hỗ trợ tệp .vrm, tệp .zip chứa PMX hoặc thư mục model PMX): {}",
            path.display()
        );
    }

    if path.is_dir() {
        let pmx_files = scan_immediate_pmx_files(path)?;
        return match pmx_files.len() {
            0 => bail!(
                "Thư mục avatar không chứa tệp .pmx hợp lệ: {}",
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
                    kind: AvatarSourceKind::PmxDir,
                    inner_path: None,
                })
            }
            _ => bail!(
                "Thư mục chứa nhiều tệp .pmx, vui lòng chỉ định rõ một biến thể qua GEHIHI_AVATAR_MODEL trong thư mục avatars: {}",
                path.display()
            ),
        };
    }

    bail!(
        "Định dạng tệp chưa được hỗ trợ (chỉ hỗ trợ tệp .vrm, tệp .zip chứa PMX hoặc thư mục model PMX): {}",
        path.display()
    );
}

#[derive(Debug, Clone, Default)]
pub struct AvatarCatalog {
    entries: Vec<AvatarEntry>,
}

impl AvatarCatalog {
    /// Ensures `dir` exists (creating it if missing) and scans `.vrm` files, PMX `.zip`
    /// archives, and PMX model subdirectories (skipping `animations/` and loose `.pmx` files),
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
                if has_ascii_extension(&path, "vrm") {
                    if let Ok(entry) = classify_avatar_path(&path) {
                        discovered.push(entry);
                    }
                } else if has_ascii_extension(&path, "zip") {
                    match avatar_core::inspect_pmx_zip_entries(&path) {
                        Err(err) => {
                            tracing::warn!(
                                path = %path.display(),
                                error = %err,
                                "Skipping unreadable or invalid ZIP file in avatar directory"
                            );
                        }
                        Ok(pmx_entries) => match pmx_entries.len() {
                            0 => {}
                            1 => {
                                let pmx = pmx_entries.into_iter().next().unwrap();
                                let zip_stem = path_stem_or_fallback(&path, "Avatar 3D");
                                discovered.push(AvatarEntry {
                                    label: zip_stem,
                                    path,
                                    kind: AvatarSourceKind::PmxZip,
                                    inner_path: Some(pmx.inner_path),
                                });
                            }
                            _ => {
                                let zip_stem = path_stem_or_fallback(&path, "Avatar 3D");
                                let mut stem_counts: HashMap<String, usize> = HashMap::new();
                                for pmx in &pmx_entries {
                                    *stem_counts.entry(pmx.stem.to_lowercase()).or_insert(0) += 1;
                                }
                                for pmx in pmx_entries {
                                    let is_dup_stem = stem_counts
                                        .get(&pmx.stem.to_lowercase())
                                        .copied()
                                        .unwrap_or(0)
                                        > 1;
                                    let variant_label = if is_dup_stem {
                                        strip_pmx_suffix(&pmx.inner_path)
                                    } else {
                                        pmx.stem.as_str()
                                    };
                                    discovered.push(AvatarEntry {
                                        label: format!("{zip_stem}/{variant_label}"),
                                        path: path.clone(),
                                        kind: AvatarSourceKind::PmxZip,
                                        inner_path: Some(pmx.inner_path),
                                    });
                                }
                            }
                        },
                    }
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
                            kind: AvatarSourceKind::PmxDir,
                            inner_path: None,
                        });
                    }
                    _ => {
                        for pmx_file in pmx_files {
                            let stem = path_stem_or_fallback(&pmx_file, "model");
                            discovered.push(AvatarEntry {
                                label: format!("{subdir_name}/{stem}"),
                                path: pmx_file,
                                kind: AvatarSourceKind::PmxDir,
                                inner_path: None,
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
                "Chưa có model 3D (.vrm, thư mục PMX hoặc tệp .zip chứa PMX) nào trong thư mục \"{}\". Hãy thêm 1 tệp .vrm, thư mục model PMX hoặc gói .zip chứa PMX vào đây nhé.",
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

fn entry_sort_path(entry: &AvatarEntry) -> (String, String) {
    (
        entry.path.to_string_lossy().to_ascii_lowercase(),
        entry.inner_path.as_deref().unwrap_or("").to_ascii_lowercase(),
    )
}

/// Loads the 3D avatar model for a catalog entry.
pub fn load_avatar_entry(entry: &AvatarEntry) -> Result<Arc<AvatarModel>> {
    match entry.kind {
        AvatarSourceKind::Vrm | AvatarSourceKind::PmxDir => {
            AvatarLoaderRegistry::with_default_loaders()
                .load_from_path(&entry.path)
                .map(Arc::new)
        }
        AvatarSourceKind::PmxZip => {
            avatar_core::load_pmx_from_zip(&entry.path, entry.inner_path.as_deref()).map(Arc::new)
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

    if lower.contains("chưa được hỗ trợ")
        || lower.contains(".pmx rời")
        || lower.contains("không hỗ trợ tệp .pmx")
        || lower.contains("phải là tệp .vrm")
    {
        return format!(
            "Định dạng \"{label}\" chưa hỗ trợ. Hệ thống chỉ hỗ trợ tệp .vrm, thư mục model PMX hoặc gói .zip chứa PMX (không hỗ trợ tệp .pmx rời)."
        );
    }

    if lower.contains("zip") || lower.contains("pmx") || lower.contains("mmd") {
        return format!(
            "Không thể tải model 3D PMX / ZIP \"{label}\". Tệp có thể bị hỏng, sai định dạng PMX/ZIP hoặc thiếu texture đi kèm."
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

    format!(
        "Không thể tải model 3D \"{label}\". Bạn thử lại với tệp .vrm, thư mục model PMX hoặc gói .zip chứa PMX hợp lệ nhé."
    )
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

    fn encode_png_rgba(rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba(rgba));
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    fn build_minimal_pmx_bytes(name: &str, texture_paths: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"PMX ");
        buf.extend_from_slice(&2.0f32.to_le_bytes());
        buf.push(8);
        buf.extend_from_slice(&[1, 0, 1, 1, 1, 1, 1, 1]);

        let push_str = |b: &mut Vec<u8>, s: &str| {
            b.extend_from_slice(&(s.len() as i32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        };

        push_str(&mut buf, name);
        push_str(&mut buf, name);
        push_str(&mut buf, "");
        push_str(&mut buf, "");

        // 3 vertices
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
            buf.extend_from_slice(&1.0f32.to_le_bytes());
        }

        // 3 indices
        buf.extend_from_slice(&3i32.to_le_bytes());
        buf.extend_from_slice(&[0u8, 1, 2]);

        // Textures
        buf.extend_from_slice(&(texture_paths.len() as i32).to_le_bytes());
        for tex in texture_paths {
            push_str(&mut buf, tex);
        }

        // 1 Material
        buf.extend_from_slice(&1i32.to_le_bytes());
        push_str(&mut buf, "Mat0");
        push_str(&mut buf, "Mat0");
        for f in [1.0f32, 1.0, 1.0, 1.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        for f in [0.0f32, 0.0, 0.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        buf.extend_from_slice(&1.0f32.to_le_bytes());
        for f in [0.5f32, 0.5, 0.5] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        buf.push(0);
        for f in [0.0f32, 0.0, 0.0, 1.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        buf.extend_from_slice(&1.0f32.to_le_bytes());
        buf.push(if texture_paths.is_empty() { 255 } else { 0 });
        buf.push(255);
        buf.push(0);
        buf.push(1);
        buf.push(0);
        push_str(&mut buf, "");
        buf.extend_from_slice(&3i32.to_le_bytes());

        // 1 Bone
        buf.extend_from_slice(&1i32.to_le_bytes());
        push_str(&mut buf, "腰");
        push_str(&mut buf, "hips");
        for f in [0.0f32, 1.0, 0.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }
        buf.push(255);
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        for f in [0.0f32, 1.0, 0.0] {
            buf.extend_from_slice(&f.to_le_bytes());
        }

        // morphs, display frames, rigid bodies, joints = 0
        for _ in 0..4 {
            buf.extend_from_slice(&0i32.to_le_bytes());
        }

        buf
    }

    fn write_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn classify_avatar_path_handles_vrm_pmx_folders_zips_and_rejects_loose_pmx_and_invalid() {
        let tmp = TempDirGuard::new("classify");

        // Mixed-case .VRM file
        let vrm_path = tmp.path.join("MikaChan.VRM");
        fs::write(&vrm_path, build_minimal_vrm_bytes()).unwrap();
        let vrm_entry = classify_avatar_path(&vrm_path).unwrap();
        assert_eq!(vrm_entry.label, "MikaChan");
        assert_eq!(vrm_entry.path, vrm_path);
        assert_eq!(vrm_entry.kind, AvatarSourceKind::Vrm);
        assert_eq!(vrm_entry.inner_path, None);

        // Mixed-case loose .PMX file MUST BE REJECTED
        let pmx_path = tmp.path.join("Kaito.PMX");
        fs::write(&pmx_path, b"PMX ").unwrap();
        let pmx_err = classify_avatar_path(&pmx_path).unwrap_err();
        assert!(
            pmx_err.to_string().contains(".pmx rời"),
            "unexpected loose pmx error: {pmx_err}"
        );

        // Single-PMX .ZIP archive (mixed-case .ZIP + wrapped folder + __MACOSX junk)
        let single_zip_path = tmp.path.join("WrappedMiku.ZIP");
        fs::write(
            &single_zip_path,
            write_zip_bytes(&[
                ("Tda Miku/miku.pmx", b"PMX "),
                ("__MACOSX/Tda Miku/._miku.pmx", b"junk"),
            ]),
        )
        .unwrap();
        let zip_entry = classify_avatar_path(&single_zip_path).unwrap();
        assert_eq!(zip_entry.label, "WrappedMiku");
        assert_eq!(zip_entry.path, single_zip_path);
        assert_eq!(zip_entry.kind, AvatarSourceKind::PmxZip);
        assert_eq!(zip_entry.inner_path.as_deref(), Some("Tda Miku/miku.pmx"));

        // Multi-PMX .ZIP archive -> Err
        let multi_zip_path = tmp.path.join("MultiPack.zip");
        fs::write(
            &multi_zip_path,
            write_zip_bytes(&[("normal.pmx", b"PMX "), ("winter.pmx", b"PMX ")]),
        )
        .unwrap();
        let multi_zip_err = classify_avatar_path(&multi_zip_path).unwrap_err();
        assert!(multi_zip_err.to_string().contains("nhiều tệp .pmx"));

        // Empty .ZIP (0 .pmx entries) -> Err
        let empty_zip_path = tmp.path.join("Empty.zip");
        fs::write(&empty_zip_path, write_zip_bytes(&[("readme.txt", b"hi")])).unwrap();
        let empty_zip_err = classify_avatar_path(&empty_zip_path).unwrap_err();
        assert!(empty_zip_err.to_string().contains("không chứa tệp .pmx"));

        // Directory with 1 .pmx file -> label = dir name, kind = PmxDir
        let single_pmx_dir = tmp.path.join("miku_folder");
        fs::create_dir_all(&single_pmx_dir).unwrap();
        let single_pmx_file = single_pmx_dir.join("model.pmx");
        fs::write(&single_pmx_file, b"PMX ").unwrap();
        let dir_entry = classify_avatar_path(&single_pmx_dir).unwrap();
        assert_eq!(dir_entry.label, "miku_folder");
        assert_eq!(dir_entry.path, single_pmx_file);
        assert_eq!(dir_entry.kind, AvatarSourceKind::PmxDir);
        assert_eq!(dir_entry.inner_path, None);

        // Directory with >1 .pmx files -> Err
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
    fn ensure_and_discover_discovers_vrm_pmx_dirs_and_zips_while_ignoring_loose_pmx_and_junk() {
        let tmp = TempDirGuard::new("discover");

        // Missing dir -> auto-created and returns 0 entries
        let missing_dir = tmp.path.join("nested/missing_avatars");
        assert!(!missing_dir.exists());
        let empty_catalog = AvatarCatalog::ensure_and_discover(&missing_dir).unwrap();
        assert!(missing_dir.is_dir());
        assert_eq!(empty_catalog.len(), 0);
        assert!(empty_catalog.is_empty());

        let models_dir = tmp.path.join("avatars");
        fs::create_dir_all(&models_dir).unwrap();
        fs::write(models_dir.join("Beta.vrm"), build_minimal_vrm_bytes()).unwrap();
        fs::write(models_dir.join("Alpha.vrm"), build_minimal_vrm_bytes()).unwrap();
        // Loose .pmx directly inside avatars/ MUST be ignored
        fs::write(models_dir.join("SoloPmx.pmx"), b"PMX ").unwrap();
        fs::write(models_dir.join("readme.txt"), "ignored").unwrap();

        // Single-PMX subdir
        let single_subdir = models_dir.join("rin");
        fs::create_dir_all(&single_subdir).unwrap();
        fs::write(single_subdir.join("Rin_Act2.PMX"), b"PMX ").unwrap();

        // Multi-PMX subdir
        let multi_subdir = models_dir.join("miku");
        fs::create_dir_all(&multi_subdir).unwrap();
        fs::write(multi_subdir.join("winter.pmx"), b"PMX ").unwrap();
        fs::write(multi_subdir.join("normal.pmx"), b"PMX ").unwrap();

        // Single-PMX .zip
        fs::write(
            models_dir.join("luka.zip"),
            write_zip_bytes(&[("Luka/luka.pmx", b"PMX ")]),
        )
        .unwrap();

        // Multi-PMX .zip with unique stems
        fs::write(
            models_dir.join("pack.zip"),
            write_zip_bytes(&[("sub/winter.pmx", b"PMX "), ("sub/normal.pmx", b"PMX ")]),
        )
        .unwrap();

        // Multi-PMX .zip with duplicate stems across subfolders
        fs::write(
            models_dir.join("dup_pack.zip"),
            write_zip_bytes(&[
                ("winter/model.pmx", b"PMX "),
                ("normal/model.pmx", b"PMX "),
            ]),
        )
        .unwrap();

        // Unrelated .zip (0 .pmx) and corrupted .zip MUST be ignored without aborting
        fs::write(
            models_dir.join("unrelated.zip"),
            write_zip_bytes(&[("notes.txt", b"not a model")]),
        )
        .unwrap();
        fs::write(models_dir.join("corrupted.zip"), b"not a valid zip").unwrap();

        // Reserved animations directory MUST be skipped even if .pmx or .zip is inside
        let anim_dir = models_dir.join(avatar_core::DEFAULT_ANIMATIONS_SUBDIR);
        fs::create_dir_all(&anim_dir).unwrap();
        fs::write(anim_dir.join("stray.pmx"), b"PMX ").unwrap();
        fs::write(
            anim_dir.join("stray.zip"),
            write_zip_bytes(&[("stray.pmx", b"PMX ")]),
        )
        .unwrap();

        // Legacy/empty directories are silently ignored
        let legacy_subdir = models_dir.join("ignored_subdir");
        fs::create_dir_all(&legacy_subdir).unwrap();
        fs::write(legacy_subdir.join("avatar.json"), "{}").unwrap();
        fs::create_dir_all(models_dir.join("empty_subdir")).unwrap();

        let catalog = AvatarCatalog::ensure_and_discover(&models_dir).unwrap();
        let summary: Vec<(&str, AvatarSourceKind, Option<&str>)> = catalog
            .entries()
            .iter()
            .map(|e| (e.label.as_str(), e.kind, e.inner_path.as_deref()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Alpha", AvatarSourceKind::Vrm, None),
                ("Beta", AvatarSourceKind::Vrm, None),
                (
                    "dup_pack/normal/model",
                    AvatarSourceKind::PmxZip,
                    Some("normal/model.pmx")
                ),
                (
                    "dup_pack/winter/model",
                    AvatarSourceKind::PmxZip,
                    Some("winter/model.pmx")
                ),
                ("luka", AvatarSourceKind::PmxZip, Some("Luka/luka.pmx")),
                ("miku/normal", AvatarSourceKind::PmxDir, None),
                ("miku/winter", AvatarSourceKind::PmxDir, None),
                (
                    "pack/normal",
                    AvatarSourceKind::PmxZip,
                    Some("sub/normal.pmx")
                ),
                (
                    "pack/winter",
                    AvatarSourceKind::PmxZip,
                    Some("sub/winter.pmx")
                ),
                ("rin", AvatarSourceKind::PmxDir, None),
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
        assert!(err_empty.contains(".vrm"));
        assert!(err_empty.contains("PMX"));
        assert!(err_empty.contains(".zip"));

        // 1 model (.zip) + None -> Ok (auto-selected)
        let one_zip_dir = tmp.path.join("one_zip_avatar");
        fs::create_dir_all(&one_zip_dir).unwrap();
        fs::write(
            one_zip_dir.join("Miku.zip"),
            write_zip_bytes(&[("Tda Miku/miku_v4.pmx", b"PMX ")]),
        )
        .unwrap();
        let one_zip_catalog = AvatarCatalog::ensure_and_discover(&one_zip_dir).unwrap();
        let auto_zip = one_zip_catalog
            .resolve_selected_entry(None, &one_zip_dir)
            .unwrap();
        assert_eq!(auto_zip.label, "Miku");
        assert_eq!(auto_zip.kind, AvatarSourceKind::PmxZip);
        assert_eq!(
            one_zip_catalog
                .resolve_selected_entry(Some("miku.zip"), &one_zip_dir)
                .unwrap()
                .label,
            "Miku"
        );
        assert_eq!(
            one_zip_catalog
                .resolve_selected_entry(Some("miku_v4"), &one_zip_dir)
                .unwrap()
                .label,
            "Miku"
        );
        assert_eq!(
            one_zip_catalog
                .resolve_selected_entry(Some(r"Miku\Tda Miku\miku_v4.pmx"), &one_zip_dir)
                .unwrap()
                .label,
            "Miku"
        );

        // 1 model (.vrm) + matching query + missing query
        let one_dir = tmp.path.join("one_avatar");
        fs::create_dir_all(&one_dir).unwrap();
        fs::write(one_dir.join("Aria.vrm"), build_minimal_vrm_bytes()).unwrap();
        let one_catalog = AvatarCatalog::ensure_and_discover(&one_dir).unwrap();
        let auto_selected = one_catalog.resolve_selected_entry(None, &one_dir).unwrap();
        assert_eq!(auto_selected.label, "Aria");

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

        // Exact label precedence and multi-PMX ZIP ambiguity protection
        let prec_dir = tmp.path.join("precedence");
        fs::create_dir_all(prec_dir.join("a_other")).unwrap();
        fs::write(prec_dir.join("a_other").join("miku.pmx"), b"PMX ").unwrap();
        fs::write(
            prec_dir.join("miku.zip"),
            write_zip_bytes(&[("model.pmx", b"PMX ")]),
        )
        .unwrap();
        fs::write(
            prec_dir.join("pack.zip"),
            write_zip_bytes(&[("sub/normal.pmx", b"PMX "), ("sub/winter.pmx", b"PMX ")]),
        )
        .unwrap();

        let prec_catalog = AvatarCatalog::ensure_and_discover(&prec_dir).unwrap();
        let selected_miku = prec_catalog
            .resolve_selected_entry(Some("miku"), &prec_dir)
            .unwrap();
        assert_eq!(selected_miku.label, "miku");
        assert_eq!(selected_miku.kind, AvatarSourceKind::PmxZip);

        // Parent/file query with Windows backslashes works for PMXDir
        let selected_other = prec_catalog
            .resolve_selected_entry(Some(r"a_other\miku.pmx"), &prec_dir)
            .unwrap();
        assert_eq!(selected_other.label, "a_other");

        let selected_other_stem = prec_catalog
            .resolve_selected_entry(Some("A_OTHER/MIKU"), &prec_dir)
            .unwrap();
        assert_eq!(selected_other_stem.label, "a_other");

        // Multi-variant ZIP must NOT match bare "pack" or "pack.zip", only explicit variants
        assert!(prec_catalog.resolve_selected_entry(Some("pack"), &prec_dir).is_err());
        assert!(
            prec_catalog
                .resolve_selected_entry(Some("pack.zip"), &prec_dir)
                .is_err()
        );
        let selected_winter = prec_catalog
            .resolve_selected_entry(Some("pack/winter"), &prec_dir)
            .unwrap();
        assert_eq!(selected_winter.label, "pack/winter");
        assert_eq!(
            selected_winter.inner_path.as_deref(),
            Some("sub/winter.pmx")
        );
        assert_eq!(
            prec_catalog
                .resolve_selected_entry(Some("pack.zip/sub/normal"), &prec_dir)
                .unwrap()
                .label,
            "pack/normal"
        );
    }

    #[test]
    fn load_avatar_entry_loads_vrm_pmx_dir_single_zip_and_multi_zip_variant() {
        let tmp = TempDirGuard::new("load");
        let face_png = encode_png_rgba([200, 180, 170, 255]);

        // 1. VRM
        let vrm_path = tmp.path.join("mini.vrm");
        fs::write(&vrm_path, build_minimal_vrm_bytes()).unwrap();
        let vrm_entry = classify_avatar_path(&vrm_path).unwrap();
        let vrm_model = load_avatar_entry(&vrm_entry).unwrap();
        assert_eq!(vrm_model.name, "CatalogTestVrm");

        // 2. PMX folder with texture
        let pmx_dir = tmp.path.join("avatars/miku_dir");
        fs::create_dir_all(pmx_dir.join("tex")).unwrap();
        fs::write(pmx_dir.join("tex/face.png"), &face_png).unwrap();
        fs::write(
            pmx_dir.join("miku.pmx"),
            build_minimal_pmx_bytes("FolderMiku", &["tex/face.png"]),
        )
        .unwrap();
        let dir_entry = classify_avatar_path(&pmx_dir).unwrap();
        let dir_model = load_avatar_entry(&dir_entry).unwrap();
        assert_eq!(dir_model.format, avatar_core::AvatarFormat::Pmx);
        assert_eq!(dir_model.name, "FolderMiku");
        assert_eq!(dir_model.textures.len(), 1);

        // 3. Single-PMX ZIP with texture
        let single_zip = tmp.path.join("avatars/rin.zip");
        fs::write(
            &single_zip,
            write_zip_bytes(&[
                (
                    "RinPack/rin.pmx",
                    &build_minimal_pmx_bytes("ZipRin", &["tex/face.png"]),
                ),
                ("RinPack/tex/face.png", &face_png),
            ]),
        )
        .unwrap();
        let zip_entry = classify_avatar_path(&single_zip).unwrap();
        let zip_model = load_avatar_entry(&zip_entry).unwrap();
        assert_eq!(zip_model.format, avatar_core::AvatarFormat::Pmx);
        assert_eq!(zip_model.name, "ZipRin");
        assert_eq!(zip_model.textures.len(), 1);

        // 4. Multi-PMX ZIP explicit variant with texture
        let multi_zip = tmp.path.join("avatars/pack.zip");
        fs::write(
            &multi_zip,
            write_zip_bytes(&[
                (
                    "normal/model.pmx",
                    &build_minimal_pmx_bytes("PackNormal", &["../tex/face.png"]),
                ),
                (
                    "winter/model.pmx",
                    &build_minimal_pmx_bytes("PackWinter", &["../tex/face.png"]),
                ),
                ("tex/face.png", &face_png),
            ]),
        )
        .unwrap();
        let catalog = AvatarCatalog::ensure_and_discover(&tmp.path.join("avatars")).unwrap();
        let winter_entry = catalog
            .resolve_selected_entry(Some("pack/winter/model"), &tmp.path.join("avatars"))
            .unwrap();
        let winter_model = load_avatar_entry(winter_entry).unwrap();
        assert_eq!(winter_model.format, avatar_core::AvatarFormat::Pmx);
        assert_eq!(winter_model.name, "PackWinter");
        assert_eq!(winter_model.textures.len(), 1);
    }

    #[test]
    fn format_avatar_load_error_vietnamese_handles_vrm_pmx_zip_loose_pmx_and_unsupported() {
        let loose_pmx = anyhow::anyhow!(
            "Không hỗ trợ tệp .pmx rời (không đi kèm texture). Hãy đặt tệp .pmx cùng thư mục texture vào một thư mục con hoặc đóng gói thành tệp .zip: Solo.pmx"
        );
        let msg_loose = format_avatar_load_error_vietnamese("Solo", &loose_pmx);
        assert!(msg_loose.contains(".vrm"));
        assert!(msg_loose.contains(".zip"));
        assert!(msg_loose.contains(".pmx rời"));

        let unsupported = anyhow::anyhow!(
            "Định dạng tệp chưa được hỗ trợ (chỉ hỗ trợ tệp .vrm, tệp .zip chứa PMX hoặc thư mục model PMX)"
        );
        let msg_unsupported = format_avatar_load_error_vietnamese("ModelA", &unsupported);
        assert!(msg_unsupported.contains(".vrm"));
        assert!(msg_unsupported.contains(".zip"));
        assert!(msg_unsupported.contains("PMX"));

        let zip_err = anyhow::anyhow!("Tệp ZIP không hợp lệ hoặc bị hỏng");
        let msg_zip = format_avatar_load_error_vietnamese("MikuZip", &zip_err);
        assert!(msg_zip.contains("PMX"));
        assert!(msg_zip.contains("ZIP"));
        assert!(msg_zip.contains("MikuZip"));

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
        assert!(msg_generic.contains("PMX"));
        assert!(msg_generic.contains(".zip"));
    }
}
