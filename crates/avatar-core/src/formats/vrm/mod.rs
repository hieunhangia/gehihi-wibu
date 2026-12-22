pub mod spring;

use std::collections::{HashMap, VecDeque};
use std::f32::consts::PI;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use glam::{Mat4, Quat, Vec3};
use serde_json::Value;

use crate::formats::vrm::spring::parse_vrm_spring_system;
use crate::humanoid::{
    ExpressionKey, ExpressionMetadata, ExpressionOverrideType, HumanoidBone, LookAtRangeConfig,
    RigCalibration,
};
use crate::loader::AvatarFormatLoader;
use crate::model::{
    AlphaMode, AvatarFormat, AvatarMaterial, AvatarModel, AvatarNode, AvatarPrimitive, AvatarSkin,
    AvatarTexture, MorphBinding, SparseMorphDelta, SparseMorphTarget, build_expr_morph_targets,
    build_gpu_static_mesh, compute_eval_order, compute_fallback_normals, compute_framing,
    infer_blink_override_metadata, next_model_id,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VrmVersion {
    Vrm0,
    Vrm1,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VrmLoader;

impl AvatarFormatLoader for VrmLoader {
    fn format_name(&self) -> &'static str {
        "VRM"
    }

    fn supported_extensions(&self) -> &'static [&'static str] {
        &["vrm"]
    }

    fn can_load_path(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("vrm"))
    }

    fn load_from_path(&self, path: &Path) -> Result<AvatarModel> {
        load_vrm_from_path(path)
    }
}

pub fn load_vrm_from_path(path: &Path) -> Result<AvatarModel> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read VRM file {}", path.display()))?;
    load_vrm_from_bytes(&bytes)
}

pub fn load_vrm_from_bytes(bytes: &[u8]) -> Result<AvatarModel> {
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

    let format = match version {
        VrmVersion::Vrm0 => AvatarFormat::Vrm0,
        VrmVersion::Vrm1 => AvatarFormat::Vrm1,
    };

    let name = parse_model_name(extensions, version);
    let (nodes, topo_order) = parse_nodes(&gltf)?;
    let eval_order = compute_eval_order(&nodes);
    let humanoid = parse_humanoid(extensions, version, nodes.len());
    let mut calibration =
        RigCalibration::build(root_facing_rotation(version), &nodes, &topo_order, &humanoid);
    calibration.look_at = parse_look_at(extensions, version);
    let (expressions, mut expression_meta) = parse_expressions(&gltf, extensions, version);
    let (textures, texture_map) = parse_textures(&gltf, &buffers);
    let materials = parse_materials(&gltf, &root_json, extensions, version, &texture_map);
    let skins = parse_skins(&gltf, &buffers, nodes.len())?;
    let primitives = parse_primitives(&gltf, &buffers, materials.len(), skins.len())?;
    let spring_system = parse_vrm_spring_system(extensions, version, &nodes);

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
    let expr_morph_targets = build_expr_morph_targets(&expressions, &gpu_mesh.morph_spans);
    if version == VrmVersion::Vrm0 {
        infer_blink_override_metadata(
            &expr_morph_targets,
            &gpu_mesh.morph_spans,
            &mut expression_meta,
        );
    }
    calibration.expression_meta = expression_meta;

    Ok(AvatarModel {
        id: next_model_id(),
        name,
        format,
        nodes,
        topo_order,
        eval_order,
        has_append_bones: false,
        humanoid,
        calibration,
        expressions,
        expr_morph_targets,
        skins,
        materials,
        textures,
        primitives,
        spring_system,
        ik_chains: Vec::new(),
        framing,
        gpu_mesh,
    })
}

pub(crate) fn extract_buffers(gltf: &gltf::Gltf) -> Result<Vec<Vec<u8>>> {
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

pub(crate) fn parse_nodes(gltf: &gltf::Gltf) -> Result<(Vec<AvatarNode>, Vec<usize>)> {
    let count = gltf.document.nodes().len();
    let mut nodes: Vec<AvatarNode> = gltf
        .document
        .nodes()
        .map(|node| {
            let (t, r, s) = node.transform().decomposed();
            let children: Vec<usize> = node.children().map(|c| c.index()).collect();
            AvatarNode {
                name: node.name().unwrap_or("").to_string(),
                parent: None,
                children,
                translation: Vec3::from_array(t),
                rotation: Quat::from_xyzw(r[0], r[1], r[2], r[3]).normalize(),
                scale: Vec3::from_array(s),
                append: None,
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

fn parse_vrm1_override(val: Option<&Value>) -> ExpressionOverrideType {
    match val.and_then(Value::as_str).unwrap_or("none") {
        "block" => ExpressionOverrideType::Block,
        "blend" => ExpressionOverrideType::Blend,
        _ => ExpressionOverrideType::None,
    }
}

fn parse_look_at(
    extensions: &serde_json::Map<String, Value>,
    version: VrmVersion,
) -> LookAtRangeConfig {
    match version {
        VrmVersion::Vrm1 => {
            let Some(look_at) = extensions.get("VRMC_vrm").and_then(|v| v.get("lookAt")) else {
                return LookAtRangeConfig::default();
            };
            let output_scale = |field: &str, default_deg: f32| -> f32 {
                look_at
                    .get(field)
                    .and_then(|m| m.get("outputScale"))
                    .and_then(Value::as_f64)
                    .map(|v| v as f32)
                    .unwrap_or(default_deg)
            };
            LookAtRangeConfig::from_degrees(
                output_scale("rangeMapHorizontalOuter", 8.0),
                output_scale("rangeMapHorizontalInner", 8.0),
                output_scale("rangeMapVerticalUp", 10.0),
                output_scale("rangeMapVerticalDown", 10.0),
            )
        }
        VrmVersion::Vrm0 => {
            let Some(fp) = extensions.get("VRM").and_then(|v| v.get("firstPerson")) else {
                return LookAtRangeConfig::default();
            };
            let y_range = |field: &str, default_deg: f32| -> f32 {
                fp.get(field)
                    .and_then(|m| m.get("yRange"))
                    .and_then(Value::as_f64)
                    .map(|v| v as f32)
                    .unwrap_or(default_deg)
            };
            LookAtRangeConfig::from_degrees(
                y_range("lookAtHorizontalOuter", 8.0),
                y_range("lookAtHorizontalInner", 8.0),
                y_range("lookAtVerticalUp", 10.0),
                y_range("lookAtVerticalDown", 10.0),
            )
        }
    }
}

fn parse_expressions(
    gltf: &gltf::Gltf,
    extensions: &serde_json::Map<String, Value>,
    version: VrmVersion,
) -> (
    HashMap<ExpressionKey, Vec<MorphBinding>>,
    [ExpressionMetadata; ExpressionKey::COUNT],
) {
    let mut out: HashMap<ExpressionKey, Vec<MorphBinding>> = HashMap::new();
    let mut meta = [ExpressionMetadata::default(); ExpressionKey::COUNT];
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
                return (out, meta);
            };

            for (preset_name, preset_val) in presets {
                let Some(key) = ExpressionKey::from_vrm1_preset(preset_name) else {
                    continue;
                };
                meta[key.index()] = ExpressionMetadata {
                    is_binary: preset_val
                        .get("isBinary")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    override_blink: parse_vrm1_override(preset_val.get("overrideBlink")),
                    override_look_at: parse_vrm1_override(preset_val.get("overrideLookAt")),
                    override_mouth: parse_vrm1_override(preset_val.get("overrideMouth")),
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
                return (out, meta);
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
                let is_binary = group
                    .get("isBinary")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                meta[key.index()].is_binary |= is_binary;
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
    (out, meta)
}

fn parse_textures(
    gltf: &gltf::Gltf,
    buffers: &[Vec<u8>],
) -> (Vec<AvatarTexture>, HashMap<usize, usize>) {
    let mut textures = Vec::new();
    let mut texture_map = HashMap::new();

    for tex in gltf.document.textures() {
        let img = tex.source();
        let bytes_opt: Option<std::borrow::Cow<'_, [u8]>> = match img.source() {
            gltf::image::Source::View { view, .. } => {
                buffers.get(view.buffer().index()).and_then(|buf| {
                    let start = view.offset();
                    let end = start.saturating_add(view.length());
                    buf.get(start..end).map(std::borrow::Cow::Borrowed)
                })
            }
            gltf::image::Source::Uri { uri, .. } => uri.strip_prefix("data:").and_then(|rest| {
                let (_, encoded) = rest.split_once(";base64,")?;
                base64::engine::general_purpose::STANDARD
                    .decode(encoded.trim())
                    .ok()
                    .map(std::borrow::Cow::Owned)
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
                textures.push(AvatarTexture {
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
) -> Vec<AvatarMaterial> {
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

        out.push(AvatarMaterial {
            base_color_factor,
            shade_color_factor,
            texture_index,
            alpha_mode,
            alpha_cutoff,
            double_sided,
            unlit,
            ..Default::default()
        });
    }

    if out.is_empty() {
        out.push(AvatarMaterial::default());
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

fn parse_skins(
    gltf: &gltf::Gltf,
    buffers: &[Vec<u8>],
    node_count: usize,
) -> Result<Vec<AvatarSkin>> {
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

        out.push(AvatarSkin {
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
) -> Result<Vec<AvatarPrimitive>> {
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

            let morph_targets: Vec<SparseMorphTarget> = reader
                .read_morph_targets()
                .map(|(mut pos_iter, mut norm_iter, _)| {
                    let sanitize = |x: f32| if x.is_finite() { x } else { 0.0 };
                    let mut deltas = Vec::new();
                    for v_idx in 0..vert_count {
                        let raw_pos = pos_iter
                            .as_mut()
                            .and_then(|it| it.next())
                            .unwrap_or([0.0, 0.0, 0.0]);
                        let raw_norm = norm_iter
                            .as_mut()
                            .and_then(|it| it.next())
                            .unwrap_or([0.0, 0.0, 0.0]);

                        let pos_delta = [
                            sanitize(raw_pos[0]),
                            sanitize(raw_pos[1]),
                            sanitize(raw_pos[2]),
                        ];
                        let norm_delta = [
                            sanitize(raw_norm[0]),
                            sanitize(raw_norm[1]),
                            sanitize(raw_norm[2]),
                        ];

                        let pos_sq = pos_delta[0] * pos_delta[0]
                            + pos_delta[1] * pos_delta[1]
                            + pos_delta[2] * pos_delta[2];
                        let norm_sq = norm_delta[0] * norm_delta[0]
                            + norm_delta[1] * norm_delta[1]
                            + norm_delta[2] * norm_delta[2];

                        if pos_sq > 1e-10 || norm_sq > 1e-10 {
                            deltas.push(SparseMorphDelta {
                                local_vert: v_idx as u32,
                                pos_delta,
                                norm_delta,
                            });
                        }
                    }
                    SparseMorphTarget { deltas }
                })
                .collect();

            let material_index = prim
                .material()
                .index()
                .filter(|&i| i < material_count)
                .unwrap_or(0);

            if instances.len() == 1 {
                let (node_index, skin_index) = instances[0];
                out.push(AvatarPrimitive {
                    mesh_index: mesh.index(),
                    node_index,
                    skin_index,
                    material_index,
                    positions,
                    normals,
                    uvs,
                    joints,
                    weights,
                    indices,
                    morph_targets,
                });
            } else {
                for &(node_index, skin_index) in instances {
                    out.push(AvatarPrimitive {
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
    }

    Ok(out)
}

pub(crate) fn root_facing_rotation(version: VrmVersion) -> Quat {
    match version {
        VrmVersion::Vrm0 => Quat::from_rotation_y(PI),
        VrmVersion::Vrm1 => Quat::IDENTITY,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use glam::Vec4;

    use super::*;
    use crate::formats::vrma::{QuatTrack, VrmaBoneTrack, VrmaClip, VrmaInterpolation, VrmaLibrary};
    use crate::humanoid::{BoneMask, NormalizedPose};
    use crate::lipsync::VowelWeights;
    use crate::model::{CameraFraming, evaluate_skinned_vertices_reference};
    use crate::rig::AvatarRig;
    use crate::state::{AvatarPose, EmotionWeights};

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
        let v0 = load_vrm_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm0))
            .expect("VRM 0.0 should load");
        assert_eq!(v0.format, AvatarFormat::Vrm0);
        assert_eq!(v0.name, "TestVrm0");
        assert!(v0.humanoid.contains_key(&HumanoidBone::Head));
        assert!(v0.humanoid.contains_key(&HumanoidBone::LeftEye));
        assert_eq!(v0.textures.len(), 1);
        assert!((v0.expressions[&ExpressionKey::Happy][0].weight - 0.80).abs() < 1e-4);
        assert!(v0.framing.eye.z > v0.framing.target.z);

        let v1 = load_vrm_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm1))
            .expect("VRM 1.0 should load");
        assert_eq!(v1.format, AvatarFormat::Vrm1);
        assert_eq!(v1.name, "TestVrm1");
        assert!(v1.humanoid.contains_key(&HumanoidBone::Head));
        assert!(v1.humanoid.contains_key(&HumanoidBone::RightUpperArm));
        assert!((v1.expressions[&ExpressionKey::Aa][0].weight - 1.0).abs() < 1e-4);
        assert!(v1.framing.eye.z > v1.framing.target.z);
    }

    fn make_synthetic_vrma_clip(
        name: &str,
        duration_sec: f32,
        tracks: &[(HumanoidBone, &[f32], &[Quat])],
    ) -> VrmaClip {
        let mut bone_mask = BoneMask::NONE;
        let mut bone_tracks = Vec::with_capacity(tracks.len());
        for &(bone, times, quats) in tracks {
            bone_mask = bone_mask.with(bone);
            bone_tracks.push(VrmaBoneTrack {
                bone,
                rotation: QuatTrack {
                    times: times.to_vec(),
                    values: quats.iter().copied().map(Vec4::from).collect(),
                    interpolation: VrmaInterpolation::Linear,
                },
                parent_rest_world_rot: Quat::IDENTITY,
                node_rest_world_rot_inv: Quat::IDENTITY,
            });
        }
        VrmaClip {
            name: name.to_string(),
            duration_sec,
            loop_seam_blend_sec: 0.0,
            bone_mask,
            bone_tracks,
            hips_translation: None,
            expression_tracks: Vec::new(),
        }
    }

    fn make_standing_idle_vrma_library() -> Arc<VrmaLibrary> {
        let mut lib = VrmaLibrary::new();
        let l_upper = Quat::from_rotation_z(-1.41);
        let l_lower = Quat::from_rotation_y(-0.36);
        let r_upper = Quat::from_rotation_z(1.41);
        let r_lower = Quat::from_rotation_y(0.42);
        let idle = make_synthetic_vrma_clip(
            "idle",
            1.0,
            &[
                (HumanoidBone::LeftUpperArm, &[0.0, 1.0], &[l_upper, l_upper]),
                (HumanoidBone::LeftLowerArm, &[0.0, 1.0], &[l_lower, l_lower]),
                (HumanoidBone::RightUpperArm, &[0.0, 1.0], &[r_upper, r_upper]),
                (HumanoidBone::RightLowerArm, &[0.0, 1.0], &[r_lower, r_lower]),
            ],
        );
        lib.insert("idle", Arc::new(idle));
        Arc::new(lib)
    }

    #[test]
    fn gaze_direction_sign_matches_viewer_right_and_up_for_both_vrm0_and_vrm1() {
        let idle_lib = make_standing_idle_vrma_library();
        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let model = load_vrm_from_bytes(&build_synthetic_vrm_glb(version)).unwrap();
            let mut rig = AvatarRig::new(&model);
            rig.set_vrma_library(Arc::clone(&idle_lib));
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
        let model = load_vrm_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm0)).unwrap();
        let mut rig = AvatarRig::new(&model);

        let rest = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
        let rest_verts = evaluate_skinned_vertices_reference(&model, rest);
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
        let deformed_verts = evaluate_skinned_vertices_reference(&model, deformed);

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
        let model = load_vrm_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm1)).unwrap();
        let mut rig = AvatarRig::new(&model);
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
            for v in evaluate_skinned_vertices_reference(&model, snap) {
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
        let model = load_vrm_from_bytes(&build_skinned_and_rigid_vrm_glb())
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

        let mut rig = AvatarRig::new(&model);
        let pose = AvatarPose {
            head_yaw: 0.4,
            head_pitch: -0.25,
            head_roll: 0.15,
            body_sway: 0.35,
            breath: 0.8,
            ..Default::default()
        };

        let snap = rig.evaluate(&model, &pose, 1.0 / 60.0, 1.0);
        let gpu_ref = evaluate_skinned_vertices_reference(&model, snap);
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
        let model = load_vrm_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm1)).unwrap();
        let mut rig = AvatarRig::new(&model);

        let idle1 = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
        assert_eq!(idle1.morph_revision, 0);
        let idle2 = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
        assert_eq!(idle2.morph_revision, 0);
        let rest_verts = evaluate_skinned_vertices_reference(&model, idle2);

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
        let deformed_verts = evaluate_skinned_vertices_reference(&model, active1);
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
        let reset_verts = evaluate_skinned_vertices_reference(&model, reset);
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
        assert!(load_vrm_from_bytes(&[]).is_err());
        assert!(load_vrm_from_bytes(b"not a glb").is_err());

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
        assert!(load_vrm_from_bytes(&glb).is_err());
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
        let framing = CameraFraming::from_bounds(min_b, max_b, 32.0_f32.to_radians());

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
        let model = load_vrm_from_bytes(&build_full_body_synthetic_vrm_glb())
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
        let framing = CameraFraming::from_bounds(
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
        let idle_lib = make_standing_idle_vrma_library();
        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let model = load_vrm_from_bytes(&build_arm_chain_vrm_glb(version))
                .expect("arm-chain VRM should load");
            let mut rig = AvatarRig::new(&model);
            rig.set_vrma_library(Arc::clone(&idle_lib));
            assert!(rig.has_required_idle_vrma());
            assert_eq!(rig.active_base_loop_name(), Some("idle"));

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
    fn wave_vrma_playback_retargets_onto_both_vrm_versions() {
        let mut lib = (*make_standing_idle_vrma_library()).clone();
        let wave_upper = Quat::from_rotation_y(0.35) * Quat::from_rotation_z(-0.45);
        let wave_lower_center = Quat::from_rotation_z(-1.12);
        let wave_lower_pos = Quat::from_rotation_z(-1.12) * Quat::from_rotation_y(0.45);
        let wave_lower_neg = Quat::from_rotation_z(-1.12) * Quat::from_rotation_y(-0.45);
        let wave = make_synthetic_vrma_clip(
            "wave",
            1.2,
            &[
                (
                    HumanoidBone::RightUpperArm,
                    &[0.0, 0.3, 0.6, 0.9, 1.2],
                    &[wave_upper, wave_upper, wave_upper, wave_upper, wave_upper],
                ),
                (
                    HumanoidBone::RightLowerArm,
                    &[0.0, 0.3, 0.6, 0.9, 1.2],
                    &[
                        wave_lower_center,
                        wave_lower_pos,
                        wave_lower_center,
                        wave_lower_neg,
                        wave_lower_center,
                    ],
                ),
            ],
        );
        lib.insert("wave", Arc::new(wave));
        let lib = Arc::new(lib);

        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let model = load_vrm_from_bytes(&build_arm_chain_vrm_glb(version))
                .expect("arm-chain VRM should load");
            let mut rig = AvatarRig::new(&model);
            rig.set_vrma_library(Arc::clone(&lib));
            assert!(rig.play_vrma_clip("wave", true));

            let rua = model.humanoid[&HumanoidBone::RightUpperArm];
            let rla = model.humanoid[&HumanoidBone::RightLowerArm];
            let rh = model.humanoid[&HumanoidBone::RightHand];

            // Advance 0.30s (to t=0.30s -> wave_lower_pos)
            for _ in 0..18 {
                let _ = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
            }
            let world_pos = rig.evaluate_pose_worlds(&model, &AvatarPose::default(), 1.0 / 60.0);
            let upper_pos =
                (world_pos[rla].w_axis.truncate() - world_pos[rua].w_axis.truncate()).normalize();
            let lower_pos =
                (world_pos[rh].w_axis.truncate() - world_pos[rla].w_axis.truncate()).normalize();
            assert!(
                upper_pos.y > 0.20 && upper_pos.x < -0.40 && upper_pos.z > 0.10,
                "{version:?} wave.vrma right upper arm should be raised, got {upper_pos:?}"
            );
            assert!(
                lower_pos.y > 0.70,
                "{version:?} wave.vrma right lower arm should point upward, got {lower_pos:?}"
            );

            // Advance another 0.60s (to t=0.90s -> wave_lower_neg)
            for _ in 0..36 {
                let _ = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
            }
            let world_neg = rig.evaluate_pose_worlds(&model, &AvatarPose::default(), 1.0 / 60.0);
            let lower_neg =
                (world_neg[rh].w_axis.truncate() - world_neg[rla].w_axis.truncate()).normalize();
            assert!(
                lower_neg.y > 0.70,
                "{version:?} wave.vrma right lower arm should remain raised, got {lower_neg:?}"
            );
            assert!(
                (lower_pos.x - lower_neg.x).abs() > 0.25,
                "{version:?} wave.vrma forearm should oscillate horizontally: x_pos={}, x_neg={}",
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
        let model = load_vrm_from_bytes(&build_floor_outlier_vrm_glb())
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
        let head_only_model = load_vrm_from_bytes(&build_full_body_synthetic_vrm_glb())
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
        let vrm0_model = load_vrm_from_bytes(&pack_test_glb(&json_doc, &bin))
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
            let model = load_vrm_from_bytes(&build_chained_non_identity_vrm_glb(version))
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

            let mut rig = AvatarRig::new(&model);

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

    fn build_glb_from_json_and_bin(json_doc: serde_json::Value, mut bin: Vec<u8>) -> Vec<u8> {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let mut json_bytes = serde_json::to_vec(&json_doc).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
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

    #[test]
    fn sparse_morph_compaction_and_sub_range_accuracy() {
        let mut bin = Vec::<u8>::new();
        let vert_count = 10usize;
        let positions: Vec<[f32; 3]> = (0..vert_count)
            .map(|i| [i as f32 * 0.1, 1.0, 0.0])
            .collect();
        let pos_offset = bin.len();
        for p in &positions {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let pos_len = bin.len() - pos_offset;

        let normals = vec![[0.0f32, 0.0, 1.0]; vert_count];
        let norm_offset = bin.len();
        for n in &normals {
            for f in n {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let norm_len = bin.len() - norm_offset;

        let indices: [u16; 3] = [0, 1, 2];
        let idx_offset = bin.len();
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        // Morph target 0 (aa): only vertices [6, 7] move
        let mut m0_pos = vec![[0.0f32; 3]; vert_count];
        m0_pos[6] = [0.0, 0.1, 0.0];
        m0_pos[7] = [0.0, 0.2, 0.0];
        let m0_offset = bin.len();
        for p in &m0_pos {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        // Morph target 1 (blink): only vertex [8] moves
        let mut m1_pos = vec![[0.0f32; 3]; vert_count];
        m1_pos[8] = [0.0, 0.0, -0.05];
        let m1_offset = bin.len();
        for p in &m1_pos {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "SparseMorphTest" },
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 0 },
                            "head": { "node": 1 }
                        }
                    },
                    "expressions": {
                        "preset": {
                            "aa": { "morphTargetBinds": [{ "node": 2, "index": 0, "weight": 1.0 }] },
                            "blink": { "morphTargetBinds": [{ "node": 2, "index": 1, "weight": 1.0 }] }
                        }
                    }
                }
            },
            "scene": 0,
            "scenes": [{ "nodes": [0, 2] }],
            "nodes": [
                { "translation": [0.0, 0.85, 0.0], "children": [1] },
                { "translation": [0.0, 0.65, 0.0] },
                { "mesh": 0 }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos_offset, "byteLength": pos_len },
                { "buffer": 0, "byteOffset": norm_offset, "byteLength": norm_len },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 },
                { "buffer": 0, "byteOffset": m0_offset, "byteLength": pos_len },
                { "buffer": 0, "byteOffset": m1_offset, "byteLength": pos_len }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": vert_count, "type": "VEC3", "min": [0.0, 1.0, 0.0], "max": [0.9, 1.0, 0.0] },
                { "bufferView": 1, "componentType": 5126, "count": vert_count, "type": "VEC3" },
                { "bufferView": 2, "componentType": 5123, "count": 3, "type": "SCALAR" },
                { "bufferView": 3, "componentType": 5126, "count": vert_count, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [0.0, 0.2, 0.0] },
                { "bufferView": 4, "componentType": 5126, "count": vert_count, "type": "VEC3", "min": [0.0, 0.0, -0.05], "max": [0.0, 0.0, 0.0] }
            ],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0, "NORMAL": 1 },
                    "indices": 2,
                    "targets": [
                        { "POSITION": 3 },
                        { "POSITION": 4 }
                    ]
                }]
            }]
        });

        let glb = build_glb_from_json_and_bin(json_doc, bin);
        let model = load_vrm_from_bytes(&glb).expect("sparse morph VRM should load");

        assert_eq!(model.gpu_mesh.morph_spans.len(), 1);
        let span = &model.gpu_mesh.morph_spans[0];
        assert_eq!(span.affected_start, 6);
        assert_eq!(span.affected_count, 3);
        assert_eq!(span.sparse_targets[0].deltas.len(), 2);
        assert_eq!(span.sparse_targets[1].deltas.len(), 1);

        let mut rig = AvatarRig::new(&model);
        let rest_verts = evaluate_skinned_vertices_reference(&model, rig.latest_snapshot());
        assert_eq!(rig.latest_snapshot().morph_patches.len(), 1);
        assert_eq!(
            rig.latest_snapshot().morph_patches[0].vertex_offset,
            span.vertex_offset + 6
        );
        assert_eq!(rig.latest_snapshot().morph_patches[0].vertices.len(), 3);

        let active_pose = AvatarPose {
            vowels: VowelWeights {
                aa: 1.0,
                ..Default::default()
            },
            blink: 1.0,
            ..Default::default()
        };
        let active_snap = rig.evaluate(&model, &active_pose, 1.0 / 60.0, 1.0);
        let deformed_verts = evaluate_skinned_vertices_reference(&model, active_snap);

        for i in 0..6 {
            let diff = (Vec3::from_array(deformed_verts[i].position)
                - Vec3::from_array(rest_verts[i].position))
            .length();
            assert!(diff < 1e-6, "vertex {i} should be untouched, diff={diff}");
        }
        assert!(((deformed_verts[6].position[1] - rest_verts[6].position[1]) - 0.1).abs() < 1e-5);
        assert!(((deformed_verts[7].position[1] - rest_verts[7].position[1]) - 0.2).abs() < 1e-5);
        assert!(
            ((deformed_verts[8].position[2] - rest_verts[8].position[2]) - (-0.05)).abs() < 1e-5
        );
        let diff9 = (Vec3::from_array(deformed_verts[9].position)
            - Vec3::from_array(rest_verts[9].position))
        .length();
        assert!(diff9 < 1e-6, "vertex 9 should be untouched, diff={diff9}");

        let reset_snap = rig.evaluate(&model, &AvatarPose::default(), 1.0 / 60.0, 1.0);
        let reset_verts = evaluate_skinned_vertices_reference(&model, reset_snap);
        for i in 0..vert_count {
            let diff = (Vec3::from_array(reset_verts[i].position)
                - Vec3::from_array(rest_verts[i].position))
            .length();
            assert!(diff < 1e-5, "vertex {i} did not reset cleanly: diff={diff}");
        }
    }

    #[test]
    fn per_span_dirty_isolation() {
        let mut bin = Vec::<u8>::new();
        let positions: [[f32; 3]; 3] = [[0.0, 1.0, 0.0], [0.2, 1.0, 0.0], [0.0, 1.2, 0.0]];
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

        let morph_delta: [[f32; 3]; 3] = [[0.0, 0.05, 0.0]; 3];
        let morph_offset = bin.len();
        for p in morph_delta {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm"],
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "meta": { "name": "MultiSpanIsolation" },
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 0 },
                            "head": { "node": 1 }
                        }
                    },
                    "expressions": {
                        "preset": {
                            "blink": { "morphTargetBinds": [{ "node": 2, "index": 0, "weight": 1.0 }] },
                            "aa": { "morphTargetBinds": [{ "node": 3, "index": 0, "weight": 1.0 }] }
                        }
                    }
                }
            },
            "scene": 0,
            "scenes": [{ "nodes": [0, 2, 3] }],
            "nodes": [
                { "translation": [0.0, 0.85, 0.0], "children": [1] },
                { "translation": [0.0, 0.65, 0.0] },
                { "mesh": 0 },
                { "mesh": 1 }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos_offset, "byteLength": 36 },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": 6 },
                { "buffer": 0, "byteOffset": morph_offset, "byteLength": 36 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 1.0, 0.0], "max": [0.2, 1.2, 0.0] },
                { "bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR" },
                { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.05, 0.0], "max": [0.0, 0.05, 0.0] }
            ],
            "meshes": [
                {
                    "primitives": [{
                        "attributes": { "POSITION": 0 },
                        "indices": 1,
                        "targets": [{ "POSITION": 2 }]
                    }]
                },
                {
                    "primitives": [{
                        "attributes": { "POSITION": 0 },
                        "indices": 1,
                        "targets": [{ "POSITION": 2 }]
                    }]
                }
            ]
        });

        let glb = build_glb_from_json_and_bin(json_doc, bin);
        let model = load_vrm_from_bytes(&glb).expect("multi-span VRM should load");
        assert_eq!(model.gpu_mesh.morph_spans.len(), 2);

        let mut rig = AvatarRig::new(&model);
        assert_eq!(rig.latest_snapshot().morph_patches[0].revision, 0);
        assert_eq!(rig.latest_snapshot().morph_patches[1].revision, 0);

        // Activate only Aa (Mesh 1)
        let aa_pose = AvatarPose {
            vowels: VowelWeights {
                aa: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let snap1 = rig.evaluate(&model, &aa_pose, 1.0 / 60.0, 1.0);
        let mesh1_rev = snap1.morph_patches[1].revision;
        assert_eq!(
            snap1.morph_patches[0].revision, 0,
            "Mesh 0 should remain clean when only Aa is activated"
        );
        assert!(mesh1_rev > 0, "Mesh 1 should be dirty when Aa is activated");

        // Activate Blink (Mesh 0) while Aa stays constant
        let blink_and_aa_pose = AvatarPose {
            blink: 1.0,
            ..aa_pose
        };
        let snap2 = rig.evaluate(&model, &blink_and_aa_pose, 1.0 / 60.0, 1.0);
        assert!(
            snap2.morph_patches[0].revision > 0,
            "Mesh 0 should become dirty when Blink is activated"
        );
        assert_eq!(
            snap2.morph_patches[1].revision, mesh1_rev,
            "Mesh 1 revision must stay unchanged when only Blink changes"
        );
    }

    #[test]
    fn zero_alloc_steady_state_buffer_stability() {
        let model = load_vrm_from_bytes(&build_synthetic_vrm_glb(VrmVersion::Vrm1)).unwrap();
        let mut rig = AvatarRig::new(&model);

        let skin_ptr = rig.latest_snapshot().skin_matrices.as_ptr();
        let patch_ptr = rig.latest_snapshot().morph_patches[0].vertices.as_ptr();

        let poses = [
            AvatarPose::default(),
            AvatarPose {
                vowels: VowelWeights {
                    aa: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            AvatarPose {
                vowels: VowelWeights {
                    aa: 0.5,
                    ..Default::default()
                },
                emotion_weights: EmotionWeights {
                    happy: 0.8,
                    ..Default::default()
                },
                ..Default::default()
            },
            AvatarPose::default(),
        ];

        for pose in &poses {
            let snap = rig.evaluate(&model, pose, 1.0 / 60.0, 1.0);
            assert_eq!(
                snap.skin_matrices.as_ptr(),
                skin_ptr,
                "skin_matrices buffer reallocated during steady-state evaluate"
            );
            assert_eq!(
                snap.morph_patches[0].vertices.as_ptr(),
                patch_ptr,
                "morph_patches[0].vertices buffer reallocated during steady-state evaluate"
            );
        }
    }

    #[test]
    fn vrm1_parses_expression_overrides_and_look_at_range() {
        let gltf_json: Value = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensions": {
                "VRMC_vrm": {
                    "specVersion": "1.0",
                    "expressions": {
                        "preset": {
                            "happy": {
                                "isBinary": true,
                                "overrideBlink": "block",
                                "overrideLookAt": "blend",
                                "overrideMouth": "block",
                                "morphTargetBinds": []
                            }
                        }
                    },
                    "lookAt": {
                        "rangeMapHorizontalOuter": { "outputScale": 12.0 },
                        "rangeMapHorizontalInner": { "outputScale": 6.0 },
                        "rangeMapVerticalUp": { "outputScale": 14.0 },
                        "rangeMapVerticalDown": { "outputScale": 9.0 }
                    }
                }
            }
        });
        let doc = gltf::Gltf::from_slice(&serde_json::to_vec(&gltf_json).unwrap()).unwrap();
        let ext = gltf_json
            .get("extensions")
            .and_then(Value::as_object)
            .unwrap();

        let (_exprs, meta) = parse_expressions(&doc, ext, VrmVersion::Vrm1);
        let happy_meta = meta[ExpressionKey::Happy.index()];
        assert!(happy_meta.is_binary);
        assert_eq!(happy_meta.override_blink, ExpressionOverrideType::Block);
        assert_eq!(happy_meta.override_look_at, ExpressionOverrideType::Blend);
        assert_eq!(happy_meta.override_mouth, ExpressionOverrideType::Block);

        let look_at = parse_look_at(ext, VrmVersion::Vrm1);
        assert!((look_at.horizontal_outer_rad - 12.0_f32.to_radians()).abs() < 1e-5);
        assert!((look_at.horizontal_inner_rad - 6.0_f32.to_radians()).abs() < 1e-5);
        assert!((look_at.vertical_up_rad - 14.0_f32.to_radians()).abs() < 1e-5);
        assert!((look_at.vertical_down_rad - 9.0_f32.to_radians()).abs() < 1e-5);
    }
}
