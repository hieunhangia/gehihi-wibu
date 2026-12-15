use std::collections::{HashMap, HashSet, VecDeque};
use std::f32::consts::PI;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec3, Vec4};
use serde_json::Value;

use crate::avatar::state::AvatarPose;

pub use crate::avatar::humanoid::{
    BoneMask, ExpressionKey, HumanoidBone, NormalizedPose, RigCalibration,
};

static NEXT_MODEL_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VrmVersion {
    Vrm0,
    Vrm1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Mask,
    Blend,
}

#[derive(Debug, Clone)]
pub struct MorphTargetDelta {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

#[derive(Debug, Clone, Copy)]
pub struct MorphBinding {
    pub mesh_index: usize,
    pub morph_index: usize,
    pub weight: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct ResolvedMorphBinding {
    pub span_idx: usize,
    pub morph_idx: usize,
    pub weight: f32,
}

#[derive(Debug, Clone)]
pub struct VrmTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct VrmMaterial {
    pub base_color_factor: [f32; 4],
    pub shade_color_factor: [f32; 4],
    pub texture_index: Option<usize>,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub unlit: bool,
}

impl Default for VrmMaterial {
    fn default() -> Self {
        Self {
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            shade_color_factor: [0.72, 0.70, 0.78, 1.0],
            texture_index: None,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            unlit: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct VrmPrimitive {
    pub mesh_index: usize,
    pub node_index: usize,
    pub skin_index: Option<usize>,
    pub material_index: usize,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub morph_targets: Vec<MorphTargetDelta>,
}

#[derive(Debug, Clone)]
pub struct VrmSkin {
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Vec<Mat4>,
}

#[derive(Debug, Clone)]
pub struct VrmNode {
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

#[derive(Debug, Clone)]
pub struct SpringJointSpec {
    pub node_index: usize,
    pub stiffness: f32,
    pub drag: f32,
    pub gravity_power: f32,
    pub gravity_dir: Vec3,
    pub bone_axis: Vec3,
    pub bone_length: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct VrmCameraMatrices {
    pub eye: Vec3,
    pub target: Vec3,
    pub view_proj: Mat4,
}

#[derive(Debug, Clone, Copy)]
pub struct VrmCameraFraming {
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub center: Vec3,
    pub half_extents: Vec3,
    pub eye: Vec3,
    pub target: Vec3,
    pub eye_world_pos: Vec3,
    pub fov_y_rad: f32,
}

impl VrmCameraFraming {
    pub fn from_bounds(bounds_min: Vec3, bounds_max: Vec3, fov_y_rad: f32) -> Self {
        let center = (bounds_min + bounds_max) * 0.5;
        let raw_half = (bounds_max - bounds_min) * 0.5;
        let half_extents = Vec3::new(
            raw_half.x.max(0.05),
            raw_half.y.max(0.05),
            raw_half.z.max(0.02),
        );
        let eye_world_pos = Vec3::new(center.x, center.y + half_extents.y * 0.55, center.z);
        let mut framing = Self {
            bounds_min,
            bounds_max,
            center,
            half_extents,
            eye: Vec3::ZERO,
            target: center,
            eye_world_pos,
            fov_y_rad,
        };
        let default_cam = framing.camera_for_aspect(260.0 / 320.0);
        framing.eye = default_cam.eye;
        framing.target = default_cam.target;
        framing
    }

    pub fn with_eye_world_pos(mut self, eye_world_pos: Vec3) -> Self {
        if eye_world_pos.is_finite() {
            self.eye_world_pos = eye_world_pos;
        }
        self
    }

    pub fn eye_viewport_uv(&self, viewport_aspect: f32) -> (f32, f32) {
        let cam = self.camera_for_aspect(viewport_aspect);
        let clip = cam.view_proj * Vec4::from((self.eye_world_pos, 1.0));
        if !clip.is_finite() || clip.w <= 1e-5 {
            return (0.5, 0.25);
        }
        let ndc = clip.truncate() / clip.w;
        let u = (ndc.x * 0.5 + 0.5).clamp(0.1, 0.9);
        let v = (0.5 - ndc.y * 0.5).clamp(0.05, 0.85);
        (u, v)
    }

    pub fn camera_for_aspect(&self, viewport_aspect: f32) -> VrmCameraMatrices {
        let aspect = if viewport_aspect.is_finite() && viewport_aspect > 0.05 {
            viewport_aspect.clamp(0.05, 20.0)
        } else {
            260.0 / 320.0
        };
        const FIT_PADDING: f32 = 1.06;
        let tan_half_y = (self.fov_y_rad * 0.5).tan().max(1e-4);
        let tan_half_x = (tan_half_y * aspect).max(1e-4);
        let dist_y = (self.half_extents.y * FIT_PADDING) / tan_half_y;
        let dist_x = (self.half_extents.x * FIT_PADDING) / tan_half_x;
        let dist_from_front = dist_y.max(dist_x).max(0.25);
        let cam_dist =
            (dist_from_front + self.half_extents.z).clamp(self.half_extents.z + 0.25, 200.0);

        let target = self.center;
        let eye = Vec3::new(target.x, target.y, target.z + cam_dist);

        let front_clearance = (cam_dist - self.half_extents.z).max(0.05);
        let near = (front_clearance * 0.25).clamp(0.01, 0.5);
        let far = (cam_dist + self.half_extents.z * 3.0 + 10.0).max(near + 20.0);

        let proj = Mat4::perspective_rh(self.fov_y_rad, aspect, near, far);
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let view_proj = proj * view;

        VrmCameraMatrices {
            eye,
            target,
            view_proj,
        }
    }
}

#[derive(Debug)]
pub struct VrmModel {
    pub id: u64,
    pub name: String,
    pub version: VrmVersion,
    pub nodes: Vec<VrmNode>,
    pub topo_order: Vec<usize>,
    pub humanoid: HashMap<HumanoidBone, usize>,
    pub calibration: RigCalibration,
    pub expressions: HashMap<ExpressionKey, Vec<MorphBinding>>,
    pub expr_morph_targets: [Vec<ResolvedMorphBinding>; ExpressionKey::COUNT],
    pub skins: Vec<VrmSkin>,
    pub materials: Vec<VrmMaterial>,
    pub textures: Vec<VrmTexture>,
    pub primitives: Vec<VrmPrimitive>,
    pub spring_joints: Vec<SpringJointSpec>,
    pub framing: VrmCameraFraming,
    pub gpu_mesh: VrmGpuStaticMesh,
}

impl VrmModel {
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read VRM file {}", path.display()))?;
        Self::load_from_bytes(&bytes)
    }

    pub fn load_from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.is_empty() {
            bail!("VRM buffer is empty");
        }

        let gltf = gltf::Gltf::from_slice(bytes).context("invalid GLB/glTF container")?;
        let buffers = extract_buffers(&gltf)?;
        let root_json: Value = if let Ok(glb) = gltf::Glb::from_slice(bytes) {
            serde_json::from_slice(&glb.json).context("invalid GLB JSON chunk")?
        } else {
            serde_json::from_slice(bytes)
                .or_else(|_| serde_json::to_value(gltf.document.as_json()))
                .context("failed to parse glTF JSON metadata")?
        };

        let extensions = root_json
            .get("extensions")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                anyhow!("File does not contain VRM 0.0 (VRM) or VRM 1.0 (VRMC_vrm) metadata")
            })?;

        let version = if extensions.contains_key("VRMC_vrm") {
            VrmVersion::Vrm1
        } else if extensions.contains_key("VRM") {
            VrmVersion::Vrm0
        } else {
            bail!("File does not contain VRM 0.0 (VRM) or VRM 1.0 (VRMC_vrm) metadata");
        };

        let name = parse_model_name(extensions, version);
        let (nodes, topo_order) = parse_nodes(&gltf)?;
        let humanoid = parse_humanoid(extensions, version, nodes.len());
        let calibration = RigCalibration::build(version, &nodes, &topo_order, &humanoid);
        let expressions = parse_expressions(&gltf, extensions, version);
        let (textures, texture_map) = parse_textures(&gltf, &buffers);
        let materials = parse_materials(&gltf, &root_json, extensions, version, &texture_map);
        let skins = parse_skins(&gltf, &buffers, nodes.len())?;
        let primitives = parse_primitives(&gltf, &buffers, materials.len(), skins.len())?;
        let spring_joints = parse_spring_joints(extensions, version, &nodes);

        let framing = compute_framing(
            &calibration,
            &nodes,
            &topo_order,
            &humanoid,
            &skins,
            &materials,
            &primitives,
        );
        let gpu_mesh = build_gpu_static_mesh(&nodes, &skins, &materials, &primitives);
        let expr_morph_targets =
            build_expr_morph_targets(&expressions, &gpu_mesh.morph_spans, &primitives);

        Ok(Self {
            id: NEXT_MODEL_ID.fetch_add(1, Ordering::Relaxed),
            name,
            version,
            nodes,
            topo_order,
            humanoid,
            calibration,
            expressions,
            expr_morph_targets,
            skins,
            materials,
            textures,
            primitives,
            spring_joints,
            framing,
            gpu_mesh,
        })
    }
}

fn build_expr_morph_targets(
    expressions: &HashMap<ExpressionKey, Vec<MorphBinding>>,
    morph_spans: &[VrmMorphPrimSpan],
    primitives: &[VrmPrimitive],
) -> [Vec<ResolvedMorphBinding>; ExpressionKey::COUNT] {
    let mut table: [Vec<ResolvedMorphBinding>; ExpressionKey::COUNT] =
        std::array::from_fn(|_| Vec::new());
    for (key, bindings) in expressions {
        let slot = &mut table[key.index()];
        for b in bindings {
            for (span_idx, span) in morph_spans.iter().enumerate() {
                let prim = &primitives[span.prim_index];
                if prim.mesh_index == b.mesh_index && b.morph_index < prim.morph_targets.len() {
                    slot.push(ResolvedMorphBinding {
                        span_idx,
                        morph_idx: b.morph_index,
                        weight: b.weight,
                    });
                }
            }
        }
    }
    table
}

fn extract_buffers(gltf: &gltf::Gltf) -> Result<Vec<Vec<u8>>> {
    let mut out = Vec::with_capacity(gltf.document.buffers().len());
    for buffer in gltf.document.buffers() {
        match buffer.source() {
            gltf::buffer::Source::Bin => {
                let blob = gltf
                    .blob
                    .as_ref()
                    .ok_or_else(|| anyhow!("glTF references BIN buffer but GLB blob is missing"))?;
                out.push(blob.clone());
            }
            gltf::buffer::Source::Uri(uri) => {
                if let Some(rest) = uri.strip_prefix("data:") {
                    let (_, encoded) = rest
                        .split_once(";base64,")
                        .ok_or_else(|| anyhow!("unsupported non-base64 data URI buffer"))?;
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(encoded.trim())
                        .context("invalid base64 data URI buffer")?;
                    out.push(decoded);
                } else {
                    bail!("external buffer URI references are not permitted: {uri}");
                }
            }
        }
    }
    Ok(out)
}

fn parse_model_name(extensions: &serde_json::Map<String, Value>, version: VrmVersion) -> String {
    let raw = match version {
        VrmVersion::Vrm1 => extensions
            .get("VRMC_vrm")
            .and_then(|v| v.get("meta"))
            .and_then(|m| m.get("name"))
            .and_then(Value::as_str),
        VrmVersion::Vrm0 => extensions
            .get("VRM")
            .and_then(|v| v.get("meta"))
            .and_then(|m| m.get("title"))
            .and_then(Value::as_str),
    };
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("VRM Avatar")
        .to_string()
}

fn parse_nodes(gltf: &gltf::Gltf) -> Result<(Vec<VrmNode>, Vec<usize>)> {
    let count = gltf.document.nodes().len();
    let mut nodes: Vec<VrmNode> = gltf
        .document
        .nodes()
        .map(|node| {
            let (t, r, s) = node.transform().decomposed();
            let children: Vec<usize> = node.children().map(|c| c.index()).collect();
            VrmNode {
                parent: None,
                children,
                translation: Vec3::from_array(t),
                rotation: Quat::from_xyzw(r[0], r[1], r[2], r[3]).normalize(),
                scale: Vec3::from_array(s),
            }
        })
        .collect();

    for idx in 0..count {
        let children = nodes[idx].children.clone();
        for child in children {
            if child >= count {
                bail!("glTF node {idx} has out-of-range child index {child}");
            }
            if nodes[child].parent.is_none() {
                nodes[child].parent = Some(idx);
            }
        }
    }

    let mut topo_order = Vec::with_capacity(count);
    let mut visited = vec![false; count];
    let mut queue = VecDeque::new();

    for (idx, node) in nodes.iter().enumerate() {
        if node.parent.is_none() {
            visited[idx] = true;
            queue.push_back(idx);
        }
    }

    while let Some(idx) = queue.pop_front() {
        topo_order.push(idx);
        for &child in &nodes[idx].children {
            if !visited[child] {
                visited[child] = true;
                queue.push_back(child);
            }
        }
    }

    // Include any disconnected/cyclic nodes safely at the end
    for (idx, seen) in visited.iter().enumerate() {
        if !*seen {
            topo_order.push(idx);
        }
    }

    Ok((nodes, topo_order))
}

fn parse_humanoid(
    extensions: &serde_json::Map<String, Value>,
    version: VrmVersion,
    node_count: usize,
) -> HashMap<HumanoidBone, usize> {
    let mut map = HashMap::new();
    match version {
        VrmVersion::Vrm1 => {
            let Some(human_bones) = extensions
                .get("VRMC_vrm")
                .and_then(|v| v.get("humanoid"))
                .and_then(|h| h.get("humanBones"))
                .and_then(Value::as_object)
            else {
                return map;
            };
            for (name, val) in human_bones {
                if let Some(bone) = HumanoidBone::from_vrm1_name(name)
                    && let Some(node_idx) = val.get("node").and_then(Value::as_u64)
                {
                    let idx = node_idx as usize;
                    if idx < node_count {
                        map.insert(bone, idx);
                    }
                }
            }
        }
        VrmVersion::Vrm0 => {
            let Some(human_bones) = extensions
                .get("VRM")
                .and_then(|v| v.get("humanoid"))
                .and_then(|h| h.get("humanBones"))
                .and_then(Value::as_array)
            else {
                return map;
            };
            for entry in human_bones {
                let Some(name) = entry.get("bone").and_then(Value::as_str) else {
                    continue;
                };
                let Some(node_idx) = entry.get("node").and_then(Value::as_u64) else {
                    continue;
                };
                let idx = node_idx as usize;
                if let Some(bone) = HumanoidBone::from_vrm0_name(name)
                    && idx < node_count
                {
                    map.insert(bone, idx);
                }
            }
        }
    }
    map
}

fn parse_expressions(
    gltf: &gltf::Gltf,
    extensions: &serde_json::Map<String, Value>,
    version: VrmVersion,
) -> HashMap<ExpressionKey, Vec<MorphBinding>> {
    let mut out: HashMap<ExpressionKey, Vec<MorphBinding>> = HashMap::new();
    match version {
        VrmVersion::Vrm1 => {
            let node_to_mesh: Vec<Option<usize>> = gltf
                .document
                .nodes()
                .map(|n| n.mesh().map(|m| m.index()))
                .collect();

            let Some(presets) = extensions
                .get("VRMC_vrm")
                .and_then(|v| v.get("expressions"))
                .and_then(|e| e.get("preset"))
                .and_then(Value::as_object)
            else {
                return out;
            };

            for (preset_name, preset_val) in presets {
                let Some(key) = ExpressionKey::from_vrm1_preset(preset_name) else {
                    continue;
                };
                let Some(binds) = preset_val.get("morphTargetBinds").and_then(Value::as_array)
                else {
                    continue;
                };
                let mut list = Vec::new();
                for bind in binds {
                    let Some(node_idx) = bind.get("node").and_then(Value::as_u64) else {
                        continue;
                    };
                    let Some(morph_idx) = bind.get("index").and_then(Value::as_u64) else {
                        continue;
                    };
                    let weight = bind.get("weight").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                    if let Some(Some(mesh_index)) = node_to_mesh.get(node_idx as usize) {
                        list.push(MorphBinding {
                            mesh_index: *mesh_index,
                            morph_index: morph_idx as usize,
                            weight: weight.clamp(0.0, 1.0),
                        });
                    }
                }
                if !list.is_empty() {
                    out.insert(key, list);
                }
            }
        }
        VrmVersion::Vrm0 => {
            let Some(groups) = extensions
                .get("VRM")
                .and_then(|v| v.get("blendShapeMaster"))
                .and_then(|b| b.get("blendShapeGroups"))
                .and_then(Value::as_array)
            else {
                return out;
            };

            for group in groups {
                let preset_name = group
                    .get("presetName")
                    .and_then(Value::as_str)
                    .or_else(|| group.get("name").and_then(Value::as_str))
                    .unwrap_or("");
                let Some(key) = ExpressionKey::from_vrm0_preset(preset_name) else {
                    continue;
                };
                let Some(binds) = group.get("binds").and_then(Value::as_array) else {
                    continue;
                };
                let mut list = Vec::new();
                for bind in binds {
                    let Some(mesh_idx) = bind.get("mesh").and_then(Value::as_u64) else {
                        continue;
                    };
                    let Some(morph_idx) = bind.get("index").and_then(Value::as_u64) else {
                        continue;
                    };
                    let raw_weight =
                        bind.get("weight").and_then(Value::as_f64).unwrap_or(100.0) as f32;
                    list.push(MorphBinding {
                        mesh_index: mesh_idx as usize,
                        morph_index: morph_idx as usize,
                        weight: (raw_weight / 100.0).clamp(0.0, 1.0),
                    });
                }
                if !list.is_empty() {
                    out.entry(key).or_default().extend(list);
                }
            }
        }
    }
    out
}

fn parse_textures(
    gltf: &gltf::Gltf,
    buffers: &[Vec<u8>],
) -> (Vec<VrmTexture>, HashMap<usize, usize>) {
    let mut textures = Vec::new();
    let mut texture_map = HashMap::new();

    for tex in gltf.document.textures() {
        let img = tex.source();
        let bytes_opt: Option<Vec<u8>> = match img.source() {
            gltf::image::Source::View { view, .. } => {
                buffers.get(view.buffer().index()).and_then(|buf| {
                    let start = view.offset();
                    let end = start.saturating_add(view.length());
                    buf.get(start..end).map(|s| s.to_vec())
                })
            }
            gltf::image::Source::Uri { uri, .. } => uri.strip_prefix("data:").and_then(|rest| {
                let (_, encoded) = rest.split_once(";base64,")?;
                base64::engine::general_purpose::STANDARD
                    .decode(encoded.trim())
                    .ok()
            }),
        };

        let Some(raw) = bytes_opt else {
            tracing::warn!(
                texture_index = tex.index(),
                "VRM texture image data unavailable; falling back to solid color"
            );
            continue;
        };

        match image::load_from_memory(&raw) {
            Ok(decoded) => {
                let rgba = decoded.to_rgba8();
                let (width, height) = rgba.dimensions();
                let out_idx = textures.len();
                textures.push(VrmTexture {
                    width,
                    height,
                    rgba: rgba.into_raw(),
                });
                texture_map.insert(tex.index(), out_idx);
            }
            Err(err) => {
                tracing::warn!(
                    texture_index = tex.index(),
                    error = %err,
                    "failed to decode VRM texture; falling back to solid color"
                );
            }
        }
    }

    (textures, texture_map)
}

fn parse_materials(
    gltf: &gltf::Gltf,
    root_json: &Value,
    extensions: &serde_json::Map<String, Value>,
    version: VrmVersion,
    texture_map: &HashMap<usize, usize>,
) -> Vec<VrmMaterial> {
    let vrm0_props = if version == VrmVersion::Vrm0 {
        extensions
            .get("VRM")
            .and_then(|v| v.get("materialProperties"))
            .and_then(Value::as_array)
    } else {
        None
    };

    let json_materials = root_json.get("materials").and_then(Value::as_array);

    let mut out = Vec::new();
    for (idx, mat) in gltf.document.materials().enumerate() {
        let pbr = mat.pbr_metallic_roughness();
        let base_color_factor = pbr.base_color_factor();
        let texture_index = pbr
            .base_color_texture()
            .and_then(|info| texture_map.get(&info.texture().index()).copied());

        let alpha_mode = match mat.alpha_mode() {
            gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
            gltf::material::AlphaMode::Mask => AlphaMode::Mask,
            gltf::material::AlphaMode::Blend => AlphaMode::Blend,
        };
        let alpha_cutoff = mat.alpha_cutoff().unwrap_or(0.5);
        let double_sided = mat.double_sided();
        let mat_json = json_materials.and_then(|arr| arr.get(idx));
        let unlit = mat_json
            .and_then(|v| v.get("extensions"))
            .and_then(|e| e.get("KHR_materials_unlit"))
            .is_some();

        let default_shade = [
            (base_color_factor[0] * 0.72).clamp(0.0, 1.0),
            (base_color_factor[1] * 0.70).clamp(0.0, 1.0),
            (base_color_factor[2] * 0.78).clamp(0.0, 1.0),
            1.0,
        ];

        let shade_color_factor = match version {
            VrmVersion::Vrm0 => vrm0_props
                .and_then(|arr| arr.get(idx))
                .and_then(|p| p.get("vectorProperties"))
                .and_then(|vp| vp.get("_ShadeColor"))
                .and_then(parse_vec4_array)
                .unwrap_or(default_shade),
            VrmVersion::Vrm1 => mat_json
                .and_then(|v| {
                    v.get("extensions")?
                        .get("VRMC_materials_mtoon")?
                        .get("shadeColorFactor")
                        .and_then(parse_vec3_or_4_array)
                })
                .unwrap_or(default_shade),
        };

        out.push(VrmMaterial {
            base_color_factor,
            shade_color_factor,
            texture_index,
            alpha_mode,
            alpha_cutoff,
            double_sided,
            unlit,
        });
    }

    if out.is_empty() {
        out.push(VrmMaterial::default());
    }
    out
}

fn parse_vec4_array(val: &Value) -> Option<[f32; 4]> {
    let arr = val.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_f64()? as f32,
        arr[1].as_f64()? as f32,
        arr[2].as_f64()? as f32,
        arr.get(3).and_then(Value::as_f64).unwrap_or(1.0) as f32,
    ])
}

fn parse_vec3_or_4_array(val: &Value) -> Option<[f32; 4]> {
    parse_vec4_array(val)
}

fn parse_skins(gltf: &gltf::Gltf, buffers: &[Vec<u8>], node_count: usize) -> Result<Vec<VrmSkin>> {
    let mut out = Vec::with_capacity(gltf.document.skins().len());
    for skin in gltf.document.skins() {
        let joints: Vec<usize> = skin.joints().map(|j| j.index()).collect();
        for &j in &joints {
            if j >= node_count {
                bail!("skin joint index {j} out of range (nodes={node_count})");
            }
        }

        let reader = skin.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
        let mut inverse_bind_matrices: Vec<Mat4> = reader
            .read_inverse_bind_matrices()
            .map(|iter| iter.map(|m| Mat4::from_cols_array_2d(&m)).collect())
            .unwrap_or_default();

        if inverse_bind_matrices.len() < joints.len() {
            inverse_bind_matrices.resize(joints.len(), Mat4::IDENTITY);
        }

        out.push(VrmSkin {
            joints,
            inverse_bind_matrices,
        });
    }
    Ok(out)
}

fn parse_primitives(
    gltf: &gltf::Gltf,
    buffers: &[Vec<u8>],
    material_count: usize,
    skin_count: usize,
) -> Result<Vec<VrmPrimitive>> {
    // Map each mesh_index to all (node_index, skin_index) pairs referencing it.
    let mut mesh_instances: HashMap<usize, Vec<(usize, Option<usize>)>> = HashMap::new();
    for node in gltf.document.nodes() {
        if let Some(mesh) = node.mesh() {
            let skin_index = node.skin().map(|s| s.index());
            if let Some(si) = skin_index
                && si >= skin_count
            {
                bail!("node {} references out-of-range skin {si}", node.index());
            }
            mesh_instances
                .entry(mesh.index())
                .or_default()
                .push((node.index(), skin_index));
        }
    }

    let mut out = Vec::new();
    for mesh in gltf.document.meshes() {
        let Some(instances) = mesh_instances.get(&mesh.index()) else {
            continue;
        };

        for prim in mesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = prim.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or_else(|| anyhow!("mesh {} primitive missing POSITION", mesh.index()))?
                .collect();
            if positions.is_empty() {
                continue;
            }
            let vert_count = positions.len();

            let indices: Vec<u32> = if let Some(ind) = reader.read_indices() {
                let collected: Vec<u32> = ind.into_u32().collect();
                for &idx in &collected {
                    if (idx as usize) >= vert_count {
                        bail!(
                            "mesh {} primitive index {idx} out of range (verts={vert_count})",
                            mesh.index()
                        );
                    }
                }
                collected
            } else {
                (0..vert_count as u32).collect()
            };

            let normals: Vec<[f32; 3]> = if let Some(norms) = reader.read_normals() {
                let mut v: Vec<[f32; 3]> = norms.collect();
                v.resize(vert_count, [0.0, 0.0, 1.0]);
                v
            } else {
                compute_fallback_normals(&positions, &indices)
            };

            let uvs: Vec<[f32; 2]> = if let Some(tex) = reader.read_tex_coords(0) {
                let mut v: Vec<[f32; 2]> = tex.into_f32().collect();
                v.resize(vert_count, [0.0, 0.0]);
                v
            } else {
                vec![[0.0, 0.0]; vert_count]
            };

            let joints: Vec<[u16; 4]> = if let Some(j) = reader.read_joints(0) {
                let mut v: Vec<[u16; 4]> = j.into_u16().collect();
                v.resize(vert_count, [0, 0, 0, 0]);
                v
            } else {
                Vec::new()
            };

            let weights: Vec<[f32; 4]> = if let Some(w) = reader.read_weights(0) {
                let mut v: Vec<[f32; 4]> = w.into_f32().collect();
                v.resize(vert_count, [0.0, 0.0, 0.0, 0.0]);
                v
            } else {
                Vec::new()
            };

            let morph_targets: Vec<MorphTargetDelta> = reader
                .read_morph_targets()
                .map(|(pos_iter, norm_iter, _)| {
                    let mut pos_deltas: Vec<[f32; 3]> = pos_iter
                        .map(|it| it.collect())
                        .unwrap_or_else(|| vec![[0.0, 0.0, 0.0]; vert_count]);
                    pos_deltas.resize(vert_count, [0.0, 0.0, 0.0]);

                    let mut norm_deltas: Vec<[f32; 3]> = norm_iter
                        .map(|it| it.collect())
                        .unwrap_or_else(|| vec![[0.0, 0.0, 0.0]; vert_count]);
                    norm_deltas.resize(vert_count, [0.0, 0.0, 0.0]);

                    MorphTargetDelta {
                        positions: pos_deltas,
                        normals: norm_deltas,
                    }
                })
                .collect();

            let material_index = prim
                .material()
                .index()
                .filter(|&i| i < material_count)
                .unwrap_or(0);

            for &(node_index, skin_index) in instances {
                out.push(VrmPrimitive {
                    mesh_index: mesh.index(),
                    node_index,
                    skin_index,
                    material_index,
                    positions: positions.clone(),
                    normals: normals.clone(),
                    uvs: uvs.clone(),
                    joints: joints.clone(),
                    weights: weights.clone(),
                    indices: indices.clone(),
                    morph_targets: morph_targets.clone(),
                });
            }
        }
    }

    Ok(out)
}

fn compute_fallback_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut acc = vec![Vec3::ZERO; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let p0 = Vec3::from_array(positions[i0]);
        let p1 = Vec3::from_array(positions[i1]);
        let p2 = Vec3::from_array(positions[i2]);
        let n = (p1 - p0).cross(p2 - p0);
        acc[i0] += n;
        acc[i1] += n;
        acc[i2] += n;
    }
    acc.into_iter()
        .map(|v| {
            if v.length_squared() > 1e-8 {
                v.normalize().to_array()
            } else {
                [0.0, 0.0, 1.0]
            }
        })
        .collect()
}

fn parse_spring_joints(
    extensions: &serde_json::Map<String, Value>,
    version: VrmVersion,
    nodes: &[VrmNode],
) -> Vec<SpringJointSpec> {
    let mut specs = Vec::new();
    let mut seen_nodes = HashSet::new();

    match version {
        VrmVersion::Vrm0 => {
            let Some(groups) = extensions
                .get("VRM")
                .and_then(|v| v.get("secondaryAnimation"))
                .and_then(|sa| sa.get("boneGroups"))
                .and_then(Value::as_array)
            else {
                return specs;
            };

            for group in groups {
                // Note: VRM 0.0 spec has the typo "stiffiness"
                let stiffness = group
                    .get("stiffiness")
                    .or_else(|| group.get("stiffness"))
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0) as f32;
                let drag = group
                    .get("dragForce")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.4) as f32;
                let gravity_power = group
                    .get("gravityPower")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0) as f32;
                let gravity_dir = parse_xyz(group.get("gravityDir"), Vec3::NEG_Y);

                let Some(bones) = group.get("bones").and_then(Value::as_array) else {
                    continue;
                };
                for root_val in bones {
                    let Some(root_idx) = root_val.as_u64().map(|u| u as usize) else {
                        continue;
                    };
                    if root_idx >= nodes.len() {
                        continue;
                    }
                    let mut cur = Some(root_idx);
                    let mut depth = 0;
                    while let Some(idx) = cur {
                        if depth > 64 || !seen_nodes.insert(idx) {
                            break;
                        }
                        let (bone_axis, bone_length) = compute_bone_axis_length(nodes, idx);
                        specs.push(SpringJointSpec {
                            node_index: idx,
                            stiffness: stiffness.max(0.0),
                            drag: drag.clamp(0.0, 1.0),
                            gravity_power,
                            gravity_dir,
                            bone_axis,
                            bone_length,
                        });
                        cur = nodes[idx].children.first().copied();
                        depth += 1;
                    }
                }
            }
        }
        VrmVersion::Vrm1 => {
            let Some(springs) = extensions
                .get("VRMC_springBone")
                .and_then(|sb| sb.get("springs"))
                .and_then(Value::as_array)
            else {
                return specs;
            };

            for spring in springs {
                let Some(joints) = spring.get("joints").and_then(Value::as_array) else {
                    continue;
                };
                for joint in joints {
                    let Some(idx) = joint
                        .get("node")
                        .and_then(Value::as_u64)
                        .map(|u| u as usize)
                    else {
                        continue;
                    };
                    if idx >= nodes.len() || !seen_nodes.insert(idx) {
                        continue;
                    }
                    let stiffness = joint
                        .get("stiffness")
                        .and_then(Value::as_f64)
                        .unwrap_or(1.0) as f32;
                    let drag = joint
                        .get("dragForce")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.4) as f32;
                    let gravity_power = joint
                        .get("gravityPower")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0) as f32;
                    let gravity_dir = parse_xyz(joint.get("gravityDir"), Vec3::NEG_Y);
                    let (bone_axis, bone_length) = compute_bone_axis_length(nodes, idx);

                    specs.push(SpringJointSpec {
                        node_index: idx,
                        stiffness: stiffness.max(0.0),
                        drag: drag.clamp(0.0, 1.0),
                        gravity_power,
                        gravity_dir,
                        bone_axis,
                        bone_length,
                    });
                }
            }
        }
    }

    specs
}

fn parse_xyz(val: Option<&Value>, default: Vec3) -> Vec3 {
    let Some(v) = val else {
        return default;
    };
    if let Some(arr) = v.as_array()
        && arr.len() >= 3
    {
        let vec = Vec3::new(
            arr[0].as_f64().unwrap_or(default.x as f64) as f32,
            arr[1].as_f64().unwrap_or(default.y as f64) as f32,
            arr[2].as_f64().unwrap_or(default.z as f64) as f32,
        );
        return if vec.length_squared() > 1e-8 {
            vec.normalize()
        } else {
            default
        };
    }
    if let Some(obj) = v.as_object() {
        let vec = Vec3::new(
            obj.get("x")
                .and_then(Value::as_f64)
                .unwrap_or(default.x as f64) as f32,
            obj.get("y")
                .and_then(Value::as_f64)
                .unwrap_or(default.y as f64) as f32,
            obj.get("z")
                .and_then(Value::as_f64)
                .unwrap_or(default.z as f64) as f32,
        );
        return if vec.length_squared() > 1e-8 {
            vec.normalize()
        } else {
            default
        };
    }
    default
}

fn compute_bone_axis_length(nodes: &[VrmNode], idx: usize) -> (Vec3, f32) {
    if let Some(&child_idx) = nodes[idx].children.first()
        && let Some(child) = nodes.get(child_idx)
    {
        let len = child.translation.length();
        if len > 1e-4 {
            return (child.translation / len, len);
        }
    }
    (Vec3::NEG_Y, 0.07)
}

pub(crate) fn root_facing_rotation(version: VrmVersion) -> Quat {
    match version {
        VrmVersion::Vrm0 => Quat::from_rotation_y(PI),
        VrmVersion::Vrm1 => Quat::IDENTITY,
    }
}

#[inline]
fn finite_or(v: f32, default: f32) -> f32 {
    if v.is_finite() { v } else { default }
}

pub fn avatar_pose_to_normalized_pose(pose: &AvatarPose, has_eye_bones: bool) -> NormalizedPose {
    let mut out = NormalizedPose::default();

    let breath = finite_or(pose.breath, 0.0);
    let body_sway = finite_or(pose.body_sway, 0.0);
    let head_yaw = finite_or(pose.head_yaw, 0.0);
    let head_pitch = finite_or(pose.head_pitch, 0.0);
    let head_roll = finite_or(pose.head_roll, 0.0);
    let eye_x = finite_or(pose.eye_x, 0.0);
    let eye_y = finite_or(pose.eye_y, 0.0);
    let shrug = finite_or(pose.gesture_shrug, 0.0).clamp(0.0, 1.0);
    let wave = finite_or(pose.gesture_wave, 0.0).clamp(0.0, 1.0);
    let phase = finite_or(pose.gesture_wave_phase, 0.0);

    out.hips_translation = Vec3::new(0.0, breath * 0.006, 0.0);
    out.set_bone(HumanoidBone::Hips, Quat::from_rotation_z(-body_sway * 0.015));

    out.set_bone(
        HumanoidBone::Spine,
        Quat::from_rotation_y(body_sway * 0.025)
            * Quat::from_rotation_x(-(breath - 0.5) * 0.025)
            * Quat::from_rotation_z(-body_sway * 0.018),
    );

    let half_breath = Quat::from_rotation_x(-(breath - 0.5) * 0.015);
    out.set_bone(HumanoidBone::Chest, half_breath);
    out.set_bone(HumanoidBone::UpperChest, half_breath);

    out.set_bone(
        HumanoidBone::Neck,
        Quat::from_rotation_y(head_yaw * 0.35)
            * Quat::from_rotation_x(-head_pitch * 0.35)
            * Quat::from_rotation_z(-head_roll * 0.35),
    );
    out.set_bone(
        HumanoidBone::Head,
        Quat::from_rotation_y(head_yaw * 0.65)
            * Quat::from_rotation_x(-head_pitch * 0.65)
            * Quat::from_rotation_z(-head_roll * 0.65),
    );

    let eye_rot = Quat::from_rotation_y(eye_x * 0.24) * Quat::from_rotation_x(-eye_y * 0.16);
    out.set_bone(HumanoidBone::LeftEye, eye_rot);
    out.set_bone(HumanoidBone::RightEye, eye_rot);

    let lift = shrug * 0.16 + (breath - 0.5) * 0.015;
    out.set_bone(HumanoidBone::LeftShoulder, Quat::from_rotation_z(lift));
    out.set_bone(HumanoidBone::RightShoulder, Quat::from_rotation_z(-lift));

    // Canonical T-pose: Left arm points +X, Right arm points -X.
    let l_upper_z = -1.32 + shrug * 0.16 + body_sway * 0.02;
    out.set_bone(HumanoidBone::LeftUpperArm, Quat::from_rotation_z(l_upper_z));

    let idle_l_lower = Quat::from_rotation_y(-0.22);
    let shrug_l_lower = Quat::from_rotation_y(-1.05) * Quat::from_rotation_z(0.15);
    out.set_bone(
        HumanoidBone::LeftLowerArm,
        idle_l_lower.slerp(shrug_l_lower, shrug),
    );

    let r_upper_z = 1.32 - shrug * 0.16 + body_sway * 0.02;
    let idle_r_upper = Quat::from_rotation_z(r_upper_z);
    let wave_r_upper = Quat::from_rotation_y(0.42) * Quat::from_rotation_z(-0.48);
    out.set_bone(
        HumanoidBone::RightUpperArm,
        idle_r_upper.slerp(wave_r_upper, wave),
    );

    let wave_osc = phase.sin() * 0.32 * wave;
    let idle_r_lower = Quat::from_rotation_y(0.22);
    let shrug_r_lower = Quat::from_rotation_y(1.05) * Quat::from_rotation_z(-0.15);
    let base_r_lower = idle_r_lower.slerp(shrug_r_lower, shrug);
    let wave_r_lower = Quat::from_rotation_z(-1.15 + wave_osc) * Quat::from_rotation_y(0.18);
    out.set_bone(
        HumanoidBone::RightLowerArm,
        base_r_lower.slerp(wave_r_lower, wave),
    );

    if wave > 0.001 {
        out.set_bone(HumanoidBone::RightHand, Quat::from_rotation_z(wave_osc * 0.45));
    }

    let w = &pose.emotion_weights;
    out.set_expression(
        ExpressionKey::Happy,
        w.happy + w.excited * 0.9 + w.playful * 0.65,
    );
    out.set_expression(ExpressionKey::Surprised, w.surprised + w.excited * 0.25);
    out.set_expression(ExpressionKey::Sad, w.sad + w.concerned * 0.65);
    out.set_expression(ExpressionKey::Relaxed, w.playful * 0.45 + w.neutral * 0.15);
    out.set_expression(ExpressionKey::Angry, w.focused * 0.25 + w.confused * 0.20);
    out.set_expression(ExpressionKey::Blink, pose.blink);
    out.set_expression(ExpressionKey::Aa, pose.vowels.aa);
    out.set_expression(ExpressionKey::Ih, pose.vowels.ih);
    out.set_expression(ExpressionKey::Ou, pose.vowels.ou);
    out.set_expression(ExpressionKey::Ee, pose.vowels.ee);
    out.set_expression(ExpressionKey::Oh, pose.vowels.oh);

    if !has_eye_bones {
        out.set_expression(ExpressionKey::LookRight, eye_x.max(0.0));
        out.set_expression(ExpressionKey::LookLeft, (-eye_x).max(0.0));
        out.set_expression(ExpressionKey::LookUp, eye_y.max(0.0));
        out.set_expression(ExpressionKey::LookDown, (-eye_y).max(0.0));
    }

    out
}

fn estimate_plausible_humanoid_bounds(
    humanoid: &HashMap<HumanoidBone, usize>,
    world: &[Mat4],
) -> Option<(Vec3, Vec3, f32)> {
    let &head_idx = humanoid.get(&HumanoidBone::Head)?;
    let head_pos = world.get(head_idx)?.w_axis.truncate();
    if !head_pos.is_finite() {
        return None;
    }

    let foot_ys: Vec<f32> = [
        HumanoidBone::LeftToes,
        HumanoidBone::RightToes,
        HumanoidBone::LeftFoot,
        HumanoidBone::RightFoot,
    ]
    .iter()
    .filter_map(|b| humanoid.get(b))
    .filter_map(|&idx| world.get(idx).map(|m| m.w_axis.y))
    .filter(|y| y.is_finite())
    .collect();

    let foot_y = if !foot_ys.is_empty() {
        foot_ys.into_iter().fold(f32::INFINITY, f32::min)
    } else {
        let knee_ys: Vec<f32> = [HumanoidBone::LeftLowerLeg, HumanoidBone::RightLowerLeg]
            .iter()
            .filter_map(|b| humanoid.get(b))
            .filter_map(|&idx| world.get(idx).map(|m| m.w_axis.y))
            .filter(|y| y.is_finite())
            .collect();
        if !knee_ys.is_empty() {
            let min_knee_y = knee_ys.into_iter().fold(f32::INFINITY, f32::min);
            let hips_y = humanoid
                .get(&HumanoidBone::Hips)
                .and_then(|&i| world.get(i).map(|m| m.w_axis.y))
                .filter(|y| y.is_finite())
                .unwrap_or((head_pos.y + min_knee_y) * 0.5);
            min_knee_y - (hips_y - min_knee_y).max(0.0) * 1.05
        } else if let Some(hips_y) = humanoid
            .get(&HumanoidBone::Hips)
            .and_then(|&i| world.get(i).map(|m| m.w_axis.y))
            .filter(|y| y.is_finite())
        {
            (hips_y - (head_pos.y - hips_y).abs() * 1.15).max(0.0)
        } else {
            (head_pos.y - 1.45).max(0.0)
        }
    };

    let body_h = (head_pos.y - foot_y).clamp(0.40, 3.0);
    let anchor_x = humanoid
        .get(&HumanoidBone::Hips)
        .and_then(|&i| world.get(i).map(|m| (m.w_axis.x + head_pos.x) * 0.5))
        .filter(|x| x.is_finite())
        .unwrap_or(head_pos.x);
    let anchor_z = humanoid
        .get(&HumanoidBone::Hips)
        .and_then(|&i| world.get(i).map(|m| (m.w_axis.z + head_pos.z) * 0.5))
        .filter(|z| z.is_finite())
        .unwrap_or(head_pos.z);

    let plausible_min = Vec3::new(
        anchor_x - 0.65 * body_h,
        foot_y - 0.10 * body_h,
        anchor_z - 0.55 * body_h,
    );
    let plausible_max = Vec3::new(
        anchor_x + 0.65 * body_h,
        head_pos.y + 0.35 * body_h,
        anchor_z + 0.55 * body_h,
    );
    Some((plausible_min, plausible_max, body_h))
}

fn estimate_eye_world_pos(
    humanoid: &HashMap<HumanoidBone, usize>,
    world: &[Mat4],
    bounds_min: Vec3,
    bounds_max: Vec3,
) -> Vec3 {
    let bone_pos = |bone: HumanoidBone| -> Option<Vec3> {
        let &node_idx = humanoid.get(&bone)?;
        let pos = world.get(node_idx)?.w_axis.truncate();
        pos.is_finite().then_some(pos)
    };

    match (
        bone_pos(HumanoidBone::LeftEye),
        bone_pos(HumanoidBone::RightEye),
    ) {
        (Some(left), Some(right)) => (left + right) * 0.5,
        (Some(eye), None) | (None, Some(eye)) => eye,
        (None, None) => {
            if let Some(head) = bone_pos(HumanoidBone::Head) {
                let head_top_gap = (bounds_max.y - head.y).clamp(0.0, 0.35);
                Vec3::new(head.x, head.y + head_top_gap * 0.35, head.z)
            } else {
                Vec3::new(
                    (bounds_min.x + bounds_max.x) * 0.5,
                    bounds_min.y + (bounds_max.y - bounds_min.y) * 0.78,
                    (bounds_min.z + bounds_max.z) * 0.5,
                )
            }
        }
    }
}

fn compute_framing(
    calibration: &RigCalibration,
    nodes: &[VrmNode],
    topo_order: &[usize],
    humanoid: &HashMap<HumanoidBone, usize>,
    skins: &[VrmSkin],
    materials: &[VrmMaterial],
    primitives: &[VrmPrimitive],
) -> VrmCameraFraming {
    let fov_y_rad = 32.0_f32.to_radians();
    let has_eye_bones = calibration.bone_nodes[HumanoidBone::LeftEye.index()].is_some()
        || calibration.bone_nodes[HumanoidBone::RightEye.index()].is_some();
    let default_pose = avatar_pose_to_normalized_pose(&AvatarPose::default(), has_eye_bones);
    let mut local_trans = vec![Vec3::ZERO; nodes.len()];
    let mut local_rots = vec![Quat::IDENTITY; nodes.len()];
    let mut world = vec![Mat4::IDENTITY; nodes.len()];
    calibration.apply_normalized_pose(
        nodes,
        topo_order,
        &default_pose,
        &mut local_trans,
        &mut local_rots,
        &mut world,
    );

    let plausible = estimate_plausible_humanoid_bounds(humanoid, &world);

    let mut all_min = Vec3::splat(f32::INFINITY);
    let mut all_max = Vec3::splat(f32::NEG_INFINITY);
    let mut has_all = false;

    let mut filtered_min = Vec3::splat(f32::INFINITY);
    let mut filtered_max = Vec3::splat(f32::NEG_INFINITY);
    let mut has_filtered = false;

    let mut record_point = |wp: Vec3| {
        if !wp.is_finite() {
            return;
        }
        all_min = all_min.min(wp);
        all_max = all_max.max(wp);
        has_all = true;

        if let Some((p_min, p_max, _)) = plausible
            && wp.x >= p_min.x
            && wp.x <= p_max.x
            && wp.y >= p_min.y
            && wp.y <= p_max.y
            && wp.z >= p_min.z
            && wp.z <= p_max.z
        {
            filtered_min = filtered_min.min(wp);
            filtered_max = filtered_max.max(wp);
            has_filtered = true;
        }
    };

    for prim in primitives {
        if let Some(mat) = materials.get(prim.material_index)
            && mat.base_color_factor[3] <= 0.01
        {
            continue;
        }

        let vert_count = prim.positions.len();
        if let Some(skin_idx) = prim.skin_index
            && let Some(skin) = skins.get(skin_idx)
            && prim.joints.len() == vert_count
            && prim.weights.len() == vert_count
        {
            let skin_mats: Vec<Mat4> = skin
                .joints
                .iter()
                .zip(skin.inverse_bind_matrices.iter())
                .map(|(&joint_node, &inv_bind)| world[joint_node] * inv_bind)
                .collect();

            for i in 0..vert_count {
                let p = Vec3::from_array(prim.positions[i]);
                let j = prim.joints[i];
                let w = prim.weights[i];
                let w_sum = w[0] + w[1] + w[2] + w[3];

                let wp = if w_sum > 1e-5 {
                    let mut acc_p = Vec3::ZERO;
                    for k in 0..4 {
                        let wk = w[k];
                        if wk <= 0.0 {
                            continue;
                        }
                        if let Some(&m) = skin_mats.get(j[k] as usize) {
                            acc_p += m.transform_point3(p) * wk;
                        }
                    }
                    acc_p
                } else {
                    let m = world
                        .get(prim.node_index)
                        .copied()
                        .unwrap_or(Mat4::IDENTITY);
                    m.transform_point3(p)
                };

                record_point(wp);
            }
        } else {
            let m = world
                .get(prim.node_index)
                .copied()
                .unwrap_or(Mat4::IDENTITY);
            for pos in &prim.positions {
                record_point(m.transform_point3(Vec3::from_array(*pos)));
            }
        }
    }

    let use_filtered = has_filtered
        && filtered_min.is_finite()
        && filtered_max.is_finite()
        && plausible
            .is_some_and(|(_, _, body_h)| (filtered_max.y - filtered_min.y) > 0.15 * body_h);

    let (min_v, max_v) = if use_filtered {
        (filtered_min, filtered_max)
    } else if has_all && all_min.is_finite() && all_max.is_finite() {
        (all_min, all_max)
    } else {
        let mut bone_min = Vec3::splat(f32::INFINITY);
        let mut bone_max = Vec3::splat(f32::NEG_INFINITY);
        let mut has_finite_bone = false;
        for &node_idx in humanoid.values() {
            if let Some(mat) = world.get(node_idx) {
                let bp = mat.w_axis.truncate();
                if bp.is_finite() {
                    bone_min = bone_min.min(bp);
                    bone_max = bone_max.max(bp);
                    has_finite_bone = true;
                }
            }
        }
        if has_finite_bone && bone_min.is_finite() && bone_max.is_finite() {
            (bone_min - Vec3::splat(0.15), bone_max + Vec3::splat(0.15))
        } else {
            (Vec3::new(-0.35, 0.0, -0.20), Vec3::new(0.35, 1.65, 0.20))
        }
    };

    let eye_world_pos = estimate_eye_world_pos(humanoid, &world, min_v, max_v);
    let framing =
        VrmCameraFraming::from_bounds(min_v, max_v, fov_y_rad).with_eye_world_pos(eye_world_pos);
    tracing::debug!(
        bounds_min = ?framing.bounds_min,
        bounds_max = ?framing.bounds_max,
        center = ?framing.center,
        half_extents = ?framing.half_extents,
        eye = ?framing.eye,
        eye_world_pos = ?framing.eye_world_pos,
        "computed VRM camera framing"
    );
    framing
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct VrmGpuVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct VrmGpuSkinAttr {
    pub joints: [u32; 4],
    pub weights: [f32; 4],
}

#[derive(Debug, Clone, Copy)]
pub struct VrmDrawChunk {
    pub material_index: usize,
    pub vertex_offset: u32,
    pub index_offset: u32,
    pub index_count: u32,
}

#[derive(Debug, Clone)]
pub struct VrmMorphPrimSpan {
    pub prim_index: usize,
    pub vertex_offset: u32,
    pub vertex_count: u32,
}

#[derive(Debug, Clone)]
pub struct VrmGpuStaticMesh {
    pub base_vertices: Vec<VrmGpuVertex>,
    pub skin_attrs: Vec<VrmGpuSkinAttr>,
    pub indices: Vec<u32>,
    pub opaque_chunks: Vec<VrmDrawChunk>,
    pub blend_chunks: Vec<VrmDrawChunk>,
    pub skin_matrix_offsets: Vec<u32>,
    pub node_matrix_offset: u32,
    pub total_matrix_count: usize,
    pub morph_spans: Vec<VrmMorphPrimSpan>,
}

#[derive(Debug, Clone)]
pub struct VrmMorphPatch {
    pub vertex_offset: u32,
    pub vertices: Vec<VrmGpuVertex>,
}

#[derive(Debug)]
pub struct VrmFrameSnapshot {
    pub model_id: u64,
    pub view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 4],
    pub skin_matrices: Vec<[[f32; 4]; 4]>,
    pub morph_patches: Arc<Vec<VrmMorphPatch>>,
    pub morph_revision: u64,
    pub total_vertex_count: usize,
    pub total_index_count: usize,
}

fn build_gpu_static_mesh(
    nodes: &[VrmNode],
    skins: &[VrmSkin],
    materials: &[VrmMaterial],
    primitives: &[VrmPrimitive],
) -> VrmGpuStaticMesh {
    let mut skin_matrix_offsets = Vec::with_capacity(skins.len());
    let mut offset = 0u32;
    for skin in skins {
        skin_matrix_offsets.push(offset);
        offset += skin.joints.len() as u32;
    }
    let node_matrix_offset = offset;
    let total_matrix_count = (node_matrix_offset as usize + nodes.len()).max(1);

    let total_verts: usize = primitives.iter().map(|p| p.positions.len()).sum();
    let total_indices: usize = primitives.iter().map(|p| p.indices.len()).sum();
    let mut base_vertices = Vec::with_capacity(total_verts);
    let mut skin_attrs = Vec::with_capacity(total_verts);
    let mut indices = Vec::with_capacity(total_indices);
    let mut opaque_chunks = Vec::new();
    let mut blend_chunks = Vec::new();
    let mut morph_spans = Vec::new();

    for (prim_index, prim) in primitives.iter().enumerate() {
        let vertex_offset = base_vertices.len() as u32;
        let index_offset = indices.len() as u32;
        let vert_count = prim.positions.len();

        let skin_info = prim
            .skin_index
            .and_then(|si| skins.get(si).map(|s| (si, s)))
            .filter(|(_, _)| prim.joints.len() == vert_count && prim.weights.len() == vert_count);
        let rigid_matrix_index =
            node_matrix_offset + (prim.node_index.min(nodes.len().saturating_sub(1)) as u32);
        let rigid_fallback = VrmGpuSkinAttr {
            joints: [rigid_matrix_index, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        };

        for i in 0..vert_count {
            base_vertices.push(VrmGpuVertex {
                position: prim.positions[i],
                normal: prim.normals[i],
                uv: prim.uvs[i],
            });

            let attr = if let Some((si, skin)) = skin_info {
                let j = prim.joints[i];
                let w = prim.weights[i];
                let w_sum = w[0] + w[1] + w[2] + w[3];
                if w_sum > 1e-5 && !skin.joints.is_empty() {
                    let base = skin_matrix_offsets[si];
                    let mut out_j = [0u32; 4];
                    let mut out_w = [0.0f32; 4];
                    let mut out_sum = 0.0f32;
                    for k in 0..4 {
                        if w[k] > 0.0 && (j[k] as usize) < skin.joints.len() {
                            out_j[k] = base + j[k] as u32;
                            out_w[k] = w[k];
                            out_sum += w[k];
                        }
                    }
                    if out_sum > 1e-5 {
                        VrmGpuSkinAttr {
                            joints: out_j,
                            weights: out_w,
                        }
                    } else {
                        rigid_fallback
                    }
                } else {
                    rigid_fallback
                }
            } else {
                rigid_fallback
            };
            skin_attrs.push(attr);
        }

        indices.extend_from_slice(&prim.indices);
        let chunk = VrmDrawChunk {
            material_index: prim.material_index,
            vertex_offset,
            index_offset,
            index_count: prim.indices.len() as u32,
        };
        let alpha_mode = materials
            .get(prim.material_index)
            .map(|m| m.alpha_mode)
            .unwrap_or(AlphaMode::Opaque);
        if alpha_mode == AlphaMode::Blend {
            blend_chunks.push(chunk);
        } else {
            opaque_chunks.push(chunk);
        }

        if !prim.morph_targets.is_empty() {
            morph_spans.push(VrmMorphPrimSpan {
                prim_index,
                vertex_offset,
                vertex_count: vert_count as u32,
            });
        }
    }

    VrmGpuStaticMesh {
        base_vertices,
        skin_attrs,
        indices,
        opaque_chunks,
        blend_chunks,
        skin_matrix_offsets,
        node_matrix_offset,
        total_matrix_count,
        morph_spans,
    }
}

/// CPU reference evaluator matching the WGSL GPU Linear Blend Skinning shader.
pub fn evaluate_skinned_vertices_reference(
    model: &VrmModel,
    snapshot: &VrmFrameSnapshot,
) -> Vec<VrmGpuVertex> {
    let mut vertices = model.gpu_mesh.base_vertices.clone();
    for patch in snapshot.morph_patches.iter() {
        let start = patch.vertex_offset as usize;
        let end = start.saturating_add(patch.vertices.len());
        if end <= vertices.len() {
            vertices[start..end].copy_from_slice(&patch.vertices);
        }
    }

    let mats: Vec<Mat4> = snapshot
        .skin_matrices
        .iter()
        .map(Mat4::from_cols_array_2d)
        .collect();

    for (v, attr) in vertices.iter_mut().zip(model.gpu_mesh.skin_attrs.iter()) {
        let p = Vec4::new(v.position[0], v.position[1], v.position[2], 1.0);
        let n = Vec4::new(v.normal[0], v.normal[1], v.normal[2], 0.0);
        let mut world_pos = Vec3::ZERO;
        let mut world_norm = Vec3::ZERO;
        for k in 0..4 {
            let w = attr.weights[k];
            if w > 0.0 {
                let m = mats[attr.joints[k] as usize];
                world_pos += (m * p).truncate() * w;
                world_norm += (m * n).truncate() * w;
            }
        }
        let norm_len = world_norm.length();
        let final_norm = if norm_len > 1e-6 {
            world_norm / norm_len
        } else {
            Vec3::Z
        };
        v.position = world_pos.to_array();
        v.normal = final_norm.to_array();
    }

    vertices
}

pub fn map_pose_to_expressions(
    pose: &AvatarPose,
    has_eye_bones: bool,
) -> HashMap<ExpressionKey, f32> {
    let w = &pose.emotion_weights;
    let mut map = HashMap::new();

    map.insert(
        ExpressionKey::Happy,
        (w.happy + w.excited * 0.9 + w.playful * 0.65).clamp(0.0, 1.0),
    );
    map.insert(
        ExpressionKey::Surprised,
        (w.surprised + w.excited * 0.25).clamp(0.0, 1.0),
    );
    map.insert(
        ExpressionKey::Sad,
        (w.sad + w.concerned * 0.65).clamp(0.0, 1.0),
    );
    map.insert(
        ExpressionKey::Relaxed,
        (w.playful * 0.45 + w.neutral * 0.15).clamp(0.0, 1.0),
    );
    map.insert(
        ExpressionKey::Angry,
        (w.focused * 0.25 + w.confused * 0.20).clamp(0.0, 1.0),
    );
    map.insert(ExpressionKey::Blink, pose.blink.clamp(0.0, 1.0));

    map.insert(ExpressionKey::Aa, pose.vowels.aa.clamp(0.0, 1.0));
    map.insert(ExpressionKey::Ih, pose.vowels.ih.clamp(0.0, 1.0));
    map.insert(ExpressionKey::Ou, pose.vowels.ou.clamp(0.0, 1.0));
    map.insert(ExpressionKey::Ee, pose.vowels.ee.clamp(0.0, 1.0));
    map.insert(ExpressionKey::Oh, pose.vowels.oh.clamp(0.0, 1.0));

    if !has_eye_bones {
        map.insert(
            ExpressionKey::LookRight,
            pose.eye_x.max(0.0).clamp(0.0, 1.0),
        );
        map.insert(
            ExpressionKey::LookLeft,
            (-pose.eye_x).max(0.0).clamp(0.0, 1.0),
        );
        map.insert(ExpressionKey::LookUp, pose.eye_y.max(0.0).clamp(0.0, 1.0));
        map.insert(
            ExpressionKey::LookDown,
            (-pose.eye_y).max(0.0).clamp(0.0, 1.0),
        );
    }

    map
}

#[derive(Debug)]
pub struct VrmRigState {
    current_tail: Vec<Vec3>,
    prev_tail: Vec<Vec3>,
    initialized: bool,
    last_morph_weights: Vec<Vec<f32>>,
    cached_morph_patches: Arc<Vec<VrmMorphPatch>>,
    morph_revision: u64,
    latest: Arc<VrmFrameSnapshot>,
    scratch_local_trans: Vec<Vec3>,
    scratch_local_rots: Vec<Quat>,
    scratch_world: Vec<Mat4>,
    scratch_skin_matrices: Vec<[[f32; 4]; 4]>,
    scratch_morph_weights: Vec<Vec<f32>>,
    scratch_morphed_pos: Vec<[f32; 3]>,
    scratch_morphed_norm: Vec<[f32; 3]>,
}

impl VrmRigState {
    pub fn new(model: &VrmModel) -> Self {
        let n = model.spring_joints.len();
        let node_count = model.nodes.len();
        let last_morph_weights: Vec<Vec<f32>> = model
            .gpu_mesh
            .morph_spans
            .iter()
            .map(|span| vec![0.0; model.primitives[span.prim_index].morph_targets.len()])
            .collect();
        let scratch_morph_weights = last_morph_weights.clone();
        let mut state = Self {
            current_tail: vec![Vec3::ZERO; n],
            prev_tail: vec![Vec3::ZERO; n],
            initialized: false,
            last_morph_weights,
            cached_morph_patches: Arc::new(Vec::new()),
            morph_revision: 0,
            latest: Arc::new(VrmFrameSnapshot {
                model_id: model.id,
                view_proj: Mat4::IDENTITY.to_cols_array_2d(),
                camera_pos: [0.0, 0.0, 1.0, 1.0],
                skin_matrices: Vec::new(),
                morph_patches: Arc::new(Vec::new()),
                morph_revision: 0,
                total_vertex_count: model.gpu_mesh.base_vertices.len(),
                total_index_count: model.gpu_mesh.indices.len(),
            }),
            scratch_local_trans: vec![Vec3::ZERO; node_count],
            scratch_local_rots: vec![Quat::IDENTITY; node_count],
            scratch_world: vec![Mat4::IDENTITY; node_count],
            scratch_skin_matrices: Vec::with_capacity(model.gpu_mesh.total_matrix_count),
            scratch_morph_weights,
            scratch_morphed_pos: Vec::new(),
            scratch_morphed_norm: Vec::new(),
        };
        let _ = state.evaluate(model, &AvatarPose::default(), 1.0 / 60.0, 260.0 / 320.0);
        state
    }

    pub fn latest_snapshot(&self) -> Arc<VrmFrameSnapshot> {
        Arc::clone(&self.latest)
    }

    fn ensure_scratch_buffers(&mut self, model: &VrmModel) {
        let node_count = model.nodes.len();
        if self.scratch_local_trans.len() != node_count {
            self.scratch_local_trans.resize(node_count, Vec3::ZERO);
        }
        if self.scratch_local_rots.len() != node_count {
            self.scratch_local_rots.resize(node_count, Quat::IDENTITY);
        }
        if self.scratch_world.len() != node_count {
            self.scratch_world.resize(node_count, Mat4::IDENTITY);
        }

        let span_count = model.gpu_mesh.morph_spans.len();
        if self.last_morph_weights.len() != span_count {
            self.last_morph_weights = model
                .gpu_mesh
                .morph_spans
                .iter()
                .map(|span| vec![0.0; model.primitives[span.prim_index].morph_targets.len()])
                .collect();
        }
        if self.scratch_morph_weights.len() != span_count {
            self.scratch_morph_weights = model
                .gpu_mesh
                .morph_spans
                .iter()
                .map(|span| vec![0.0; model.primitives[span.prim_index].morph_targets.len()])
                .collect();
        }
        for (span_idx, span) in model.gpu_mesh.morph_spans.iter().enumerate() {
            let target_len = model.primitives[span.prim_index].morph_targets.len();
            if self.last_morph_weights[span_idx].len() != target_len {
                self.last_morph_weights[span_idx].resize(target_len, 0.0);
            }
            if self.scratch_morph_weights[span_idx].len() != target_len {
                self.scratch_morph_weights[span_idx].resize(target_len, 0.0);
            }
        }
    }

    pub(crate) fn evaluate_normalized_worlds(
        &mut self,
        model: &VrmModel,
        pose: &NormalizedPose,
        dt_sec: f32,
    ) -> &[Mat4] {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.05)
        } else {
            0.0
        };

        self.ensure_scratch_buffers(model);
        model.calibration.apply_normalized_pose(
            &model.nodes,
            &model.topo_order,
            pose,
            &mut self.scratch_local_trans,
            &mut self.scratch_local_rots,
            &mut self.scratch_world,
        );

        // SpringBone Verlet Step
        if !model.spring_joints.is_empty() {
            self.step_spring_bones(model, dt);
            let root_mat = Mat4::from_quat(model.calibration.root_facing_rot);
            evaluate_world_matrices(
                &model.nodes,
                &model.topo_order,
                root_mat,
                &self.scratch_local_trans,
                &self.scratch_local_rots,
                &mut self.scratch_world,
            );
        }

        &self.scratch_world
    }

    #[cfg(test)]
    pub(crate) fn evaluate_pose_worlds(
        &mut self,
        model: &VrmModel,
        pose: &AvatarPose,
        dt_sec: f32,
    ) -> Vec<Mat4> {
        let has_eye_bones = model.calibration.bone_nodes[HumanoidBone::LeftEye.index()].is_some()
            || model.calibration.bone_nodes[HumanoidBone::RightEye.index()].is_some();
        let norm_pose = avatar_pose_to_normalized_pose(pose, has_eye_bones);
        self.evaluate_normalized_worlds(model, &norm_pose, dt_sec)
            .to_vec()
    }

    pub fn evaluate_normalized(
        &mut self,
        model: &VrmModel,
        pose: &NormalizedPose,
        dt_sec: f32,
        viewport_aspect: f32,
    ) -> Arc<VrmFrameSnapshot> {
        self.evaluate_normalized_worlds(model, pose, dt_sec);

        // Build compact skin + node matrices for GPU Linear Blend Skinning
        self.scratch_skin_matrices.clear();
        if self.scratch_skin_matrices.capacity() < model.gpu_mesh.total_matrix_count {
            self.scratch_skin_matrices
                .reserve(model.gpu_mesh.total_matrix_count - self.scratch_skin_matrices.capacity());
        }
        for skin in &model.skins {
            for (&joint_node, &inv_bind) in
                skin.joints.iter().zip(skin.inverse_bind_matrices.iter())
            {
                self.scratch_skin_matrices
                    .push((self.scratch_world[joint_node] * inv_bind).to_cols_array_2d());
            }
        }
        for &node_world in &self.scratch_world {
            self.scratch_skin_matrices.push(node_world.to_cols_array_2d());
        }
        if self.scratch_skin_matrices.is_empty() {
            self.scratch_skin_matrices
                .push(Mat4::IDENTITY.to_cols_array_2d());
        }

        // Expression & Lip-Sync Weight Mapping + Dirty-Tracked Morph Patches (zero HashMap allocs)
        for weights in &mut self.scratch_morph_weights {
            weights.fill(0.0);
        }
        for key in ExpressionKey::ALL {
            let raw_w = pose.expressions[key.index()];
            let active_w = if raw_w.is_finite() {
                raw_w.clamp(0.0, 1.0)
            } else {
                0.0
            };
            if active_w <= 0.001 {
                continue;
            }
            for b in &model.expr_morph_targets[key.index()] {
                if let Some(slot) = self
                    .scratch_morph_weights
                    .get_mut(b.span_idx)
                    .and_then(|v| v.get_mut(b.morph_idx))
                {
                    *slot = (*slot + b.weight * active_w).clamp(0.0, 1.0);
                }
            }
        }

        let mut morph_dirty = false;
        for (span_idx, span) in model.gpu_mesh.morph_spans.iter().enumerate() {
            let prim = &model.primitives[span.prim_index];
            for morph_idx in 0..prim.morph_targets.len() {
                let w = self.scratch_morph_weights[span_idx][morph_idx];
                let effective_w = if w > 0.001 { w } else { 0.0 };
                let last_w = &mut self.last_morph_weights[span_idx][morph_idx];
                if (effective_w - *last_w).abs() > 1e-4 {
                    morph_dirty = true;
                    *last_w = effective_w;
                }
            }
        }

        if morph_dirty {
            self.morph_revision = self.morph_revision.wrapping_add(1).max(1);
            let mut patches = Vec::with_capacity(model.gpu_mesh.morph_spans.len());
            for (span_idx, span) in model.gpu_mesh.morph_spans.iter().enumerate() {
                let prim = &model.primitives[span.prim_index];
                let vert_count = prim.positions.len();
                self.scratch_morphed_pos.clear();
                self.scratch_morphed_pos.extend_from_slice(&prim.positions);
                self.scratch_morphed_norm.clear();
                self.scratch_morphed_norm.extend_from_slice(&prim.normals);

                for (morph_idx, delta) in prim.morph_targets.iter().enumerate() {
                    let w = self.last_morph_weights[span_idx][morph_idx];
                    if w <= 0.001 {
                        continue;
                    }
                    for i in 0..vert_count {
                        self.scratch_morphed_pos[i][0] += delta.positions[i][0] * w;
                        self.scratch_morphed_pos[i][1] += delta.positions[i][1] * w;
                        self.scratch_morphed_pos[i][2] += delta.positions[i][2] * w;
                        self.scratch_morphed_norm[i][0] += delta.normals[i][0] * w;
                        self.scratch_morphed_norm[i][1] += delta.normals[i][1] * w;
                        self.scratch_morphed_norm[i][2] += delta.normals[i][2] * w;
                    }
                }

                let mut vertices = Vec::with_capacity(vert_count);
                for i in 0..vert_count {
                    vertices.push(VrmGpuVertex {
                        position: self.scratch_morphed_pos[i],
                        normal: self.scratch_morphed_norm[i],
                        uv: prim.uvs[i],
                    });
                }
                patches.push(VrmMorphPatch {
                    vertex_offset: span.vertex_offset,
                    vertices,
                });
            }
            self.cached_morph_patches = Arc::new(patches);
        }

        // Camera View-Projection (glam::Mat4::perspective_rh uses [0, 1] depth for wgpu)
        let cam = model.framing.camera_for_aspect(viewport_aspect);

        let snapshot = Arc::new(VrmFrameSnapshot {
            model_id: model.id,
            view_proj: cam.view_proj.to_cols_array_2d(),
            camera_pos: Vec4::from((cam.eye, 1.0)).to_array(),
            skin_matrices: self.scratch_skin_matrices.clone(),
            morph_patches: Arc::clone(&self.cached_morph_patches),
            morph_revision: self.morph_revision,
            total_vertex_count: model.gpu_mesh.base_vertices.len(),
            total_index_count: model.gpu_mesh.indices.len(),
        });
        self.latest = Arc::clone(&snapshot);
        snapshot
    }

    pub fn evaluate(
        &mut self,
        model: &VrmModel,
        pose: &AvatarPose,
        dt_sec: f32,
        viewport_aspect: f32,
    ) -> Arc<VrmFrameSnapshot> {
        let has_eye_bones = model.calibration.bone_nodes[HumanoidBone::LeftEye.index()].is_some()
            || model.calibration.bone_nodes[HumanoidBone::RightEye.index()].is_some();
        let norm_pose = avatar_pose_to_normalized_pose(pose, has_eye_bones);
        self.evaluate_normalized(model, &norm_pose, dt_sec, viewport_aspect)
    }

    fn step_spring_bones(&mut self, model: &VrmModel, dt: f32) {
        if self.current_tail.len() != model.spring_joints.len() {
            self.current_tail = vec![Vec3::ZERO; model.spring_joints.len()];
            self.prev_tail = vec![Vec3::ZERO; model.spring_joints.len()];
            self.initialized = false;
        }

        let world = &self.scratch_world;
        let local_rots = &mut self.scratch_local_rots;

        if !self.initialized {
            for (i, spec) in model.spring_joints.iter().enumerate() {
                let m = world[spec.node_index];
                let head = m.w_axis.truncate();
                let tail = head + m.transform_vector3(spec.bone_axis * spec.bone_length);
                self.current_tail[i] = tail;
                self.prev_tail[i] = tail;
            }
            self.initialized = true;
            return;
        }

        if dt <= 0.0 {
            return;
        }

        for (i, spec) in model.spring_joints.iter().enumerate() {
            let idx = spec.node_index;
            let parent_rot = match model.nodes[idx].parent {
                Some(p) => world[p].to_scale_rotation_translation().1,
                None => model.calibration.root_facing_rot,
            };
            let head = world[idx].w_axis.truncate();
            let rest_rot = parent_rot * local_rots[idx];
            let rest_dir = (rest_rot * spec.bone_axis).normalize_or_zero();

            let cur = self.current_tail[i];
            let prev = self.prev_tail[i];
            let inertia = (cur - prev) * (1.0 - spec.drag);
            let stiffness = rest_dir * (spec.stiffness * dt);
            let gravity = spec.gravity_dir * (spec.gravity_power * dt);

            let mut next_tail = cur + inertia + stiffness + gravity;
            let dir = next_tail - head;
            let dir_norm = if dir.length_squared() > 1e-8 {
                dir.normalize()
            } else {
                rest_dir
            };
            next_tail = head + dir_norm * spec.bone_length;

            self.prev_tail[i] = cur;
            self.current_tail[i] = next_tail;

            if rest_dir.length_squared() > 1e-8 && dir_norm.length_squared() > 1e-8 {
                let delta_world = Quat::from_rotation_arc(rest_dir, dir_norm);
                let new_world_rot = (delta_world * rest_rot).normalize();
                local_rots[idx] = (parent_rot.inverse() * new_world_rot).normalize();
            }
        }
    }
}

pub(crate) fn evaluate_world_matrices(
    nodes: &[VrmNode],
    topo_order: &[usize],
    root_mat: Mat4,
    local_trans: &[Vec3],
    local_rots: &[Quat],
    world: &mut [Mat4],
) {
    for &idx in topo_order {
        let node = &nodes[idx];
        let local_mat =
            Mat4::from_scale_rotation_translation(node.scale, local_rots[idx], local_trans[idx]);
        world[idx] = match node.parent {
            Some(p) => world[p] * local_mat,
            None => root_mat * local_mat,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avatar::lipsync::VowelWeights;
    use crate::avatar::state::EmotionWeights;

    fn build_synthetic_vrm_glb(version: VrmVersion) -> Vec<u8> {
        // 13 nodes:
        // 0: Root, 1: Hips, 2: Spine, 3: Chest, 4: Neck, 5: Head,
        // 6: LeftEye, 7: RightEye, 8: LeftUpperArm, 9: RightUpperArm,
        // 10: HairRoot, 11: HairTip, 12: MeshNode
        let mut bin = Vec::<u8>::new();

        // 1x1 white PNG
        let mut png_bytes = Vec::new();
        {
            let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
            let mut cursor = std::io::Cursor::new(&mut png_bytes);
            img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
        }
        let img_offset = bin.len();
        bin.extend_from_slice(&png_bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let img_len = png_bytes.len();

        // Triangle positions (3 vertices)
        let positions: [[f32; 3]; 3] = [[0.0, 1.4, 0.0], [0.2, 1.4, 0.0], [0.0, 1.6, 0.0]];
        let pos_offset = bin.len();
        for p in positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        // Normals
        let normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
        let norm_offset = bin.len();
        for n in normals {
            for f in n {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        // UVs
        let uvs: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let uv_offset = bin.len();
        for uv in uvs {
            for f in uv {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        // Indices (u16)
        let indices: [u16; 3] = [0, 1, 2];
        let idx_offset = bin.len();
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        // Morph target 0 (Aa): +0.1 in Y on all vertices
        let morph_aa: [[f32; 3]; 3] = [[0.0, 0.1, 0.0]; 3];
        let morph_aa_offset = bin.len();
        for p in morph_aa {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        // Morph target 1 (Happy): +0.05 in X on all vertices
        let morph_happy: [[f32; 3]; 3] = [[0.05, 0.0, 0.0]; 3];
        let morph_happy_offset = bin.len();
        for p in morph_happy {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        let vrm_ext = match version {
            VrmVersion::Vrm0 => serde_json::json!({
                "VRM": {
                    "meta": { "title": "TestVrm0" },
                    "humanoid": {
                        "humanBones": [
                            { "bone": "hips", "node": 1 },
                            { "bone": "spine", "node": 2 },
                            { "bone": "chest", "node": 3 },
                            { "bone": "neck", "node": 4 },
                            { "bone": "head", "node": 5 },
                            { "bone": "leftEye", "node": 6 },
                            { "bone": "rightEye", "node": 7 },
                            { "bone": "leftUpperArm", "node": 8 },
                            { "bone": "rightUpperArm", "node": 9 }
                        ]
                    },
                    "blendShapeMaster": {
                        "blendShapeGroups": [
                            {
                                "presetName": "a",
                                "binds": [{ "mesh": 0, "index": 0, "weight": 100.0 }]
                            },
                            {
                                "presetName": "joy",
                                "binds": [{ "mesh": 0, "index": 1, "weight": 80.0 }]
                            }
                        ]
                    },
                    "secondaryAnimation": {
                        "boneGroups": [
                            {
                                "stiffiness": 1.2,
                                "dragForce": 0.4,
                                "gravityPower": 0.2,
                                "gravityDir": { "x": 0.0, "y": -1.0, "z": 0.0 },
                                "bones": [10]
                            }
                        ]
                    },
                    "materialProperties": [
                        { "vectorProperties": { "_ShadeColor": [0.6, 0.55, 0.7, 1.0] } }
                    ]
                }
            }),
            VrmVersion::Vrm1 => serde_json::json!({
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "TestVrm1" },
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 1 },
                            "spine": { "node": 2 },
                            "chest": { "node": 3 },
                            "neck": { "node": 4 },
                            "head": { "node": 5 },
                            "leftEye": { "node": 6 },
                            "rightEye": { "node": 7 },
                            "leftUpperArm": { "node": 8 },
                            "rightUpperArm": { "node": 9 }
                        }
                    },
                    "expressions": {
                        "preset": {
                            "aa": { "morphTargetBinds": [{ "node": 12, "index": 0, "weight": 1.0 }] },
                            "happy": { "morphTargetBinds": [{ "node": 12, "index": 1, "weight": 0.8 }] }
                        }
                    }
                },
                "VRMC_springBone": {
                    "specVersion": "1.0",
                    "springs": [{
                        "joints": [
                            { "node": 10, "stiffness": 1.2, "dragForce": 0.4, "gravityPower": 0.2, "gravityDir": [0.0, -1.0, 0.0] }
                        ]
                    }]
                }
            }),
        };

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": if version == VrmVersion::Vrm0 { vec!["VRM"] } else { vec!["VRMC_vrm", "VRMC_springBone"] },
            "extensions": vrm_ext,
            "scene": 0,
            "scenes": [{ "nodes": [0, 12] }],
            "nodes": [
                { "children": [1] },
                { "translation": [0.0, 0.85, 0.0], "children": [2] },
                { "translation": [0.0, 0.15, 0.0], "children": [3] },
                { "translation": [0.0, 0.20, 0.0], "children": [4, 8, 9] },
                { "translation": [0.0, 0.12, 0.0], "children": [5] },
                { "translation": [0.0, 0.10, 0.0], "children": [6, 7, 10] },
                { "translation": if version == VrmVersion::Vrm0 { [-0.03, 0.05, -0.05] } else { [0.03, 0.05, 0.05] } },
                { "translation": if version == VrmVersion::Vrm0 { [0.03, 0.05, -0.05] } else { [-0.03, 0.05, 0.05] } },
                { "translation": if version == VrmVersion::Vrm0 { [-0.15, 0.0, 0.0] } else { [0.15, 0.0, 0.0] } },
                { "translation": if version == VrmVersion::Vrm0 { [0.15, 0.0, 0.0] } else { [-0.15, 0.0, 0.0] } },
                { "translation": [0.0, 0.05, -0.05], "children": [11] },
                { "translation": [0.0, -0.15, 0.0] },
                { "mesh": 0 }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": img_offset, "byteLength": img_len },
                { "buffer": 0, "byteOffset": pos_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": norm_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": uv_offset, "byteLength": 24 },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 },
                { "buffer": 0, "byteOffset": morph_aa_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": morph_happy_offset, "byteLength": 36 }
            ],
            "images": [{ "bufferView": 0, "mimeType": "image/png" }],
            "textures": [{ "source": 0 }],
            "materials": [{
                "pbrMetallicRoughness": {
                    "baseColorFactor": [1.0, 0.95, 0.95, 1.0],
                    "baseColorTexture": { "index": 0 }
                }
            }],
            "accessors": [
                { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 1.4, 0.0], "max": [0.2, 1.6, 0.0] },
                { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 3, "componentType": 5126, "count": 3, "type": "VEC2" },
                { "bufferView": 4, "componentType": 5123, "count": 3, "type": "SCALAR" },
                { "bufferView": 5, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 6, "componentType": 5126, "count": 3, "type": "VEC3" }
            ],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 },
                    "indices": 3,
                    "material": 0,
                    "targets": [
                        { "POSITION": 4 },
                        { "POSITION": 5 }
                    ]
                }]
            }]
        });

        let mut json_bytes = serde_json::to_vec(&json_doc).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }

        let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes()); // JSON
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes()); // BIN
        glb.extend_from_slice(&bin);
        glb
    }

    #[test]
    fn loads_vrm0_and_vrm1_synthetic_models() {
        let v0 = VrmModel::load_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm0))
            .expect("VRM 0.0 should load");
        assert_eq!(v0.version, VrmVersion::Vrm0);
        assert_eq!(v0.name, "TestVrm0");
        assert!(v0.humanoid.contains_key(&HumanoidBone::Head));
        assert!(v0.humanoid.contains_key(&HumanoidBone::LeftEye));
        assert_eq!(v0.textures.len(), 1);
        assert!((v0.expressions[&ExpressionKey::Happy][0].weight - 0.80).abs() < 1e-4);
        assert!(v0.framing.eye.z > v0.framing.target.z);

        let v1 = VrmModel::load_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm1))
            .expect("VRM 1.0 should load");
        assert_eq!(v1.version, VrmVersion::Vrm1);
        assert_eq!(v1.name, "TestVrm1");
        assert!(v1.humanoid.contains_key(&HumanoidBone::Head));
        assert!(v1.humanoid.contains_key(&HumanoidBone::RightUpperArm));
        assert!((v1.expressions[&ExpressionKey::Aa][0].weight - 1.0).abs() < 1e-4);
        assert!(v1.framing.eye.z > v1.framing.target.z);
    }

    #[test]
    fn gaze_direction_sign_matches_viewer_right_and_up_for_both_vrm0_and_vrm1() {
        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let model = VrmModel::load_from_bytes(&build_synthetic_vrm_glb(version)).unwrap();
            let mut rig = VrmRigState::new(&model);
            let pose = AvatarPose {
                head_yaw: 0.25,
                head_pitch: 0.20,
                eye_x: 0.8,
                eye_y: 0.6,
                ..Default::default()
            };

            let world = rig.evaluate_pose_worlds(&model, &pose, 1.0 / 60.0);

            let head = model.humanoid[&HumanoidBone::Head];
            let left_eye = model.humanoid[&HumanoidBone::LeftEye];
            let left_arm = model.humanoid[&HumanoidBone::LeftUpperArm];
            let right_arm = model.humanoid[&HumanoidBone::RightUpperArm];

            let is_vrm1 = version == VrmVersion::Vrm1;
            let local_forward = if is_vrm1 { Vec3::Z } else { -Vec3::Z };
            let head_fwd = world[head].transform_vector3(local_forward).normalize();
            let eye_fwd = world[left_eye].transform_vector3(local_forward).normalize();

            assert!(
                head_fwd.x > 0.1 && head_fwd.y > 0.1 && head_fwd.z > 0.5,
                "{version:?} head forward should point +X/+Y/+Z, got {head_fwd:?}"
            );
            assert!(
                eye_fwd.x > head_fwd.x && eye_fwd.y > head_fwd.y,
                "{version:?} eye forward should lead head toward +X/+Y, got eye={eye_fwd:?}, head={head_fwd:?}"
            );

            let left_arm_local = if is_vrm1 { Vec3::X } else { -Vec3::X };
            let right_arm_local = if is_vrm1 { -Vec3::X } else { Vec3::X };
            let left_arm_world = world[left_arm]
                .transform_vector3(left_arm_local)
                .normalize();
            let right_arm_world = world[right_arm]
                .transform_vector3(right_arm_local)
                .normalize();
            assert!(
                left_arm_world.y < -0.7 && right_arm_world.y < -0.7,
                "{version:?} relaxed arms should point downward (y < -0.7), got left={left_arm_world:?}, right={right_arm_world:?}"
            );
        }
    }

    #[test]
    fn morph_target_lipsync_and_emotion_deform_vertices() {
        let model = VrmModel::load_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm0)).unwrap();
        let mut rig = VrmRigState::new(&model);

        let rest = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
        let rest_verts = evaluate_skinned_vertices_reference(&model, &rest);
        let active_pose = AvatarPose {
            vowels: VowelWeights {
                aa: 1.0,
                ..Default::default()
            },
            emotion_weights: EmotionWeights {
                happy: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let deformed = rig.evaluate(&model, &active_pose, 1.0 / 60.0, 1.0);
        let deformed_verts = evaluate_skinned_vertices_reference(&model, &deformed);

        let dx = deformed_verts[0].position[0] - rest_verts[0].position[0];
        let dy = deformed_verts[0].position[1] - rest_verts[0].position[1];
        assert!(
            dx.abs() > 0.03,
            "expected happy morph X displacement, got {dx}"
        );
        assert!(dy > 0.08, "expected aa morph Y displacement, got {dy}");
    }

    #[test]
    fn spring_bone_stays_finite_for_extreme_dt() {
        let model = VrmModel::load_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm1)).unwrap();
        let mut rig = VrmRigState::new(&model);
        let pose = AvatarPose {
            head_yaw: 0.3,
            body_sway: 0.7,
            ..Default::default()
        };
        for dt in [-1.0, 0.0, 100.0, f32::NAN, f32::INFINITY, 1.0 / 60.0] {
            let snap = rig.evaluate(&model, &pose, dt, 0.8);
            for mat in &snap.skin_matrices {
                for col in mat {
                    assert!(col.iter().all(|f| f.is_finite()));
                }
            }
            for v in evaluate_skinned_vertices_reference(&model, &snap) {
                assert!(v.position.iter().all(|f| f.is_finite()));
                assert!(v.normal.iter().all(|f| f.is_finite()));
            }
        }
    }

    fn build_skinned_and_rigid_vrm_glb() -> Vec<u8> {
        let mut bin = Vec::<u8>::new();

        // Skinned primitive: 4 vertices influenced by joints 0, 1, plus an out-of-range/zero-weight test vertex
        let skin_positions: [[f32; 3]; 4] = [
            [0.0, 0.0, 0.0],
            [0.2, 0.5, 0.1],
            [-0.2, 1.1, -0.1],
            [0.1, 1.5, 0.0],
        ];
        let skin_pos_offset = bin.len();
        for p in skin_positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        let skin_normals: [[f32; 3]; 4] = [
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.6, 0.8],
        ];
        let skin_norm_offset = bin.len();
        for n in skin_normals {
            for f in n {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        // JOINTS_0 (VEC4 UNSIGNED_SHORT)
        let joints: [[u16; 4]; 4] = [
            [0, 0, 0, 0],
            [0, 1, 0, 0],
            [1, 2, 0, 0],
            [99, 0, 0, 0], // out-of-range joint index with zero weight -> falls back to rigid node
        ];
        let joints_offset = bin.len();
        for j in joints {
            for u in j {
                bin.extend_from_slice(&u.to_le_bytes());
            }
        }

        // WEIGHTS_0 (VEC4 FLOAT)
        let weights: [[f32; 4]; 4] = [
            [1.0, 0.0, 0.0, 0.0],
            [0.3, 0.7, 0.0, 0.0],
            [0.4, 0.6, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
        ];
        let weights_offset = bin.len();
        for w in weights {
            for f in w {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        let skin_indices: [u16; 6] = [0, 1, 2, 1, 2, 3];
        let skin_idx_offset = bin.len();
        for i in skin_indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        // Inverse bind matrices for 3 joints (nodes 0, 1, 2)
        let inv_binds = [
            Mat4::from_translation(Vec3::new(0.0, -0.8, 0.0)),
            Mat4::from_translation(Vec3::new(0.0, -1.1, 0.0)) * Mat4::from_rotation_y(0.25),
            Mat4::from_translation(Vec3::new(0.0, -1.5, 0.0)),
        ];
        let ibm_offset = bin.len();
        for m in inv_binds {
            for f in m.to_cols_array() {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        // Rigid unskinned primitive (3 vertices on node 2 = Head)
        let rigid_positions: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [0.1, 0.1, 0.0], [-0.1, 0.1, 0.0]];
        let rigid_pos_offset = bin.len();
        for p in rigid_positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let rigid_normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
        let rigid_norm_offset = bin.len();
        for n in rigid_normals {
            for f in n {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let rigid_indices: [u16; 3] = [0, 1, 2];
        let rigid_idx_offset = bin.len();
        for i in rigid_indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "SkinnedAndRigidVrm" },
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 0 },
                            "spine": { "node": 1 },
                            "head": { "node": 2 }
                        }
                    }
                }
            },
            "scene": 0,
            "scenes": [{ "nodes": [0, 3] }],
            "nodes": [
                { "translation": [0.0, 0.8, 0.0], "children": [1] },
                { "translation": [0.0, 0.3, 0.0], "children": [2] },
                { "translation": [0.0, 0.4, 0.0], "mesh": 1 },
                { "mesh": 0, "skin": 0 }
            ],
            "skins": [{
                "joints": [0, 1, 2],
                "inverseBindMatrices": 5
            }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": skin_pos_offset, "byteLength": 48 },
                { "buffer": 0, "byteOffset": skin_norm_offset, "byteLength": 48 },
                { "buffer": 0, "byteOffset": joints_offset, "byteLength": 32 },
                { "buffer": 0, "byteOffset": weights_offset, "byteLength": 64 },
                { "buffer": 0, "byteOffset": skin_idx_offset, "byteLength": 12 },
                { "buffer": 0, "byteOffset": ibm_offset, "byteLength": 192 },
                { "buffer": 0, "byteOffset": rigid_pos_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": rigid_norm_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": rigid_idx_offset, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-0.2, 0.0, -0.1], "max": [0.2, 1.5, 0.1] },
                { "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" },
                { "bufferView": 2, "componentType": 5123, "count": 4, "type": "VEC4" },
                { "bufferView": 3, "componentType": 5126, "count": 4, "type": "VEC4" },
                { "bufferView": 4, "componentType": 5123, "count": 6, "type": "SCALAR" },
                { "bufferView": 5, "componentType": 5126, "count": 3, "type": "MAT4" },
                { "bufferView": 6, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-0.1, 0.0, 0.0], "max": [0.1, 0.1, 0.0] },
                { "bufferView": 7, "componentType": 5126, "count": 3, "type": "VEC3" },
                { "bufferView": 8, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ],
            "meshes": [
                {
                    "primitives": [{
                        "attributes": { "POSITION": 0, "NORMAL": 1, "JOINTS_0": 2, "WEIGHTS_0": 3 },
                        "indices": 4
                    }]
                },
                {
                    "primitives": [{
                        "attributes": { "POSITION": 6, "NORMAL": 7 },
                        "indices": 8
                    }]
                }
            ]
        });

        pack_test_glb(&json_doc, &bin)
    }

    #[test]
    fn gpu_skinning_matrices_match_cpu_reference_for_skinned_and_rigid_primitives() {
        let model = VrmModel::load_from_bytes(&build_skinned_and_rigid_vrm_glb())
            .expect("skinned+rigid VRM should load");
        assert_eq!(model.primitives.len(), 2);
        assert_eq!(model.skins.len(), 1);

        for attr in &model.gpu_mesh.skin_attrs {
            for k in 0..4 {
                if attr.weights[k] > 0.0 {
                    assert!(
                        (attr.joints[k] as usize) < model.gpu_mesh.total_matrix_count,
                        "joint index {} exceeds total_matrix_count {}",
                        attr.joints[k],
                        model.gpu_mesh.total_matrix_count
                    );
                }
            }
        }

        let mut rig = VrmRigState::new(&model);
        let pose = AvatarPose {
            head_yaw: 0.4,
            head_pitch: -0.25,
            head_roll: 0.15,
            body_sway: 0.35,
            breath: 0.8,
            ..Default::default()
        };

        let snap = rig.evaluate(&model, &pose, 1.0 / 60.0, 1.0);
        let gpu_ref = evaluate_skinned_vertices_reference(&model, &snap);
        let world = rig.evaluate_pose_worlds(&model, &pose, 1.0 / 60.0);

        let mut expected = Vec::new();
        for prim in &model.primitives {
            let vert_count = prim.positions.len();
            if let Some(si) = prim.skin_index
                && let Some(skin) = model.skins.get(si)
                && prim.joints.len() == vert_count
                && prim.weights.len() == vert_count
            {
                let skin_mats: Vec<Mat4> = skin
                    .joints
                    .iter()
                    .zip(skin.inverse_bind_matrices.iter())
                    .map(|(&jn, &ib)| world[jn] * ib)
                    .collect();
                for i in 0..vert_count {
                    let p = Vec3::from_array(prim.positions[i]);
                    let n = Vec3::from_array(prim.normals[i]);
                    let j = prim.joints[i];
                    let w = prim.weights[i];
                    let mut acc_p = Vec3::ZERO;
                    let mut acc_n = Vec3::ZERO;
                    let mut used_w = 0.0f32;
                    for k in 0..4 {
                        if w[k] > 0.0
                            && let Some(&m) = skin_mats.get(j[k] as usize)
                        {
                            acc_p += m.transform_point3(p) * w[k];
                            acc_n += m.transform_vector3(n) * w[k];
                            used_w += w[k];
                        }
                    }
                    if used_w <= 1e-5 {
                        let m = world[prim.node_index];
                        acc_p = m.transform_point3(p);
                        acc_n = m.transform_vector3(n);
                    }
                    let final_n = if acc_n.length_squared() > 1e-12 {
                        acc_n.normalize()
                    } else {
                        Vec3::Z
                    };
                    expected.push((acc_p, final_n));
                }
            } else {
                let m = world[prim.node_index];
                for i in 0..vert_count {
                    let p = Vec3::from_array(prim.positions[i]);
                    let n = Vec3::from_array(prim.normals[i]);
                    let wp = m.transform_point3(p);
                    let wn = m.transform_vector3(n);
                    let final_n = if wn.length_squared() > 1e-12 {
                        wn.normalize()
                    } else {
                        Vec3::Z
                    };
                    expected.push((wp, final_n));
                }
            }
        }

        assert_eq!(gpu_ref.len(), expected.len());
        for (idx, (actual, (exp_p, exp_n))) in gpu_ref.iter().zip(expected.iter()).enumerate() {
            let dp = (Vec3::from_array(actual.position) - *exp_p).length();
            let dn = (Vec3::from_array(actual.normal) - *exp_n).length();
            assert!(
                dp < 1e-5,
                "vertex {idx} position mismatch: gpu_ref={:?}, exp={exp_p:?}, diff={dp}",
                actual.position
            );
            assert!(
                dn < 1e-5,
                "vertex {idx} normal mismatch: gpu_ref={:?}, exp={exp_n:?}, diff={dn}",
                actual.normal
            );
        }
    }

    #[test]
    fn morph_dirty_tracking_skips_unchanged_frames_and_resets_to_rest() {
        let model = VrmModel::load_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm1)).unwrap();
        let mut rig = VrmRigState::new(&model);

        let idle1 = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
        assert_eq!(idle1.morph_revision, 0);
        let idle2 = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
        assert_eq!(idle2.morph_revision, 0);
        let rest_verts = evaluate_skinned_vertices_reference(&model, &idle2);

        let aa_pose = AvatarPose {
            vowels: VowelWeights {
                aa: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let active1 = rig.evaluate(&model, &aa_pose, 1.0 / 60.0, 1.0);
        let rev_after_aa = active1.morph_revision;
        assert!(rev_after_aa > 0);
        assert!(!active1.morph_patches.is_empty());
        let deformed_verts = evaluate_skinned_vertices_reference(&model, &active1);
        assert!(
            ((deformed_verts[0].position[1] - rest_verts[0].position[1]) - 0.1).abs() < 1e-5,
            "expected aa morph Y delta of +0.1"
        );

        let active2 = rig.evaluate(&model, &aa_pose, 1.0 / 60.0, 1.0);
        assert_eq!(
            active2.morph_revision, rev_after_aa,
            "identical morph pose should not increment morph_revision"
        );

        let reset = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
        assert!(
            reset.morph_revision > rev_after_aa,
            "returning morph weights to 0.0 must increment morph_revision"
        );
        assert!(!reset.morph_patches.is_empty());
        let reset_verts = evaluate_skinned_vertices_reference(&model, &reset);
        for (i, (r, init)) in reset_verts.iter().zip(rest_verts.iter()).enumerate() {
            let diff = (Vec3::from_array(r.position) - Vec3::from_array(init.position)).length();
            assert!(
                diff < 1e-5,
                "vertex {i} did not reset to rest position: diff={diff}"
            );
        }
    }

    #[test]
    fn rejects_invalid_and_non_vrm_inputs() {
        assert!(VrmModel::load_from_bytes(&[]).is_err());
        assert!(VrmModel::load_from_bytes(b"not a glb").is_err());

        // Minimal valid GLB without VRM/VRMC_vrm extension
        let mut json_bytes =
            br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"external.bin","byteLength":4}]}"#
                .to_vec();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total = 12 + 8 + json_bytes.len();
        let mut glb = Vec::with_capacity(total);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        assert!(VrmModel::load_from_bytes(&glb).is_err());
    }

    fn build_full_body_synthetic_vrm_glb() -> Vec<u8> {
        let mut bin = Vec::<u8>::new();
        // Full-body triangle spanning x in [-0.25, 0.25], y in [0.0, 1.7], z in [-0.1, 0.1]
        let positions: [[f32; 3]; 3] = [[-0.25, 0.0, -0.1], [0.25, 0.0, 0.1], [0.0, 1.7, 0.0]];
        let pos_offset = bin.len();
        for p in positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let indices: [u16; 3] = [0, 1, 2];
        let idx_offset = bin.len();
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "FullBodyTestVrm1" },
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 0 },
                            "head": { "node": 1 }
                        }
                    }
                }
            },
            "scene": 0,
            "scenes": [{ "nodes": [0, 2] }],
            "nodes": [
                { "translation": [0.0, 0.85, 0.0], "children": [1] },
                { "translation": [0.0, 0.70, 0.0] },
                { "mesh": 0 }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-0.25, 0.0, -0.1], "max": [0.25, 1.7, 0.1] },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1
                }]
            }]
        });

        let mut json_bytes = serde_json::to_vec(&json_doc).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }

        let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);
        glb
    }

    #[test]
    fn full_body_projection_contain_fits_across_aspect_ratios() {
        let min_b = Vec3::new(-0.28, 0.0, -0.15);
        let max_b = Vec3::new(0.28, 1.70, 0.15);
        let framing = VrmCameraFraming::from_bounds(min_b, max_b, 32.0_f32.to_radians());

        let corners = [
            Vec3::new(min_b.x, min_b.y, min_b.z),
            Vec3::new(max_b.x, min_b.y, min_b.z),
            Vec3::new(min_b.x, max_b.y, min_b.z),
            Vec3::new(max_b.x, max_b.y, min_b.z),
            Vec3::new(min_b.x, min_b.y, max_b.z),
            Vec3::new(max_b.x, min_b.y, max_b.z),
            Vec3::new(min_b.x, max_b.y, max_b.z),
            Vec3::new(max_b.x, max_b.y, max_b.z),
        ];

        let viewports = [
            ("portrait", 260.0_f32 / 320.0),
            ("narrow", 140.0_f32 / 500.0),
            ("square", 400.0_f32 / 400.0),
            ("wide_landscape", 900.0_f32 / 300.0),
        ];

        for (label, aspect) in viewports {
            let cam = framing.camera_for_aspect(aspect);
            let mut max_ndc_x = 0.0_f32;
            let mut max_ndc_y = 0.0_f32;

            for corner in corners {
                let clip = cam.view_proj * Vec4::from((corner, 1.0));
                assert!(
                    clip.w > 0.0,
                    "{label}: expected clip.w > 0 for corner {corner:?}, got {}",
                    clip.w
                );
                let ndc = clip.truncate() / clip.w;
                assert!(
                    ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0 && ndc.z >= 0.0 && ndc.z <= 1.0,
                    "{label}: corner {corner:?} out of NDC bounds: {ndc:?}"
                );
                max_ndc_x = max_ndc_x.max(ndc.x.abs());
                max_ndc_y = max_ndc_y.max(ndc.y.abs());
            }

            if label == "narrow" {
                assert!(
                    max_ndc_x > 0.85,
                    "{label}: expected width-constrained fit (max_ndc_x > 0.85), got {max_ndc_x}"
                );
            } else {
                assert!(
                    max_ndc_y > 0.85,
                    "{label}: expected height-constrained fit (max_ndc_y > 0.85), got {max_ndc_y}"
                );
            }
        }
    }

    #[test]
    fn full_body_synthetic_vrm_frames_entire_height() {
        let model = VrmModel::load_from_bytes(&build_full_body_synthetic_vrm_glb())
            .expect("full-body synthetic VRM should load");
        assert!(
            model.framing.bounds_min.y <= 0.05,
            "expected bounds_min.y <= 0.05, got {}",
            model.framing.bounds_min.y
        );
        assert!(
            model.framing.bounds_max.y >= 1.65,
            "expected bounds_max.y >= 1.65, got {}",
            model.framing.bounds_max.y
        );
        assert!(
            (model.framing.target.y - 0.85).abs() < 0.05,
            "expected target.y near 0.85, got {}",
            model.framing.target.y
        );
    }

    #[test]
    fn camera_for_aspect_handles_degenerate_aspects() {
        let framing = VrmCameraFraming::from_bounds(
            Vec3::new(-0.3, 0.0, -0.2),
            Vec3::new(0.3, 1.6, 0.2),
            32.0_f32.to_radians(),
        );
        for bad_aspect in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let cam = framing.camera_for_aspect(bad_aspect);
            assert!(cam.eye.is_finite());
            assert!(cam.target.is_finite());
            assert!(cam.view_proj.is_finite());
            assert!(
                cam.eye.z > cam.target.z,
                "expected eye.z > target.z for aspect {bad_aspect:?}"
            );
        }
    }

    fn pack_test_glb(json_doc: &Value, bin: &[u8]) -> Vec<u8> {
        let mut json_bytes = serde_json::to_vec(json_doc).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut padded_bin = bin.to_vec();
        while !padded_bin.len().is_multiple_of(4) {
            padded_bin.push(0);
        }

        let total_len = 12 + 8 + json_bytes.len() + 8 + padded_bin.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(padded_bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E4942u32.to_le_bytes());
        glb.extend_from_slice(&padded_bin);
        glb
    }

    fn build_arm_chain_vrm_glb(version: VrmVersion) -> Vec<u8> {
        let mut bin = Vec::<u8>::new();
        let positions: [[f32; 3]; 3] = [[-0.2, 0.0, 0.0], [0.2, 0.0, 0.0], [0.0, 1.65, 0.0]];
        let pos_offset = bin.len();
        for p in positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let indices: [u16; 3] = [0, 1, 2];
        let idx_offset = bin.len();
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        let q_l_upper = Quat::from_euler(glam::EulerRot::YXZ, 0.95, -0.80, 1.45).to_array();
        let q_l_lower = Quat::from_euler(glam::EulerRot::XYZ, 0.70, 0.50, -0.90).to_array();
        let q_r_upper = Quat::from_euler(glam::EulerRot::ZXY, -1.35, 0.85, -1.10).to_array();
        let q_r_lower = Quat::from_euler(glam::EulerRot::XYZ, -0.60, 0.80, 1.00).to_array();

        let sign = if version == VrmVersion::Vrm0 {
            -1.0
        } else {
            1.0
        };

        let vrm_ext = match version {
            VrmVersion::Vrm0 => serde_json::json!({
                "VRM": {
                    "meta": { "title": "ArmChainVrm0" },
                    "humanoid": {
                        "humanBones": [
                            { "bone": "hips", "node": 0 },
                            { "bone": "spine", "node": 1 },
                            { "bone": "chest", "node": 2 },
                            { "bone": "head", "node": 3 },
                            { "bone": "leftShoulder", "node": 4 },
                            { "bone": "leftUpperArm", "node": 5 },
                            { "bone": "leftLowerArm", "node": 6 },
                            { "bone": "leftHand", "node": 7 },
                            { "bone": "rightShoulder", "node": 8 },
                            { "bone": "rightUpperArm", "node": 9 },
                            { "bone": "rightLowerArm", "node": 10 },
                            { "bone": "rightHand", "node": 11 }
                        ]
                    }
                }
            }),
            VrmVersion::Vrm1 => serde_json::json!({
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "ArmChainVrm1" },
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 0 },
                            "spine": { "node": 1 },
                            "chest": { "node": 2 },
                            "head": { "node": 3 },
                            "leftShoulder": { "node": 4 },
                            "leftUpperArm": { "node": 5 },
                            "leftLowerArm": { "node": 6 },
                            "leftHand": { "node": 7 },
                            "rightShoulder": { "node": 8 },
                            "rightUpperArm": { "node": 9 },
                            "rightLowerArm": { "node": 10 },
                            "rightHand": { "node": 11 }
                        }
                    }
                }
            }),
        };

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": if version == VrmVersion::Vrm0 { vec!["VRM"] } else { vec!["VRMC_vrm"] },
            "extensions": vrm_ext,
            "scene": 0,
            "scenes": [{ "nodes": [0, 12] }],
            "nodes": [
                { "translation": [0.0, 0.85, 0.0], "children": [1] },
                { "translation": [0.0, 0.15, 0.0], "children": [2] },
                { "translation": [0.0, 0.25, 0.0], "children": [3, 4, 8] },
                { "translation": [0.0, 0.25, 0.0] },
                { "translation": [0.05 * sign, 0.0, 0.0], "children": [5] },
                { "translation": [0.12 * sign, 0.0, 0.0], "rotation": q_l_upper, "children": [6] },
                { "translation": [0.20, -0.18, 0.05], "rotation": q_l_lower, "children": [7] },
                { "translation": [0.18, -0.14, 0.08] },
                { "translation": [-0.05 * sign, 0.0, 0.0], "children": [9] },
                { "translation": [-0.12 * sign, 0.0, 0.0], "rotation": q_r_upper, "children": [10] },
                { "translation": [-0.20, -0.16, -0.06], "rotation": q_r_lower, "children": [11] },
                { "translation": [-0.16, -0.15, -0.05] },
                { "mesh": 0 }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-0.2, 0.0, 0.0], "max": [0.2, 1.65, 0.0] },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1
                }]
            }]
        });

        pack_test_glb(&json_doc, &bin)
    }

    #[test]
    fn non_identity_and_apose_arm_chains_stand_naturally_for_both_vrm_versions() {
        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let model = VrmModel::load_from_bytes(&build_arm_chain_vrm_glb(version))
                .expect("arm-chain VRM should load");
            let mut rig = VrmRigState::new(&model);
            let world = rig.evaluate_pose_worlds(&model, &AvatarPose::default(), 1.0 / 60.0);

            let lua = model.humanoid[&HumanoidBone::LeftUpperArm];
            let lla = model.humanoid[&HumanoidBone::LeftLowerArm];
            let lh = model.humanoid[&HumanoidBone::LeftHand];
            let rua = model.humanoid[&HumanoidBone::RightUpperArm];
            let rla = model.humanoid[&HumanoidBone::RightLowerArm];
            let rh = model.humanoid[&HumanoidBone::RightHand];

            let l_upper = (world[lla].w_axis.truncate() - world[lua].w_axis.truncate()).normalize();
            let r_upper = (world[rla].w_axis.truncate() - world[rua].w_axis.truncate()).normalize();
            assert!(
                l_upper.y < -0.85 && l_upper.x > 0.05,
                "{version:?} left upper arm should point down and +X, got {l_upper:?}"
            );
            assert!(
                r_upper.y < -0.85 && r_upper.x < -0.05,
                "{version:?} right upper arm should point down and -X, got {r_upper:?}"
            );

            let l_lower = (world[lh].w_axis.truncate() - world[lla].w_axis.truncate()).normalize();
            let r_lower = (world[rh].w_axis.truncate() - world[rla].w_axis.truncate()).normalize();
            assert!(
                l_lower.y < -0.80 && l_lower.z > 0.05,
                "{version:?} left lower arm should point down with forward bend, got {l_lower:?}"
            );
            assert!(
                r_lower.y < -0.80 && r_lower.z > 0.05,
                "{version:?} right lower arm should point down with forward bend, got {r_lower:?}"
            );
        }
    }

    #[test]
    fn anatomical_wave_raises_arm_and_oscillates_symmetrically() {
        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let model = VrmModel::load_from_bytes(&build_arm_chain_vrm_glb(version))
                .expect("arm-chain VRM should load");
            let mut rig = VrmRigState::new(&model);

            let rua = model.humanoid[&HumanoidBone::RightUpperArm];
            let rla = model.humanoid[&HumanoidBone::RightLowerArm];
            let rh = model.humanoid[&HumanoidBone::RightHand];

            let eval_phase = |rig: &mut VrmRigState, phase: f32| -> (Vec3, Vec3) {
                let pose = AvatarPose {
                    gesture_wave: 1.0,
                    gesture_wave_phase: phase,
                    ..Default::default()
                };
                let world = rig.evaluate_pose_worlds(&model, &pose, 1.0 / 60.0);
                let upper =
                    (world[rla].w_axis.truncate() - world[rua].w_axis.truncate()).normalize();
                let lower =
                    (world[rh].w_axis.truncate() - world[rla].w_axis.truncate()).normalize();
                (upper, lower)
            };

            let (upper_0, lower_0) = eval_phase(&mut rig, 0.0);
            let (upper_pos, lower_pos) = eval_phase(&mut rig, PI * 0.5);
            let (upper_neg, lower_neg) = eval_phase(&mut rig, PI * 1.5);

            for (label, upper, lower) in [
                ("0", upper_0, lower_0),
                ("pi/2", upper_pos, lower_pos),
                ("3pi/2", upper_neg, lower_neg),
            ] {
                assert!(
                    upper.y > 0.20 && upper.x < -0.40 && upper.z > 0.10,
                    "{version:?} phase {label}: right upper arm should be raised, got {upper:?}"
                );
                assert!(
                    lower.y > 0.75,
                    "{version:?} phase {label}: right lower arm should point upward, got {lower:?}"
                );
            }

            let offset_pos = lower_pos.x - lower_0.x;
            let offset_neg = lower_neg.x - lower_0.x;
            assert!(
                (lower_pos.x - lower_neg.x).abs() > 0.25 && offset_pos * offset_neg < 0.0,
                "{version:?} waving forearm should oscillate symmetrically around center: x0={}, x_pos={}, x_neg={}",
                lower_0.x,
                lower_pos.x,
                lower_neg.x
            );
        }
    }

    fn build_floor_outlier_vrm_glb() -> Vec<u8> {
        let mut bin = Vec::<u8>::new();
        // Mesh 0: body spanning y in [0.0, 1.65] plus a floor-outlier vertex at y = -1.2
        let mesh0_positions: [[f32; 3]; 4] = [
            [-0.25, 0.0, -0.1],
            [0.25, 0.0, 0.1],
            [0.0, 1.65, 0.0],
            [0.0, -1.2, 0.0],
        ];
        let pos0_offset = bin.len();
        for p in mesh0_positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let mesh0_indices: [u16; 6] = [0, 1, 2, 0, 1, 3];
        let idx0_offset = bin.len();
        for i in mesh0_indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        // Mesh 1: hidden transparent helper mesh at y = -2.0
        let mesh1_positions: [[f32; 3]; 3] =
            [[-0.4, -2.0, -0.4], [0.4, -2.0, 0.4], [0.0, -1.8, 0.0]];
        let pos1_offset = bin.len();
        for p in mesh1_positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let mesh1_indices: [u16; 3] = [0, 1, 2];
        let idx1_offset = bin.len();
        for i in mesh1_indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "FloorOutlierVrm" },
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 0 },
                            "head": { "node": 1 },
                            "leftFoot": { "node": 2 },
                            "rightFoot": { "node": 3 }
                        }
                    }
                }
            },
            "scene": 0,
            "scenes": [{ "nodes": [0, 4, 5] }],
            "nodes": [
                { "translation": [0.0, 0.85, 0.0], "children": [1, 2, 3] },
                { "translation": [0.0, 0.75, 0.0] },
                { "translation": [-0.12, -0.85, 0.0] },
                { "translation": [0.12, -0.85, 0.0] },
                { "mesh": 0 },
                { "mesh": 1 }
            ],
            "materials": [
                {
                    "pbrMetallicRoughness": { "baseColorFactor": [1.0, 1.0, 1.0, 1.0] }
                },
                {
                    "alphaMode": "BLEND",
                    "pbrMetallicRoughness": { "baseColorFactor": [1.0, 1.0, 1.0, 0.0] }
                }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos0_offset, "byteLength": 48 },
                { "buffer": 0, "byteOffset": idx0_offset, "byteLength": 12 },
                { "buffer": 0, "byteOffset": pos1_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": idx1_offset, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-0.25, -1.2, -0.1], "max": [0.25, 1.65, 0.1] },
                { "bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR" },
                { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-0.4, -2.0, -0.4], "max": [0.4, -1.8, 0.4] },
                { "bufferView": 3, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ],
            "meshes": [
                {
                    "primitives": [{
                        "attributes": { "POSITION": 0 },
                        "indices": 1,
                        "material": 0
                    }]
                },
                {
                    "primitives": [{
                        "attributes": { "POSITION": 2 },
                        "indices": 3,
                        "material": 1
                    }]
                }
            ]
        });

        pack_test_glb(&json_doc, &bin)
    }

    #[test]
    fn framing_filters_floor_outliers_and_transparent_meshes() {
        let model = VrmModel::load_from_bytes(&build_floor_outlier_vrm_glb())
            .expect("floor-outlier VRM should load");
        assert!(
            model.framing.bounds_min.y >= -0.05,
            "expected floor outliers/transparent meshes to be filtered, got bounds_min.y = {}",
            model.framing.bounds_min.y
        );
        assert!(
            (0.70..=0.95).contains(&model.framing.target.y),
            "expected framing target.y in 0.70..=0.95, got {}",
            model.framing.target.y
        );
    }

    #[test]
    fn eye_viewport_uv_projects_upper_eyes_for_vrm0_and_head_fallback() {
        // 1. Head-only fallback on full-body VRM 1.0
        let head_only_model = VrmModel::load_from_bytes(&build_full_body_synthetic_vrm_glb())
            .expect("full-body synthetic VRM should load");
        let (u_head, v_head) = head_only_model.framing.eye_viewport_uv(260.0 / 320.0);
        assert!(
            (u_head - 0.5).abs() < 0.05,
            "expected u near 0.5 for head-only VRM, got {u_head}"
        );
        assert!(
            v_head < 0.25,
            "expected v < 0.25 for full-body head-only VRM, got {v_head}"
        );

        // 2. Full-body VRM 0.0 with LeftEye and RightEye bones
        let mut bin = Vec::<u8>::new();
        let positions: [[f32; 3]; 3] = [[-0.25, 0.0, -0.1], [0.25, 0.0, 0.1], [0.0, 1.7, 0.0]];
        for p in positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let indices: [u16; 3] = [0, 1, 2];
        let idx_offset = bin.len();
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRM"],
            "extensions": {
                "VRM": {
                    "meta": { "title": "FullBodyEyeVrm0" },
                    "humanoid": {
                        "humanBones": [
                            { "bone": "hips", "node": 0 },
                            { "bone": "head", "node": 1 },
                            { "bone": "leftEye", "node": 2 },
                            { "bone": "rightEye", "node": 3 }
                        ]
                    }
                }
            },
            "scene": 0,
            "scenes": [{ "nodes": [0, 4] }],
            "nodes": [
                { "translation": [0.0, 0.85, 0.0], "children": [1] },
                { "translation": [0.0, 0.65, 0.0], "children": [2, 3] },
                { "translation": [-0.03, 0.08, 0.0] },
                { "translation": [0.03, 0.08, 0.0] },
                { "mesh": 0 }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-0.25, 0.0, -0.1], "max": [0.25, 1.7, 0.1] },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1
                }]
            }]
        });
        let vrm0_model = VrmModel::load_from_bytes(&pack_test_glb(&json_doc, &bin))
            .expect("full-body VRM 0.0 with eye bones should load");
        let (u_v0, v_v0) = vrm0_model.framing.eye_viewport_uv(260.0 / 320.0);
        assert!(
            (u_v0 - 0.5).abs() < 0.05,
            "expected u near 0.5 for VRM 0.0 eye bones, got {u_v0}"
        );
        assert!(
            v_v0 < 0.25,
            "expected v < 0.25 for VRM 0.0 eye bones, got {v_v0}"
        );

        // 3. Degenerate aspects remain finite and within clamped bounds
        for bad_aspect in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (u, v) = vrm0_model.framing.eye_viewport_uv(bad_aspect);
            assert!(u.is_finite() && (0.1..=0.9).contains(&u));
            assert!(v.is_finite() && (0.05..=0.85).contains(&v));
        }
    }

    fn build_chained_non_identity_vrm_glb(version: VrmVersion) -> Vec<u8> {
        let mut bin = Vec::<u8>::new();
        let positions: [[f32; 3]; 3] = [[-0.2, 0.0, 0.0], [0.2, 0.0, 0.0], [0.0, 1.6, 0.0]];
        let pos_offset = bin.len();
        for p in positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let indices: [u16; 3] = [0, 1, 2];
        let idx_offset = bin.len();
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        // Nodes:
        // 0: Root (non-identity rot)
        // 1: Hips
        // 2: IntermediateNonHumanoid (non-identity rot)
        // 3: Spine
        // 4: Chest
        // 5: LeftUpperArm (A-pose + non-identity rot)
        // 6: LeftLowerArm
        // 7: LeftHand
        // 8: LeftIndexProximal
        // 9: RightUpperArm
        // 10: RightLowerArm
        // 11: RightHand
        // 12: Head
        // 13: Jaw
        // 14: LeftThumbMetacarpal, 15: LeftThumbProximal, 16: LeftThumbDistal
        // 17: MeshNode
        let q_root = Quat::from_euler(glam::EulerRot::YXZ, 0.15, -0.05, 0.08).to_array();
        let q_hips = Quat::from_euler(glam::EulerRot::XYZ, 0.10, -0.20, 0.05).to_array();
        let q_inter = Quat::from_euler(glam::EulerRot::ZXY, -0.12, 0.18, -0.07).to_array();
        let q_spine = Quat::from_euler(glam::EulerRot::YXZ, 0.22, 0.11, -0.14).to_array();
        let q_chest = Quat::from_euler(glam::EulerRot::XYZ, -0.09, 0.15, 0.12).to_array();
        let q_lua = Quat::from_euler(glam::EulerRot::YXZ, 0.55, -0.45, 0.85).to_array();
        let q_lla = Quat::from_euler(glam::EulerRot::XYZ, 0.35, 0.25, -0.40).to_array();
        let q_lh = Quat::from_euler(glam::EulerRot::ZXY, -0.25, 0.30, 0.15).to_array();
        let q_lip = Quat::from_euler(glam::EulerRot::XYZ, 0.18, -0.22, 0.10).to_array();
        let q_rua = Quat::from_euler(glam::EulerRot::ZXY, -0.60, 0.40, -0.75).to_array();
        let q_rla = Quat::from_euler(glam::EulerRot::XYZ, -0.30, 0.45, 0.50).to_array();

        let sign = if version == VrmVersion::Vrm0 { -1.0 } else { 1.0 };

        let vrm_ext = match version {
            VrmVersion::Vrm0 => serde_json::json!({
                "VRM": {
                    "meta": { "title": "ChainedVrm0" },
                    "humanoid": {
                        "humanBones": [
                            { "bone": "hips", "node": 1 },
                            { "bone": "spine", "node": 3 },
                            { "bone": "chest", "node": 4 },
                            { "bone": "leftUpperArm", "node": 5 },
                            { "bone": "leftLowerArm", "node": 6 },
                            { "bone": "leftHand", "node": 7 },
                            { "bone": "leftIndexProximal", "node": 8 },
                            { "bone": "rightUpperArm", "node": 9 },
                            { "bone": "rightLowerArm", "node": 10 },
                            { "bone": "rightHand", "node": 11 },
                            { "bone": "head", "node": 12 },
                            { "bone": "jaw", "node": 13 },
                            { "bone": "leftThumbProximal", "node": 14 },
                            { "bone": "leftThumbIntermediate", "node": 15 },
                            { "bone": "leftThumbDistal", "node": 16 }
                        ]
                    }
                }
            }),
            VrmVersion::Vrm1 => serde_json::json!({
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "ChainedVrm1" },
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 1 },
                            "spine": { "node": 3 },
                            "chest": { "node": 4 },
                            "leftUpperArm": { "node": 5 },
                            "leftLowerArm": { "node": 6 },
                            "leftHand": { "node": 7 },
                            "leftIndexProximal": { "node": 8 },
                            "rightUpperArm": { "node": 9 },
                            "rightLowerArm": { "node": 10 },
                            "rightHand": { "node": 11 },
                            "head": { "node": 12 },
                            "jaw": { "node": 13 },
                            "leftThumbMetacarpal": { "node": 14 },
                            "leftThumbProximal": { "node": 15 },
                            "leftThumbDistal": { "node": 16 }
                        }
                    }
                }
            }),
        };

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": if version == VrmVersion::Vrm0 { vec!["VRM"] } else { vec!["VRMC_vrm"] },
            "extensions": vrm_ext,
            "scene": 0,
            "scenes": [{ "nodes": [0, 17] }],
            "nodes": [
                { "rotation": q_root, "children": [1] },
                { "translation": [0.0, 0.85, 0.0], "rotation": q_hips, "children": [2] },
                { "translation": [0.0, 0.05, 0.0], "rotation": q_inter, "children": [3] },
                { "translation": [0.0, 0.12, 0.0], "rotation": q_spine, "children": [4] },
                { "translation": [0.0, 0.20, 0.0], "rotation": q_chest, "children": [5, 9, 12] },
                { "translation": [0.15 * sign, 0.0, 0.0], "rotation": q_lua, "children": [6] },
                { "translation": [0.22, -0.10, 0.04], "rotation": q_lla, "children": [7] },
                { "translation": [0.20, -0.08, 0.03], "rotation": q_lh, "children": [8, 14] },
                { "translation": [0.05, 0.0, 0.0], "rotation": q_lip },
                { "translation": [-0.15 * sign, 0.0, 0.0], "rotation": q_rua, "children": [10] },
                { "translation": [-0.22, -0.10, -0.04], "rotation": q_rla, "children": [11] },
                { "translation": [-0.20, -0.08, -0.03] },
                { "translation": [0.0, 0.22, 0.0], "children": [13] },
                { "translation": [0.0, -0.04, 0.03] },
                { "translation": [0.02, -0.01, 0.02], "children": [15] },
                { "translation": [0.02, 0.0, 0.02], "children": [16] },
                { "translation": [0.02, 0.0, 0.02] },
                { "mesh": 0 }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-0.2, 0.0, 0.0], "max": [0.2, 1.6, 0.0] },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" }
            ],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0 },
                    "indices": 1
                }]
            }]
        });

        pack_test_glb(&json_doc, &bin)
    }

    #[test]
    fn rig_calibration_identity_tpose_and_chained_rotations_are_exact() {
        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let model = VrmModel::load_from_bytes(&build_chained_non_identity_vrm_glb(version))
                .expect("chained VRM should load");

            // Verify VRM 0.0 thumb remapping and Jaw parsing
            assert!(model.calibration.bone_nodes[HumanoidBone::Jaw.index()].is_some());
            assert_eq!(
                model.calibration.bone_nodes[HumanoidBone::LeftThumbMetacarpal.index()],
                Some(14)
            );
            assert_eq!(
                model.calibration.bone_nodes[HumanoidBone::LeftThumbProximal.index()],
                Some(15)
            );
            assert_eq!(
                model.calibration.bone_nodes[HumanoidBone::LeftThumbDistal.index()],
                Some(16)
            );

            let mut rig = VrmRigState::new(&model);

            // 1. Identity NormalizedPose puts arms in canonical T-pose (+X left, -X right)
            let identity_pose = NormalizedPose::default();
            let tpose_worlds = rig
                .evaluate_normalized_worlds(&model, &identity_pose, 1.0 / 60.0)
                .to_vec();

            let lua = model.calibration.bone_nodes[HumanoidBone::LeftUpperArm.index()].unwrap();
            let lla = model.calibration.bone_nodes[HumanoidBone::LeftLowerArm.index()].unwrap();
            let lh = model.calibration.bone_nodes[HumanoidBone::LeftHand.index()].unwrap();
            let rua = model.calibration.bone_nodes[HumanoidBone::RightUpperArm.index()].unwrap();
            let rla = model.calibration.bone_nodes[HumanoidBone::RightLowerArm.index()].unwrap();
            let rh = model.calibration.bone_nodes[HumanoidBone::RightHand.index()].unwrap();

            let l_upper_dir =
                (tpose_worlds[lla].w_axis.truncate() - tpose_worlds[lua].w_axis.truncate()).normalize();
            let l_lower_dir =
                (tpose_worlds[lh].w_axis.truncate() - tpose_worlds[lla].w_axis.truncate()).normalize();
            let r_upper_dir =
                (tpose_worlds[rla].w_axis.truncate() - tpose_worlds[rua].w_axis.truncate()).normalize();
            let r_lower_dir =
                (tpose_worlds[rh].w_axis.truncate() - tpose_worlds[rla].w_axis.truncate()).normalize();

            assert!((l_upper_dir - Vec3::X).length() < 1e-4, "{version:?} l_upper={l_upper_dir:?}");
            assert!((l_lower_dir - Vec3::X).length() < 1e-4, "{version:?} l_lower={l_lower_dir:?}");
            assert!((r_upper_dir - Vec3::NEG_X).length() < 1e-4, "{version:?} r_upper={r_upper_dir:?}");
            assert!((r_lower_dir - Vec3::NEG_X).length() < 1e-4, "{version:?} r_lower={r_lower_dir:?}");

            // 2. Chained normalized rotations compose identically:
            // world_rot(bone) = Q_hips * Q_spine * ... * Q_bone * B_tpose
            let q_hips = Quat::from_rotation_y(0.25);
            let q_spine = Quat::from_rotation_x(-0.18);
            let q_chest = Quat::from_rotation_z(0.14);
            let q_lua = Quat::from_rotation_z(-0.55);
            let q_lla = Quat::from_rotation_y(-0.42);
            let q_lh = Quat::from_rotation_x(0.30);
            let q_lip = Quat::from_rotation_z(-0.35);

            let mut pose = NormalizedPose::default();
            pose.set_bone(HumanoidBone::Hips, q_hips);
            pose.set_bone(HumanoidBone::Spine, q_spine);
            pose.set_bone(HumanoidBone::Chest, q_chest);
            pose.set_bone(HumanoidBone::LeftUpperArm, q_lua);
            pose.set_bone(HumanoidBone::LeftLowerArm, q_lla);
            pose.set_bone(HumanoidBone::LeftHand, q_lh);
            pose.set_bone(HumanoidBone::LeftIndexProximal, q_lip);

            let posed_worlds = rig
                .evaluate_normalized_worlds(&model, &pose, 1.0 / 60.0)
                .to_vec();

            let q_chain = q_hips * q_spine * q_chest * q_lua * q_lla * q_lh * q_lip;
            let lip_idx =
                model.calibration.bone_nodes[HumanoidBone::LeftIndexProximal.index()].unwrap();
            let actual_world_rot = posed_worlds[lip_idx].to_scale_rotation_translation().1.normalize();
            let expected_world_rot =
                (q_chain * model.calibration.bone_tpose_world[HumanoidBone::LeftIndexProximal.index()])
                    .normalize();
            assert!(
                actual_world_rot.abs_diff_eq(expected_world_rot, 1e-4),
                "{version:?} chained world rot mismatch: actual={actual_world_rot:?}, expected={expected_world_rot:?}"
            );

            // 3. hips_translation moves Hips in canonical world space (+X, +Y, +Z)
            let mut trans_pose = NormalizedPose::default();
            let delta = Vec3::new(0.12, -0.07, 0.25);
            trans_pose.hips_translation = delta;
            let trans_worlds = rig
                .evaluate_normalized_worlds(&model, &trans_pose, 1.0 / 60.0)
                .to_vec();
            let hips_idx = model.calibration.bone_nodes[HumanoidBone::Hips.index()].unwrap();
            let actual_delta =
                trans_worlds[hips_idx].w_axis.truncate() - tpose_worlds[hips_idx].w_axis.truncate();
            assert!(
                (actual_delta - delta).length() < 1e-4,
                "{version:?} hips_translation mismatch: actual={actual_delta:?}, expected={delta:?}"
            );

            // 4. Non-finite pose values stay finite and safe
            let mut bad_pose = NormalizedPose::default();
            bad_pose.bone_rotations[HumanoidBone::Head.index()] =
                Quat::from_xyzw(f32::NAN, f32::INFINITY, 0.0, 1.0);
            bad_pose.bone_mask = BoneMask::ALL;
            bad_pose.hips_translation = Vec3::new(f32::NAN, f32::NEG_INFINITY, 0.0);
            bad_pose.expressions[ExpressionKey::Happy.index()] = f32::NAN;
            let snap = rig.evaluate_normalized(&model, &bad_pose, f32::NAN, f32::NAN);
            for mat in &snap.skin_matrices {
                for col in mat {
                    assert!(col.iter().all(|f| f.is_finite()));
                }
            }
        }
    }
}
