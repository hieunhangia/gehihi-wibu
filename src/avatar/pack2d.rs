use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::avatar::state::{AvatarEmotion, AvatarPose};

static NEXT_PACK_ID: AtomicU64 = AtomicU64::new(1);

const DEFAULT_CANVAS_SIZE: f32 = 512.0;
const MIN_VOWEL_WEIGHT: f32 = 0.05;

fn default_anchor() -> [f32; 2] {
    [0.5, 0.5]
}

fn default_scale() -> f32 {
    1.0
}

fn default_manifest_version() -> u32 {
    1
}

fn default_canvas_size() -> f32 {
    DEFAULT_CANVAS_SIZE
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer2DRole {
    Background,
    BackHair,
    Body,
    Head,
    EyeWhite,
    Pupil,
    Eyelid,
    Eyebrow,
    Mouth,
    FrontHair,
    Accessory,
    HandWave,
    Effect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouthShape2D {
    Closed,
    Aa,
    Ih,
    Ou,
    Ee,
    Oh,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlinkState2D {
    Open,
    Half,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer2DSpec {
    pub id: String,
    pub file: String,
    #[serde(default)]
    pub z_index: i32,
    pub role: Layer2DRole,
    #[serde(default = "default_anchor")]
    pub anchor: [f32; 2],
    #[serde(default)]
    pub offset: [f32; 2],
    #[serde(default = "default_scale")]
    pub scale: f32,
    #[serde(default)]
    pub eye_range: Option<[f32; 2]>,
    #[serde(default)]
    pub sway_factor: f32,
    #[serde(default)]
    pub emotion_filter: Option<Vec<AvatarEmotion>>,
    #[serde(default)]
    pub mouth_shape: Option<MouthShape2D>,
    #[serde(default)]
    pub blink_state: Option<BlinkState2D>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvatarPack2DManifest {
    #[serde(default = "default_manifest_version")]
    pub version: u32,
    pub name: String,
    #[serde(default = "default_canvas_size")]
    pub canvas_width: f32,
    #[serde(default = "default_canvas_size")]
    pub canvas_height: f32,
    pub layers: Vec<Layer2DSpec>,
}

/// Validates that `rel` is a safe relative path within the pack directory.
///
/// Rejects empty paths, absolute paths, Windows drive/UNC prefixes, and `..` parent traversal.
pub fn validate_relative_asset_path(rel: &str) -> Result<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        bail!("Asset path cannot be empty");
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        bail!("Asset path '{rel}' must be relative");
    }
    // Reject Windows drive letters (e.g. C:\foo) even when running on Unix.
    if trimmed.as_bytes().get(1) == Some(&b':') && trimmed.as_bytes()[0].is_ascii_alphabetic() {
        bail!("Asset path '{rel}' cannot contain a drive prefix");
    }

    let path = Path::new(trimmed);
    if path.is_absolute() {
        bail!("Asset path '{rel}' must be relative");
    }

    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                bail!("Asset path '{rel}' cannot contain parent traversal ('..')");
            }
            Component::RootDir | Component::Prefix(_) => {
                bail!("Asset path '{rel}' must be relative");
            }
        }
    }

    if clean.as_os_str().is_empty() {
        bail!("Asset path '{rel}' resolved to an empty path");
    }

    Ok(clean)
}

/// Parses and validates an `avatar.json` 2D pack manifest.
pub fn parse_manifest_json(json_str: &str) -> Result<AvatarPack2DManifest> {
    let manifest: AvatarPack2DManifest =
        serde_json::from_str(json_str).context("Failed to parse 2D avatar manifest JSON")?;

    if manifest.version == 0 || manifest.version > 1 {
        bail!("Unsupported 2D avatar manifest version: {}", manifest.version);
    }
    if manifest.name.trim().is_empty() {
        bail!("2D avatar manifest 'name' cannot be empty");
    }
    if !manifest.canvas_width.is_finite() || manifest.canvas_width <= 0.0 {
        bail!(
            "Invalid canvas_width in 2D avatar manifest: {}",
            manifest.canvas_width
        );
    }
    if !manifest.canvas_height.is_finite() || manifest.canvas_height <= 0.0 {
        bail!(
            "Invalid canvas_height in 2D avatar manifest: {}",
            manifest.canvas_height
        );
    }
    if manifest.layers.is_empty() {
        bail!("2D avatar manifest must contain at least one layer");
    }

    for layer in &manifest.layers {
        if layer.id.trim().is_empty() {
            bail!("Layer id cannot be empty");
        }
        validate_relative_asset_path(&layer.file)
            .with_context(|| format!("Invalid file path in layer '{}'", layer.id))?;
        if !layer.scale.is_finite() || layer.scale <= 0.0 {
            bail!("Invalid scale {} in layer '{}'", layer.scale, layer.id);
        }
        if !layer.anchor[0].is_finite() || !layer.anchor[1].is_finite() {
            bail!("Non-finite anchor in layer '{}'", layer.id);
        }
        if !layer.offset[0].is_finite() || !layer.offset[1].is_finite() {
            bail!("Non-finite offset in layer '{}'", layer.id);
        }
        if !layer.sway_factor.is_finite() {
            bail!("Non-finite sway_factor in layer '{}'", layer.id);
        }
        if let Some([rx, ry]) = layer.eye_range
            && (!rx.is_finite() || !ry.is_finite())
        {
            bail!("Non-finite eye_range in layer '{}'", layer.id);
        }
    }

    Ok(manifest)
}

/// Maps the current pose's mouth openness and vowel weights to a discrete 2D mouth shape.
pub fn select_mouth_shape(pose: &AvatarPose) -> MouthShape2D {
    if pose.mouth_open < 0.08 {
        return MouthShape2D::Closed;
    }

    let candidates = [
        (MouthShape2D::Aa, pose.vowels.aa),
        (MouthShape2D::Ih, pose.vowels.ih),
        (MouthShape2D::Ou, pose.vowels.ou),
        (MouthShape2D::Ee, pose.vowels.ee),
        (MouthShape2D::Oh, pose.vowels.oh),
    ];

    let mut best_shape = MouthShape2D::Open;
    let mut best_weight = MIN_VOWEL_WEIGHT;
    for (shape, weight) in candidates {
        if weight.is_finite() && weight > best_weight {
            best_weight = weight;
            best_shape = shape;
        }
    }
    best_shape
}

/// Maps continuous blink `[0.0, 1.0]` to a discrete 2D blink state.
pub fn select_blink_state(blink: f32) -> BlinkState2D {
    if blink < 0.25 {
        BlinkState2D::Open
    } else if blink < 0.72 {
        BlinkState2D::Half
    } else {
        BlinkState2D::Closed
    }
}

/// Returns `true` if `spec` should be drawn for the given `pose`.
pub fn layer_visible_for_pose(spec: &Layer2DSpec, pose: &AvatarPose) -> bool {
    if spec.role == Layer2DRole::HandWave && pose.gesture_wave <= 0.02 {
        return false;
    }

    if let Some(emotions) = &spec.emotion_filter
        && !emotions.contains(&pose.emotion)
    {
        return false;
    }

    if let Some(required_mouth) = spec.mouth_shape {
        let current = select_mouth_shape(pose);
        let matches = match required_mouth {
            MouthShape2D::Open => current != MouthShape2D::Closed,
            exact => current == exact,
        };
        if !matches {
            return false;
        }
    }

    if let Some(required_blink) = spec.blink_state
        && select_blink_state(pose.blink) != required_blink
    {
        return false;
    }

    true
}

#[derive(Debug, Clone)]
pub struct LoadedLayer2D {
    pub spec: Layer2DSpec,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

#[derive(Debug, Clone)]
pub struct LoadedAvatarPack2D {
    pub id: u64,
    pub name: String,
    pub canvas_width: f32,
    pub canvas_height: f32,
    pub layers: Vec<LoadedLayer2D>,
}

impl LoadedAvatarPack2D {
    /// Loads and validates a layered 2D PNG pack from `dir` containing `avatar.json`.
    pub fn load_from_dir(dir: &Path) -> Result<Self> {
        let manifest_path = dir.join("avatar.json");
        let json_str = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("Failed to read {}", manifest_path.display()))?;
        let manifest = parse_manifest_json(&json_str)?;

        let mut layers = Vec::with_capacity(manifest.layers.len());
        for spec in manifest.layers {
            let rel_path = validate_relative_asset_path(&spec.file)?;
            let full_path = dir.join(&rel_path);
            let img = image::open(&full_path).with_context(|| {
                format!(
                    "Failed to decode PNG for layer '{}' at {}",
                    spec.id,
                    full_path.display()
                )
            })?;
            let rgba = img.to_rgba8();
            let (width, height) = rgba.dimensions();
            if width == 0 || height == 0 {
                bail!(
                    "Layer '{}' image {} has zero dimensions",
                    spec.id,
                    full_path.display()
                );
            }
            let rgba = Arc::<[u8]>::from(rgba.into_raw());
            layers.push(LoadedLayer2D {
                spec,
                width,
                height,
                rgba,
            });
        }

        layers.sort_by_key(|layer| layer.spec.z_index);

        Ok(Self {
            id: NEXT_PACK_ID.fetch_add(1, Ordering::Relaxed),
            name: manifest.name,
            canvas_width: manifest.canvas_width,
            canvas_height: manifest.canvas_height,
            layers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avatar::lipsync::VowelWeights;

    fn sample_manifest_json() -> &'static str {
        r#"{
            "name": "Miku Test",
            "layers": [
                {
                    "id": "front_hair",
                    "file": "layers/front_hair.png",
                    "z_index": 20,
                    "role": "front_hair",
                    "sway_factor": 0.8
                },
                {
                    "id": "body",
                    "file": "body.png",
                    "z_index": 5,
                    "role": "body"
                }
            ]
        }"#
    }

    #[test]
    fn parse_manifest_json_accepts_valid_with_defaults() {
        let manifest = parse_manifest_json(sample_manifest_json()).expect("valid manifest");
        assert_eq!(manifest.version, 1);
        assert_eq!(manifest.name, "Miku Test");
        assert_eq!(manifest.canvas_width, 512.0);
        assert_eq!(manifest.canvas_height, 512.0);
        assert_eq!(manifest.layers.len(), 2);
        assert_eq!(manifest.layers[0].anchor, [0.5, 0.5]);
        assert_eq!(manifest.layers[0].scale, 1.0);
        assert_eq!(manifest.layers[0].offset, [0.0, 0.0]);
    }

    #[test]
    fn parse_manifest_json_rejects_invalid_version_empty_layers_bad_dims_and_traversal() {
        let bad_version = r#"{"version":2,"name":"x","layers":[{"id":"a","file":"a.png","role":"body"}]}"#;
        assert!(parse_manifest_json(bad_version).is_err());

        let zero_version = r#"{"version":0,"name":"x","layers":[{"id":"a","file":"a.png","role":"body"}]}"#;
        assert!(parse_manifest_json(zero_version).is_err());

        let empty_layers = r#"{"name":"x","layers":[]}"#;
        assert!(parse_manifest_json(empty_layers).is_err());

        let bad_dims = r#"{"name":"x","canvas_width":0,"layers":[{"id":"a","file":"a.png","role":"body"}]}"#;
        assert!(parse_manifest_json(bad_dims).is_err());

        let traversal = r#"{"name":"x","layers":[{"id":"a","file":"../secret.png","role":"body"}]}"#;
        assert!(parse_manifest_json(traversal).is_err());

        let abs_unix = r#"{"name":"x","layers":[{"id":"a","file":"/etc/passwd","role":"body"}]}"#;
        assert!(parse_manifest_json(abs_unix).is_err());

        let win_drive = r#"{"name":"x","layers":[{"id":"a","file":"C:\\secret.png","role":"body"}]}"#;
        assert!(parse_manifest_json(win_drive).is_err());

        let bad_scale = r#"{"name":"x","layers":[{"id":"a","file":"a.png","role":"body","scale":0.0}]}"#;
        assert!(parse_manifest_json(bad_scale).is_err());
    }

    #[test]
    fn mouth_blink_and_layer_visibility_filters_work() {
        let mut pose = AvatarPose {
            emotion: AvatarEmotion::Happy,
            mouth_open: 0.02,
            blink: 0.1,
            gesture_wave: 0.0,
            ..Default::default()
        };
        assert_eq!(select_mouth_shape(&pose), MouthShape2D::Closed);
        assert_eq!(select_blink_state(0.1), BlinkState2D::Open);
        assert_eq!(select_blink_state(0.5), BlinkState2D::Half);
        assert_eq!(select_blink_state(0.9), BlinkState2D::Closed);

        pose.mouth_open = 0.5;
        pose.vowels = VowelWeights {
            aa: 0.1,
            ih: 0.2,
            ou: 0.7,
            ee: 0.1,
            oh: 0.1,
        };
        assert_eq!(select_mouth_shape(&pose), MouthShape2D::Ou);

        // Fallback to Open when all vowels are negligible
        pose.vowels = VowelWeights::default();
        assert_eq!(select_mouth_shape(&pose), MouthShape2D::Open);

        let mouth_open_spec = Layer2DSpec {
            id: "mouth_open".to_string(),
            file: "m.png".to_string(),
            z_index: 1,
            role: Layer2DRole::Mouth,
            anchor: [0.5, 0.5],
            offset: [0.0, 0.0],
            scale: 1.0,
            eye_range: None,
            sway_factor: 0.0,
            emotion_filter: Some(vec![AvatarEmotion::Happy, AvatarEmotion::Excited]),
            mouth_shape: Some(MouthShape2D::Open),
            blink_state: Some(BlinkState2D::Open),
        };
        assert!(layer_visible_for_pose(&mouth_open_spec, &pose));

        // Emotion mismatch hides layer
        pose.emotion = AvatarEmotion::Sad;
        assert!(!layer_visible_for_pose(&mouth_open_spec, &pose));
        pose.emotion = AvatarEmotion::Happy;

        // Closed mouth hides Open mouth layer
        pose.mouth_open = 0.0;
        assert!(!layer_visible_for_pose(&mouth_open_spec, &pose));

        // HandWave visibility
        let wave_spec = Layer2DSpec {
            id: "wave".to_string(),
            file: "w.png".to_string(),
            z_index: 2,
            role: Layer2DRole::HandWave,
            anchor: [0.5, 0.5],
            offset: [0.0, 0.0],
            scale: 1.0,
            eye_range: None,
            sway_factor: 0.0,
            emotion_filter: None,
            mouth_shape: None,
            blink_state: None,
        };
        assert!(!layer_visible_for_pose(&wave_spec, &pose));
        pose.gesture_wave = 0.5;
        assert!(layer_visible_for_pose(&wave_spec, &pose));
    }

    #[test]
    fn loaded_pack_loads_sorts_by_z_index_and_errors_on_corrupt_or_missing_png() {
        let tmp = std::env::temp_dir().join(format!(
            "gehihi_pack2d_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(tmp.join("layers")).expect("create temp dir");

        // Write two valid 4x4 PNGs
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 128, 200, 255]));
        img.save(tmp.join("body.png")).expect("save body.png");
        img.save(tmp.join("layers/front_hair.png"))
            .expect("save front_hair.png");
        std::fs::write(tmp.join("avatar.json"), sample_manifest_json()).expect("write avatar.json");

        let loaded = LoadedAvatarPack2D::load_from_dir(&tmp).expect("load valid pack");
        assert!(loaded.id > 0);
        assert_eq!(loaded.name, "Miku Test");
        assert_eq!(loaded.layers.len(), 2);
        // Sorted ascending by z_index: body (5) before front_hair (20)
        assert_eq!(loaded.layers[0].spec.id, "body");
        assert_eq!(loaded.layers[0].spec.z_index, 5);
        assert_eq!(loaded.layers[0].width, 4);
        assert_eq!(loaded.layers[0].height, 4);
        assert_eq!(loaded.layers[1].spec.id, "front_hair");
        assert_eq!(loaded.layers[1].spec.z_index, 20);
        for layer in &loaded.layers {
            assert_eq!(layer.rgba.len(), (layer.width * layer.height * 4) as usize);
        }

        // Corrupt PNG should return Err cleanly
        std::fs::write(tmp.join("body.png"), b"not a png").expect("corrupt body.png");
        assert!(LoadedAvatarPack2D::load_from_dir(&tmp).is_err());

        // Missing PNG should return Err cleanly
        std::fs::remove_file(tmp.join("body.png")).expect("remove body.png");
        assert!(LoadedAvatarPack2D::load_from_dir(&tmp).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
