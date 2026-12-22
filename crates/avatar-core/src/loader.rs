use std::path::Path;

use anyhow::{Result, bail};

use crate::formats::pmx::{PmxLoader, PmxZipLoader};
use crate::formats::vrm::VrmLoader;
use crate::model::AvatarModel;

pub trait AvatarFormatLoader: Send + Sync {
    fn format_name(&self) -> &'static str;
    fn supported_extensions(&self) -> &'static [&'static str];
    fn can_load_path(&self, path: &Path) -> bool;
    fn load_from_path(&self, path: &Path) -> Result<AvatarModel>;
}

#[derive(Default)]
pub struct AvatarLoaderRegistry {
    loaders: Vec<Box<dyn AvatarFormatLoader>>,
}

impl AvatarLoaderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_default_loaders() -> Self {
        let mut reg = Self::new();
        reg.register(Box::new(VrmLoader));
        reg.register(Box::new(PmxLoader));
        reg.register(Box::new(PmxZipLoader));
        reg
    }

    pub fn register(&mut self, loader: Box<dyn AvatarFormatLoader>) {
        self.loaders.push(loader);
    }

    pub fn supported_extensions(&self) -> Vec<&'static str> {
        let mut exts = Vec::new();
        for loader in &self.loaders {
            for &ext in loader.supported_extensions() {
                if !exts.contains(&ext) {
                    exts.push(ext);
                }
            }
        }
        exts
    }

    pub fn find_loader(&self, path: &Path) -> Option<&dyn AvatarFormatLoader> {
        self.loaders
            .iter()
            .find(|loader| loader.can_load_path(path))
            .map(|loader| loader.as_ref())
    }

    pub fn can_load_path(&self, path: &Path) -> bool {
        self.find_loader(path).is_some()
    }

    pub fn format_name_for_path(&self, path: &Path) -> Option<&'static str> {
        self.find_loader(path).map(|l| l.format_name())
    }

    pub fn load_from_path(&self, path: &Path) -> Result<AvatarModel> {
        let Some(loader) = self.find_loader(path) else {
            bail!(
                "Định dạng tệp chưa được hỗ trợ ({}): {}",
                self.supported_extensions().join(", "),
                path.display()
            );
        };
        loader.load_from_path(path)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::model::AvatarFormat;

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
                "avatar_core_loader_test_{prefix}_{}_{}",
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
                    "meta": { "name": "RegistryTestVrm" },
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

    fn build_minimal_pmx_bytes() -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"PMX ");
        buf.extend_from_slice(&2.0f32.to_le_bytes());
        buf.push(8);
        buf.extend_from_slice(&[1, 0, 1, 1, 1, 1, 1, 1]);
        let push_str = |b: &mut Vec<u8>, s: &str| {
            b.extend_from_slice(&(s.len() as i32).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        };
        push_str(&mut buf, "テストPMX");
        push_str(&mut buf, "RegistryTestPmx");
        push_str(&mut buf, "");
        push_str(&mut buf, "");
        buf.extend_from_slice(&0i32.to_le_bytes()); // vertices
        buf.extend_from_slice(&0i32.to_le_bytes()); // indices
        buf.extend_from_slice(&0i32.to_le_bytes()); // textures
        buf.extend_from_slice(&0i32.to_le_bytes()); // materials
        buf.extend_from_slice(&0i32.to_le_bytes()); // bones
        buf.extend_from_slice(&0i32.to_le_bytes()); // morphs
        buf.extend_from_slice(&0i32.to_le_bytes()); // display frames
        buf.extend_from_slice(&0i32.to_le_bytes()); // rigid bodies
        buf.extend_from_slice(&0i32.to_le_bytes()); // joints
        buf
    }

    #[test]
    fn registry_dispatches_vrm_pmx_and_zip_and_rejects_unsupported_extensions() {
        use std::io::Write;
        use zip::ZipWriter;
        use zip::write::SimpleFileOptions;

        let registry = AvatarLoaderRegistry::with_default_loaders();
        assert_eq!(registry.supported_extensions(), vec!["vrm", "pmx", "zip"]);

        let vrm_loader = registry.find_loader(Path::new("character.VRM"));
        assert!(vrm_loader.is_some());
        assert_eq!(vrm_loader.unwrap().format_name(), "VRM");
        assert!(registry.can_load_path(Path::new("character.VRM")));
        assert_eq!(
            registry.format_name_for_path(Path::new("character.VRM")),
            Some("VRM")
        );

        let pmx_loader = registry.find_loader(Path::new("character.PMX"));
        assert!(pmx_loader.is_some());
        assert_eq!(pmx_loader.unwrap().format_name(), "PMX");
        assert!(registry.can_load_path(Path::new("character.PMX")));
        assert_eq!(
            registry.format_name_for_path(Path::new("character.PMX")),
            Some("PMX")
        );

        let zip_loader = registry.find_loader(Path::new("character.ZIP"));
        assert!(zip_loader.is_some());
        assert_eq!(zip_loader.unwrap().format_name(), "PMX (ZIP)");
        assert!(registry.can_load_path(Path::new("character.ZIP")));
        assert_eq!(
            registry.format_name_for_path(Path::new("character.ZIP")),
            Some("PMX (ZIP)")
        );

        assert!(registry.find_loader(Path::new("character.obj")).is_none());
        assert!(!registry.can_load_path(Path::new("character.obj")));
        assert_eq!(registry.format_name_for_path(Path::new("character.obj")), None);

        let tmp = TempDirGuard::new("dispatch");
        let vrm_path = tmp.path.join("test.vrm");
        fs::write(&vrm_path, build_minimal_vrm_bytes()).unwrap();

        let vrm_model = registry.load_from_path(&vrm_path).unwrap();
        assert_eq!(vrm_model.name, "RegistryTestVrm");
        assert_eq!(vrm_model.format, AvatarFormat::Vrm1);

        let pmx_path = tmp.path.join("test.pmx");
        fs::write(&pmx_path, build_minimal_pmx_bytes()).unwrap();

        let pmx_model = registry.load_from_path(&pmx_path).unwrap();
        assert_eq!(pmx_model.name, "RegistryTestPmx");
        assert_eq!(pmx_model.format, AvatarFormat::Pmx);

        let zip_path = tmp.path.join("test.zip");
        {
            let file = fs::File::create(&zip_path).unwrap();
            let mut writer = ZipWriter::new(file);
            writer
                .start_file("wrapped/model.pmx", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(&build_minimal_pmx_bytes()).unwrap();
            writer.finish().unwrap();
        }
        let zip_model = registry.load_from_path(&zip_path).unwrap();
        assert_eq!(zip_model.name, "RegistryTestPmx");
        assert_eq!(zip_model.format, AvatarFormat::Pmx);

        let unsupported_path = tmp.path.join("notes.txt");
        fs::write(&unsupported_path, "not an avatar").unwrap();
        let err = registry.load_from_path(&unsupported_path).unwrap_err();
        assert!(err.to_string().contains("vrm"));
        assert!(err.to_string().contains("pmx"));
        assert!(err.to_string().contains("zip"));
    }
}
