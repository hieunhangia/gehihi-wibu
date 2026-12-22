use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use anyhow::{Context, Result};
use glam::{Mat4, Quat, Vec3};

use crate::assets::{AssetResolver, AssetSource};
use crate::formats::pmx::mapping::{map_pmx_bones_to_humanoid, map_pmx_morphs_to_expressions};
use crate::formats::pmx::parser::{
    PmxDocument, PmxEnvBlendMode, PmxMorph, PmxMorphKind, PmxSkinWeight, PmxToonRef, parse_pmx,
};
use crate::formats::pmx::physics::build_pmx_spring_system;
use crate::humanoid::{ExpressionKey, ExpressionMetadata, RigCalibration};
use crate::loader::AvatarFormatLoader;
use crate::model::{
    AlphaMode, AppendTransform, AvatarFormat, AvatarMaterial, AvatarModel, AvatarNode,
    AvatarPrimitive, AvatarSkin, AvatarTexture, IkChainSpec, IkLinkSpec, MorphBinding,
    OutlineSpec, SparseMorphDelta, SparseMorphTarget, SphereMapMode, build_expr_morph_targets,
    build_gpu_static_mesh, compute_eval_order, compute_fallback_normals, compute_framing,
    infer_blink_override_metadata, next_model_id,
};

pub const MMD_TO_METERS: f32 = 0.08;

const MAX_MORPH_GROUP_DEPTH: usize = 8;

/// Converts a left-handed PMX position (MMD units) to canonical right-handed
/// avatar space (meters, `+Y` up, `+Z` forward, `+X` character-left).
#[inline]
pub fn convert_pmx_pos(p: [f32; 3]) -> Vec3 {
    let x = if p[0].is_finite() { p[0] } else { 0.0 };
    let y = if p[1].is_finite() { p[1] } else { 0.0 };
    let z = if p[2].is_finite() { p[2] } else { 0.0 };
    Vec3::new(x * MMD_TO_METERS, y * MMD_TO_METERS, -z * MMD_TO_METERS)
}

/// Converts a left-handed PMX normal to canonical right-handed normalized
/// space, falling back to `[0.0, 0.0, 1.0]` when degenerate.
#[inline]
pub fn convert_pmx_normal(n: [f32; 3]) -> [f32; 3] {
    let nx = if n[0].is_finite() { n[0] } else { 0.0 };
    let ny = if n[1].is_finite() { n[1] } else { 0.0 };
    let nz = if n[2].is_finite() { n[2] } else { 0.0 };
    let v = Vec3::new(nx, ny, -nz);
    if v.length_squared() > 1e-8 {
        v.normalize().to_array()
    } else {
        [0.0, 0.0, 1.0]
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PmxLoader;

impl AvatarFormatLoader for PmxLoader {
    fn format_name(&self) -> &'static str {
        "PMX"
    }

    fn supported_extensions(&self) -> &'static [&'static str] {
        &["pmx"]
    }

    fn can_load_path(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pmx"))
    }

    fn load_from_path(&self, path: &Path) -> Result<AvatarModel> {
        load_pmx_from_path(path)
    }
}

pub fn load_pmx_from_path(path: &Path) -> Result<AvatarModel> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read PMX file {}", path.display()))?;
    let doc = parse_pmx(&bytes).context("failed to parse PMX document")?;
    let resolver = AssetResolver::from_model_path(path);
    compile_pmx_document(&doc, Some(&resolver as &dyn AssetSource))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextureAlphaKind {
    Opaque,
    Mask,
    Blend,
}

fn classify_texture_alpha(tex: &AvatarTexture) -> TextureAlphaKind {
    let total = tex.rgba.len() / 4;
    if total == 0 {
        return TextureAlphaKind::Opaque;
    }

    let mut has_below_250 = false;
    let mut semi_count = 0usize;
    for px in tex.rgba.as_chunks::<4>().0 {
        let a = px[3];
        if a < 250 {
            has_below_250 = true;
        }
        if (10..=245).contains(&a) {
            semi_count += 1;
        }
    }

    if !has_below_250 {
        TextureAlphaKind::Opaque
    } else if semi_count * 100 <= total {
        TextureAlphaKind::Mask
    } else {
        TextureAlphaKind::Blend
    }
}

#[inline]
fn sanitize_01(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

fn normalize_4_weights(
    bones: [Option<usize>; 4],
    raw_weights: [f32; 4],
    bone_count: usize,
) -> ([u16; 4], [f32; 4]) {
    let mut out_j = [0u16; 4];
    let mut out_w = [0.0f32; 4];
    let mut sum = 0.0f32;

    for k in 0..4 {
        let w = raw_weights[k];
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        if let Some(b) = bones[k]
            && b < bone_count
            && b <= u16::MAX as usize
        {
            out_j[k] = b as u16;
            out_w[k] = w;
            sum += w;
        }
    }

    if sum > 1e-5 {
        let inv = 1.0 / sum;
        for w in &mut out_w {
            *w *= inv;
        }
        (out_j, out_w)
    } else {
        ([0; 4], [0.0; 4])
    }
}

fn convert_skin_weight(skin: PmxSkinWeight, bone_count: usize) -> ([u16; 4], [f32; 4]) {
    match skin {
        PmxSkinWeight::Bdef1 { bone } => {
            normalize_4_weights([bone, None, None, None], [1.0, 0.0, 0.0, 0.0], bone_count)
        }
        PmxSkinWeight::Bdef2 { bones, weight0 } | PmxSkinWeight::Sdef { bones, weight0, .. } => {
            let w0 = sanitize_01(weight0, 1.0);
            normalize_4_weights(
                [bones[0], bones[1], None, None],
                [w0, 1.0 - w0, 0.0, 0.0],
                bone_count,
            )
        }
        PmxSkinWeight::Bdef4 { bones, weights } | PmxSkinWeight::Qdef { bones, weights } => {
            normalize_4_weights(bones, weights, bone_count)
        }
    }
}

fn collect_vertex_morph_deltas(
    morphs: &[PmxMorph],
    morph_idx: usize,
    scale: f32,
    depth: usize,
    visiting: &mut HashSet<usize>,
    out: &mut HashMap<u32, Vec3>,
) {
    if depth > MAX_MORPH_GROUP_DEPTH
        || morph_idx >= morphs.len()
        || !scale.is_finite()
        || scale.abs() < 1e-6
    {
        return;
    }
    if !visiting.insert(morph_idx) {
        return;
    }

    match &morphs[morph_idx].kind {
        PmxMorphKind::Vertex(offsets) => {
            for off in offsets {
                let delta = convert_pmx_pos(off.translation) * scale;
                if delta.is_finite() {
                    *out.entry(off.vertex_index).or_insert(Vec3::ZERO) += delta;
                }
            }
        }
        PmxMorphKind::Group(offsets) | PmxMorphKind::Flip(offsets) => {
            for off in offsets {
                if let Some(sub_idx) = off.morph_index {
                    collect_vertex_morph_deltas(
                        morphs,
                        sub_idx,
                        scale * off.weight,
                        depth + 1,
                        visiting,
                        out,
                    );
                }
            }
        }
        PmxMorphKind::Bone { .. }
        | PmxMorphKind::Uv { .. }
        | PmxMorphKind::Material { .. }
        | PmxMorphKind::Impulse { .. } => {}
    }

    visiting.remove(&morph_idx);
}

struct CompiledSkeleton {
    nodes: Vec<AvatarNode>,
    world_rest_positions: Vec<Vec3>,
    topo_order: Vec<usize>,
    eval_order: Vec<usize>,
    has_append_bones: bool,
    ik_chains: Vec<IkChainSpec>,
    skins: Vec<AvatarSkin>,
}

fn build_skeleton(doc: &PmxDocument) -> CompiledSkeleton {
    let bone_count = doc.bones.len();
    let (nodes, world_rest_positions) = if bone_count == 0 {
        (
            vec![AvatarNode {
                name: "Root".to_string(),
                ..Default::default()
            }],
            vec![Vec3::ZERO],
        )
    } else {
        let world_pos: Vec<Vec3> = doc
            .bones
            .iter()
            .map(|b| convert_pmx_pos(b.position))
            .collect();

        let mut nodes = Vec::with_capacity(bone_count);
        for (i, bone) in doc.bones.iter().enumerate() {
            let name = if !bone.name_local.trim().is_empty() {
                bone.name_local.clone()
            } else {
                bone.name_universal.clone()
            };
            let parent = bone.parent_index.filter(|&p| p < bone_count && p != i);
            let translation = match parent {
                Some(p) => world_pos[i] - world_pos[p],
                None => world_pos[i],
            };
            let append = bone.inherit.and_then(|inh| {
                let src = inh.parent_index?;
                if src < bone_count
                    && src != i
                    && inh.weight.is_finite()
                    && inh.weight.abs() > 1e-6
                {
                    Some(AppendTransform {
                        source_node: src,
                        ratio: inh.weight,
                        inherit_rotation: inh.inherit_rotation,
                        inherit_translation: inh.inherit_translation,
                        is_local: inh.is_local,
                    })
                } else {
                    None
                }
            });

            nodes.push(AvatarNode {
                name,
                parent,
                children: Vec::new(),
                translation,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
                append,
            });
        }

        for i in 0..bone_count {
            if let Some(p) = nodes[i].parent {
                nodes[p].children.push(i);
            }
        }

        (nodes, world_pos)
    };

    let node_count = nodes.len();
    let has_append_bones = nodes.iter().any(|n| n.append.is_some());

    let mut topo_order = Vec::with_capacity(node_count);
    let mut visited = vec![false; node_count];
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
            if child < node_count && !visited[child] {
                visited[child] = true;
                queue.push_back(child);
            }
        }
    }
    for (idx, &seen) in visited.iter().enumerate() {
        if !seen {
            topo_order.push(idx);
        }
    }

    let eval_order = compute_eval_order(&nodes);

    let mut ik_chains = Vec::new();
    for (i, bone) in doc.bones.iter().enumerate() {
        let Some(ik) = &bone.ik else {
            continue;
        };
        let Some(eff) = ik.target_index.filter(|&e| e < bone_count) else {
            continue;
        };
        let links = ik
            .links
            .iter()
            .filter_map(|link| {
                let node_index = link.bone_index.filter(|&idx| idx < bone_count)?;
                let angle_limit = link.angle_limit.map(|(min, max)| {
                    let s = |v: f32| if v.is_finite() { v } else { 0.0 };
                    let rx0 = -s(max[0]);
                    let rx1 = -s(min[0]);
                    let ry0 = -s(max[1]);
                    let ry1 = -s(min[1]);
                    let rz0 = s(min[2]);
                    let rz1 = s(max[2]);
                    (
                        Vec3::new(rx0.min(rx1), ry0.min(ry1), rz0.min(rz1)),
                        Vec3::new(rx0.max(rx1), ry0.max(ry1), rz0.max(rz1)),
                    )
                });
                Some(IkLinkSpec {
                    node_index,
                    angle_limit,
                })
            })
            .collect();

        let max_angle_rad = if ik.limit_radian.is_finite() && ik.limit_radian > 0.0 {
            ik.limit_radian
        } else {
            std::f32::consts::PI
        };

        ik_chains.push(IkChainSpec {
            target_node: i,
            effector_node: eff,
            iterations: ik.loop_count,
            max_angle_rad,
            links,
        });
    }

    let skins = vec![AvatarSkin {
        joints: (0..node_count).collect(),
        inverse_bind_matrices: world_rest_positions
            .iter()
            .map(|&p| Mat4::from_translation(-p))
            .collect(),
    }];

    CompiledSkeleton {
        nodes,
        world_rest_positions,
        topo_order,
        eval_order,
        has_append_bones,
        ik_chains,
        skins,
    }
}

fn build_textures_and_materials(
    doc: &PmxDocument,
    assets: Option<&dyn AssetSource>,
) -> (Vec<AvatarTexture>, Vec<AvatarMaterial>) {
    let mut textures = Vec::new();
    let mut alpha_kinds = Vec::new();
    let mut slot_map: Vec<Option<usize>> = Vec::with_capacity(doc.textures.len());

    for rel_path in &doc.textures {
        let loaded = assets.and_then(|res| match res.load_rgba_texture(rel_path) {
            Ok(tex) => Some(tex),
            Err(err) => {
                tracing::warn!(
                    path = %rel_path,
                    error = %err,
                    "failed to load PMX texture; falling back to solid color"
                );
                None
            }
        });
        if let Some(tex) = loaded {
            let idx = textures.len();
            alpha_kinds.push(classify_texture_alpha(&tex));
            textures.push(tex);
            slot_map.push(Some(idx));
        } else {
            slot_map.push(None);
        }
    }

    let resolve_tex = |opt: Option<usize>| -> Option<usize> {
        opt.and_then(|i| slot_map.get(i).copied().flatten())
    };

    let mut materials = Vec::with_capacity(doc.materials.len().max(1));
    for mat in &doc.materials {
        let base_color_factor = [
            sanitize_01(mat.diffuse[0], 1.0),
            sanitize_01(mat.diffuse[1], 1.0),
            sanitize_01(mat.diffuse[2], 1.0),
            sanitize_01(mat.diffuse[3], 1.0),
        ];
        let amb = [
            sanitize_01(mat.ambient[0], 0.0),
            sanitize_01(mat.ambient[1], 0.0),
            sanitize_01(mat.ambient[2], 0.0),
        ];
        let shade_color_factor = [
            (base_color_factor[0] * (0.55 + 0.45 * amb[0])).clamp(0.0, 1.0),
            (base_color_factor[1] * (0.55 + 0.45 * amb[1])).clamp(0.0, 1.0),
            (base_color_factor[2] * (0.55 + 0.45 * amb[2])).clamp(0.0, 1.0),
            1.0,
        ];

        let texture_index = resolve_tex(mat.texture_index);
        let toon_texture_index = match mat.toon {
            PmxToonRef::Texture(ti) => resolve_tex(ti),
            PmxToonRef::Shared(_) => None,
        };
        let (sphere_texture_index, sphere_mode) = match mat.env_blend_mode {
            PmxEnvBlendMode::Multiply => match resolve_tex(mat.env_texture_index) {
                Some(idx) => (Some(idx), SphereMapMode::Multiply),
                None => (None, SphereMapMode::None),
            },
            PmxEnvBlendMode::Additive => match resolve_tex(mat.env_texture_index) {
                Some(idx) => (Some(idx), SphereMapMode::Additive),
                None => (None, SphereMapMode::None),
            },
            PmxEnvBlendMode::Disabled | PmxEnvBlendMode::SubTexture => {
                (None, SphereMapMode::None)
            }
        };

        let alpha_mode = if base_color_factor[3] < 0.999 {
            AlphaMode::Blend
        } else if let Some(ti) = texture_index {
            match alpha_kinds[ti] {
                TextureAlphaKind::Opaque => AlphaMode::Opaque,
                TextureAlphaKind::Mask => AlphaMode::Mask,
                TextureAlphaKind::Blend => AlphaMode::Blend,
            }
        } else {
            AlphaMode::Opaque
        };

        let outline = if mat.flags.draw_edge()
            && mat.edge_scale.is_finite()
            && mat.edge_scale > 0.0
            && mat.edge_color[3].is_finite()
            && mat.edge_color[3] > 0.01
        {
            Some(OutlineSpec {
                color: [
                    sanitize_01(mat.edge_color[0], 0.0),
                    sanitize_01(mat.edge_color[1], 0.0),
                    sanitize_01(mat.edge_color[2], 0.0),
                    sanitize_01(mat.edge_color[3], 1.0),
                ],
                width: (mat.edge_scale * 0.0025).clamp(0.0005, 0.015),
            })
        } else {
            None
        };

        materials.push(AvatarMaterial {
            base_color_factor,
            shade_color_factor,
            texture_index,
            alpha_mode,
            alpha_cutoff: 0.5,
            double_sided: mat.flags.double_sided(),
            unlit: false,
            toon_texture_index,
            sphere_texture_index,
            sphere_mode,
            outline,
        });
    }

    if materials.is_empty() {
        materials.push(AvatarMaterial::default());
    }

    (textures, materials)
}

fn build_primitives(doc: &PmxDocument) -> (Vec<AvatarPrimitive>, Vec<Vec<(usize, u32)>>) {
    let vert_count = doc.vertices.len();
    let bone_count = doc.bones.len();
    let mut primitives = Vec::new();
    let mut global_to_prim_local: Vec<Vec<(usize, u32)>> = vec![Vec::new(); vert_count];

    let mut cursor = 0usize;
    for (mat_idx, mat) in doc.materials.iter().enumerate() {
        if cursor >= doc.indices.len() {
            break;
        }
        let end = cursor.saturating_add(mat.index_count as usize).min(doc.indices.len());
        let tri_indices = &doc.indices[cursor..end];
        cursor = end;
        if tri_indices.len() < 3 {
            continue;
        }

        let prim_idx = primitives.len();
        let mut local_map: HashMap<u32, u32> = HashMap::new();
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        let mut joints = Vec::new();
        let mut weights = Vec::new();
        let mut indices = Vec::new();
        let mut degenerate_normals = Vec::new();

        for tri in tri_indices.as_chunks::<3>().0 {
            let g0 = tri[0];
            let g1 = tri[1];
            let g2 = tri[2];
            if (g0 as usize) >= vert_count
                || (g1 as usize) >= vert_count
                || (g2 as usize) >= vert_count
            {
                continue;
            }

            let mut local_tri = [0u32; 3];
            for (slot, &g_idx) in [g0, g1, g2].iter().enumerate() {
                if let Some(&lv) = local_map.get(&g_idx) {
                    local_tri[slot] = lv;
                } else {
                    let lv = positions.len() as u32;
                    local_map.insert(g_idx, lv);
                    global_to_prim_local[g_idx as usize].push((prim_idx, lv));
                    local_tri[slot] = lv;

                    let v = &doc.vertices[g_idx as usize];
                    positions.push(convert_pmx_pos(v.position).to_array());

                    let nx = if v.normal[0].is_finite() { v.normal[0] } else { 0.0 };
                    let ny = if v.normal[1].is_finite() { v.normal[1] } else { 0.0 };
                    let nz = if v.normal[2].is_finite() { v.normal[2] } else { 0.0 };
                    if nx * nx + ny * ny + nz * nz < 1e-8 {
                        degenerate_normals.push(lv as usize);
                    }
                    normals.push(convert_pmx_normal(v.normal));

                    let u = if v.uv[0].is_finite() { v.uv[0] } else { 0.0 };
                    let w = if v.uv[1].is_finite() { v.uv[1] } else { 0.0 };
                    uvs.push([u, w]);

                    let (j, wt) = convert_skin_weight(v.skin, bone_count);
                    joints.push(j);
                    weights.push(wt);
                }
            }

            // Reverse LH CW triangle winding -> RH CCW facing +Z
            indices.push(local_tri[0]);
            indices.push(local_tri[2]);
            indices.push(local_tri[1]);
        }

        if indices.is_empty() {
            continue;
        }

        if !degenerate_normals.is_empty() {
            let fallback = compute_fallback_normals(&positions, &indices);
            for lv in degenerate_normals {
                normals[lv] = fallback[lv];
            }
        }

        primitives.push(AvatarPrimitive {
            mesh_index: prim_idx,
            node_index: 0,
            skin_index: Some(0),
            material_index: mat_idx,
            positions,
            normals,
            uvs,
            joints,
            weights,
            indices,
            morph_targets: Vec::new(),
        });
    }

    (primitives, global_to_prim_local)
}

fn build_expressions(
    doc: &PmxDocument,
    primitives: &mut [AvatarPrimitive],
    global_to_prim_local: &[Vec<(usize, u32)>],
) -> HashMap<ExpressionKey, Vec<MorphBinding>> {
    let expr_map = map_pmx_morphs_to_expressions(&doc.morphs);
    let mut expressions: HashMap<ExpressionKey, Vec<MorphBinding>> = HashMap::new();

    for key in ExpressionKey::ALL {
        let Some(&morph_idx) = expr_map.get(&key) else {
            continue;
        };

        let mut global_deltas: HashMap<u32, Vec3> = HashMap::new();
        let mut visiting = HashSet::new();
        collect_vertex_morph_deltas(
            &doc.morphs,
            morph_idx,
            1.0,
            0,
            &mut visiting,
            &mut global_deltas,
        );

        let mut by_prim: HashMap<usize, Vec<(u32, Vec3)>> = HashMap::new();
        for (g_vert, delta) in global_deltas {
            if !delta.is_finite() || delta.length_squared() <= 1e-10 {
                continue;
            }
            if let Some(targets) = global_to_prim_local.get(g_vert as usize) {
                for &(prim_idx, local_vert) in targets {
                    by_prim
                        .entry(prim_idx)
                        .or_default()
                        .push((local_vert, delta));
                }
            }
        }

        let mut prim_indices: Vec<usize> = by_prim.keys().copied().collect();
        prim_indices.sort_unstable();

        for prim_idx in prim_indices {
            let mut entries = by_prim.remove(&prim_idx).unwrap_or_default();
            entries.sort_unstable_by_key(|(lv, _)| *lv);
            let deltas: Vec<SparseMorphDelta> = entries
                .into_iter()
                .map(|(local_vert, d)| SparseMorphDelta {
                    local_vert,
                    pos_delta: d.to_array(),
                    norm_delta: [0.0, 0.0, 0.0],
                })
                .collect();
            if deltas.is_empty() {
                continue;
            }
            let target_idx = primitives[prim_idx].morph_targets.len();
            primitives[prim_idx]
                .morph_targets
                .push(SparseMorphTarget { deltas });
            expressions.entry(key).or_default().push(MorphBinding {
                mesh_index: prim_idx,
                morph_index: target_idx,
                weight: 1.0,
            });
        }
    }

    expressions
}

/// Compiles a parsed [`PmxDocument`] into a format-agnostic [`AvatarModel`].
pub fn compile_pmx_document(
    doc: &PmxDocument,
    assets: Option<&dyn AssetSource>,
) -> Result<AvatarModel> {
    let name = if !doc.info.name_universal.trim().is_empty() {
        doc.info.name_universal.trim().to_string()
    } else if !doc.info.name_local.trim().is_empty() {
        doc.info.name_local.trim().to_string()
    } else {
        "PMX Avatar".to_string()
    };

    let CompiledSkeleton {
        nodes,
        world_rest_positions,
        topo_order,
        eval_order,
        has_append_bones,
        ik_chains,
        skins,
    } = build_skeleton(doc);

    let humanoid = map_pmx_bones_to_humanoid(&doc.bones);
    let mut calibration = RigCalibration::build(Quat::IDENTITY, &nodes, &topo_order, &humanoid);

    let (textures, materials) = build_textures_and_materials(doc, assets);
    let (mut primitives, global_to_prim_local) = build_primitives(doc);
    let expressions = build_expressions(doc, &mut primitives, &global_to_prim_local);

    let spring_system = build_pmx_spring_system(doc, &nodes, &world_rest_positions, &humanoid);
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
    let mut expression_meta = [ExpressionMetadata::default(); ExpressionKey::COUNT];
    infer_blink_override_metadata(
        &expr_morph_targets,
        &gpu_mesh.morph_spans,
        &mut expression_meta,
    );
    calibration.expression_meta = expression_meta;

    Ok(AvatarModel {
        id: next_model_id(),
        name,
        format: AvatarFormat::Pmx,
        nodes,
        topo_order,
        eval_order,
        has_append_bones,
        humanoid,
        calibration,
        expressions,
        expr_morph_targets,
        skins,
        materials,
        textures,
        primitives,
        spring_system,
        ik_chains,
        framing,
        gpu_mesh,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use image::{ImageFormat, Rgba, RgbaImage};

    use super::*;
    use crate::formats::pmx::parser::{
        PmxBone, PmxBoneFlags, PmxBoneInherit, PmxBoneTail, PmxGroupMorphOffset, PmxHeader,
        PmxIkData, PmxIkLink, PmxMaterial, PmxMaterialFlags, PmxModelInfo, PmxPhysicsMode,
        PmxRigidBody, PmxRigidBodyShape, PmxTextEncoding, PmxVertex, PmxVertexMorphOffset,
    };
    use crate::humanoid::{HumanoidBone, NormalizedPose};
    use crate::lipsync::VowelWeights;
    use crate::loader::AvatarLoaderRegistry;
    use crate::model::evaluate_skinned_vertices_reference;
    use crate::rig::AvatarRig;
    use crate::state::{AvatarPose, EmotionWeights};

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
                "avatar_core_pmx_compiler_test_{prefix}_{}_{}",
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

    struct PmxWriter {
        buf: Vec<u8>,
    }

    impl PmxWriter {
        fn new() -> Self {
            let mut w = Self { buf: Vec::new() };
            w.buf.extend_from_slice(b"PMX ");
            w.push_f32(2.0);
            w.push_u8(8);
            w.push_u8(1); // UTF-8
            w.push_u8(0); // additional_vec4_count
            w.push_u8(2); // vertex_index_size
            w.push_u8(1); // texture_index_size
            w.push_u8(1); // material_index_size
            w.push_u8(1); // bone_index_size
            w.push_u8(1); // morph_index_size
            w.push_u8(1); // rigid_body_index_size
            w
        }

        fn push_u8(&mut self, v: u8) {
            self.buf.push(v);
        }

        fn push_i8(&mut self, v: i8) {
            self.buf.push(v as u8);
        }

        fn push_u16(&mut self, v: u16) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }

        fn push_i32(&mut self, v: i32) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }

        fn push_f32(&mut self, v: f32) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }

        fn push_vec2(&mut self, v: [f32; 2]) {
            self.push_f32(v[0]);
            self.push_f32(v[1]);
        }

        fn push_vec3(&mut self, v: [f32; 3]) {
            self.push_f32(v[0]);
            self.push_f32(v[1]);
            self.push_f32(v[2]);
        }

        fn push_vec4(&mut self, v: [f32; 4]) {
            self.push_f32(v[0]);
            self.push_f32(v[1]);
            self.push_f32(v[2]);
            self.push_f32(v[3]);
        }

        fn push_text(&mut self, s: &str) {
            let b = s.as_bytes();
            self.push_i32(b.len() as i32);
            self.buf.extend_from_slice(b);
        }

        fn push_signed_i8(&mut self, v: Option<usize>) {
            match v {
                Some(idx) => self.push_i8(idx as i8),
                None => self.push_i8(-1),
            }
        }
    }

    fn make_bone(
        local: &str,
        univ: &str,
        pos: [f32; 3],
        parent: Option<usize>,
        flags: PmxBoneFlags,
        tail: PmxBoneTail,
        inherit: Option<PmxBoneInherit>,
    ) -> PmxBone {
        PmxBone {
            name_local: local.to_string(),
            name_universal: univ.to_string(),
            position: pos,
            parent_index: parent,
            layer: 0,
            flags,
            tail,
            inherit,
            fixed_axis: None,
            local_axes: None,
            external_parent_key: None,
            ik: None,
        }
    }

    fn build_synthetic_pmx_document(texture_rel_path: &str) -> PmxDocument {
        // Bones (17):
        //  0: 腰 (Hips) at (0, 10, 0)
        //  1: 上半身 (Spine) at (0, 11, 0) -> parent 0
        //  2: 首 (Neck) at (0, 16, 0) -> parent 1
        //  3: 頭 (Head) at (0, 17.5, 0) -> parent 2
        //  4: 左目 (LeftEye) at (0.4, 18.5, -0.8) -> parent 3 (LH -Z -> RH +Z)
        //  5: 右目 (RightEye) at (-0.4, 18.5, -0.8) -> parent 3
        //  6: 左腕 (LeftUpperArm) at (1.5, 16.0, 0.0) -> parent 1
        //  7: 左腕捩 (twist append 0.5 of 6) at (2.5, 15.0, 0.0) -> parent 6
        //  8: 左ひじ (LeftLowerArm) at (3.5, 14.0, 0.0) -> parent 6 (A-pose ~45 deg down)
        //  9: 左手首 (LeftHand) at (5.5, 12.0, 0.0) -> parent 8
        // 10: 右腕 (RightUpperArm) at (-1.5, 16.0, 0.0) -> parent 1
        // 11: 右ひじ (RightLowerArm) at (-3.5, 14.0, 0.0) -> parent 10
        // 12: 右手首 (RightHand) at (-5.5, 12.0, 0.0) -> parent 11
        // 13: 左足 (LeftUpperLeg) at (1.0, 9.5, 0.0) -> parent 0
        // 14: 左足首 (LeftFoot) at (1.0, 1.0, 0.0) -> parent 13
        // 15: 髪1 (Hair1) at (0.0, 18.5, 1.0) -> parent 3
        // 16: 髪2 (Hair2) at (0.0, 16.5, 1.0) -> parent 15
        let f_rot = PmxBoneFlags(0x0002 | 0x0008 | 0x0010);
        let f_append = PmxBoneFlags(0x0002 | 0x0008 | 0x0010 | 0x0100);
        let bones = vec![
            make_bone("腰", "waist", [0.0, 10.0, 0.0], None, f_rot, PmxBoneTail::Offset([0.0, 1.0, 0.0]), None),
            make_bone("上半身", "upper body", [0.0, 11.0, 0.0], Some(0), f_rot, PmxBoneTail::Offset([0.0, 2.0, 0.0]), None),
            make_bone("首", "neck", [0.0, 16.0, 0.0], Some(1), f_rot, PmxBoneTail::Offset([0.0, 1.5, 0.0]), None),
            make_bone("頭", "head", [0.0, 17.5, 0.0], Some(2), f_rot, PmxBoneTail::Offset([0.0, 2.0, 0.0]), None),
            make_bone("左目", "eye_L", [0.4, 18.5, -0.8], Some(3), f_rot, PmxBoneTail::Offset([0.0, 0.0, -0.5]), None),
            make_bone("右目", "eye_R", [-0.4, 18.5, -0.8], Some(3), f_rot, PmxBoneTail::Offset([0.0, 0.0, -0.5]), None),
            make_bone("左腕", "arm_L", [1.5, 16.0, 0.0], Some(1), f_rot, PmxBoneTail::Offset([2.0, -2.0, 0.0]), None),
            make_bone(
                "左腕捩",
                "arm twist_L",
                [2.5, 15.0, 0.0],
                Some(6),
                f_append,
                PmxBoneTail::Offset([1.0, -1.0, 0.0]),
                Some(PmxBoneInherit {
                    parent_index: Some(6),
                    weight: 0.5,
                    inherit_rotation: true,
                    inherit_translation: false,
                    is_local: false,
                }),
            ),
            make_bone("左ひじ", "elbow_L", [3.5, 14.0, 0.0], Some(6), f_rot, PmxBoneTail::Offset([2.0, -2.0, 0.0]), None),
            make_bone("左手首", "wrist_L", [5.5, 12.0, 0.0], Some(8), f_rot, PmxBoneTail::Offset([0.5, -0.5, 0.0]), None),
            make_bone("右腕", "arm_R", [-1.5, 16.0, 0.0], Some(1), f_rot, PmxBoneTail::Offset([-2.0, -2.0, 0.0]), None),
            make_bone("右ひじ", "elbow_R", [-3.5, 14.0, 0.0], Some(10), f_rot, PmxBoneTail::Offset([-2.0, -2.0, 0.0]), None),
            make_bone("右手首", "wrist_R", [-5.5, 12.0, 0.0], Some(11), f_rot, PmxBoneTail::Offset([-0.5, -0.5, 0.0]), None),
            make_bone("左足", "leg_L", [1.0, 9.5, 0.0], Some(0), f_rot, PmxBoneTail::Offset([0.0, -8.5, 0.0]), None),
            make_bone("左足首", "ankle_L", [1.0, 1.0, 0.0], Some(13), f_rot, PmxBoneTail::Offset([0.0, -1.0, -1.0]), None),
            make_bone("髪1", "hair1", [0.0, 18.5, 1.0], Some(3), f_rot, PmxBoneTail::Offset([0.0, -2.0, 0.0]), None),
            make_bone("髪2", "hair2", [0.0, 16.5, 1.0], Some(15), f_rot, PmxBoneTail::Offset([0.0, -2.0, 0.0]), None),
        ];

        // Front-facing face triangle in LH PMX (z = -1.0 -> RH z = +1.0 * 0.08 = +0.08)
        // LH CW winding from front (-Z viewer looking toward +Z):
        // v0 = (-0.5, 18.0, -1.0) (viewer right / char right)
        // v1 = ( 0.0, 19.0, -1.0) (top)
        // v2 = ( 0.5, 18.0, -1.0) (viewer left / char left)
        // In RH (+Z toward viewer): p0=(-0.04, 1.44, 0.08), p1=(0, 1.52, 0.08), p2=(0.04, 1.44, 0.08)
        // Reversed [0, 2, 1]: (p2 - p0) x (p1 - p0) = (+0.08, 0, 0) x (+0.04, +0.08, 0) = (0, 0, +0.0064) -> +Z!
        // Plus body extent vertices for framing (foot at y=0.0, head top at y=20.0, arm tips).
        let vertices = vec![
            PmxVertex {
                position: [-0.5, 18.0, -1.0],
                normal: [0.0, 0.0, -1.0],
                uv: [0.0, 0.0],
                skin: PmxSkinWeight::Bdef1 { bone: Some(3) },
                edge_scale: 1.0,
            },
            PmxVertex {
                position: [0.0, 19.0, -1.0],
                normal: [0.0, 0.0, -1.0],
                uv: [0.5, 1.0],
                skin: PmxSkinWeight::Bdef1 { bone: Some(3) },
                edge_scale: 1.0,
            },
            PmxVertex {
                position: [0.5, 18.0, -1.0],
                normal: [0.0, 0.0, -1.0],
                uv: [1.0, 0.0],
                skin: PmxSkinWeight::Bdef1 { bone: Some(3) },
                edge_scale: 1.0,
            },
            // Body triangle spanning foot (y=0) to head/arm so full-body bounds cover [0..1.6m]
            PmxVertex {
                position: [-1.0, 0.0, 0.0],
                normal: [0.0, 0.0, -1.0],
                uv: [0.0, 0.0],
                skin: PmxSkinWeight::Bdef2 {
                    bones: [Some(14), Some(0)],
                    weight0: 0.8,
                },
                edge_scale: 1.0,
            },
            PmxVertex {
                position: [1.0, 0.0, 0.0],
                normal: [0.0, 0.0, -1.0],
                uv: [1.0, 0.0],
                skin: PmxSkinWeight::Bdef4 {
                    bones: [Some(14), Some(0), None, None],
                    weights: [0.7, 0.3, 0.0, 0.0],
                },
                edge_scale: 1.0,
            },
            PmxVertex {
                position: [0.0, 20.0, 0.0],
                normal: [0.0, 0.0, -1.0],
                uv: [0.5, 1.0],
                skin: PmxSkinWeight::Sdef {
                    bones: [Some(3), Some(2)],
                    weight0: 0.9,
                    c: [0.0; 3],
                    r0: [0.0; 3],
                    r1: [0.0; 3],
                },
                edge_scale: 1.0,
            },
        ];

        let indices = vec![0, 1, 2, 3, 5, 4];

        let materials = vec![PmxMaterial {
            name_local: "顔".to_string(),
            name_universal: "Face".to_string(),
            diffuse: [1.0, 1.0, 1.0, 1.0],
            specular: [0.0; 3],
            specular_strength: 0.0,
            ambient: [0.6, 0.6, 0.6],
            flags: PmxMaterialFlags(0x10),
            edge_color: [0.1, 0.1, 0.1, 1.0],
            edge_scale: 1.0,
            texture_index: Some(0),
            env_texture_index: None,
            env_blend_mode: PmxEnvBlendMode::Disabled,
            toon: PmxToonRef::Shared(0),
            memo: String::new(),
            index_count: 6,
        }];

        // Morphs:
        // 0: "あ" (Vertex morph on vertex 0: +0.5 Y in MMD -> +0.04 Y in meters)
        // 1: "smile_sub" (Vertex morph on vertex 2: +0.25 X in MMD -> +0.02 X in meters)
        // 2: "笑い" (Group morph referencing morph 1 with weight 1.0)
        // 3: "怒り" (Cyclic Group morph -> morph 4)
        // 4: "cycle_b" (Cyclic Group morph -> morph 3)
        let morphs = vec![
            PmxMorph {
                name_local: "あ".to_string(),
                name_universal: "a".to_string(),
                panel: 3,
                kind: PmxMorphKind::Vertex(vec![PmxVertexMorphOffset {
                    vertex_index: 0,
                    translation: [0.0, -0.5, -0.25],
                }]),
            },
            PmxMorph {
                name_local: "smile_sub".to_string(),
                name_universal: "".to_string(),
                panel: 2,
                kind: PmxMorphKind::Vertex(vec![PmxVertexMorphOffset {
                    vertex_index: 2,
                    translation: [0.25, 0.5, 0.0],
                }]),
            },
            PmxMorph {
                name_local: "笑い".to_string(),
                name_universal: "happy".to_string(),
                panel: 2,
                kind: PmxMorphKind::Group(vec![PmxGroupMorphOffset {
                    morph_index: Some(1),
                    weight: 1.0,
                }]),
            },
            PmxMorph {
                name_local: "怒り".to_string(),
                name_universal: "angry".to_string(),
                panel: 2,
                kind: PmxMorphKind::Group(vec![PmxGroupMorphOffset {
                    morph_index: Some(4),
                    weight: 1.0,
                }]),
            },
            PmxMorph {
                name_local: "cycle_b".to_string(),
                name_universal: "".to_string(),
                panel: 2,
                kind: PmxMorphKind::Group(vec![PmxGroupMorphOffset {
                    morph_index: Some(3),
                    weight: 1.0,
                }]),
            },
        ];

        let rigid_bodies = vec![
            PmxRigidBody {
                name_local: "頭コリダ".to_string(),
                name_universal: "HeadCollider".to_string(),
                bone_index: Some(3),
                group_id: 0,
                collision_mask: 0xFFFF,
                shape: PmxRigidBodyShape::Sphere,
                shape_size: [1.5, 0.0, 0.0],
                position: [0.0, 18.0, 0.0],
                rotation: [0.0, 0.0, 0.0],
                mass: 1.0,
                linear_damping: 0.5,
                angular_damping: 0.5,
                repulsion: 0.0,
                friction: 0.5,
                physics_mode: PmxPhysicsMode::Static,
            },
            PmxRigidBody {
                name_local: "髪物理1".to_string(),
                name_universal: "HairDyn1".to_string(),
                bone_index: Some(15),
                group_id: 1,
                collision_mask: 0x0001, // collides with group 0
                shape: PmxRigidBodyShape::Capsule,
                shape_size: [0.3, 1.5, 0.0],
                position: [0.0, 17.5, 1.0],
                rotation: [0.0, 0.0, 0.0],
                mass: 1.0,
                linear_damping: 0.4,
                angular_damping: 0.6,
                repulsion: 0.0,
                friction: 0.5,
                physics_mode: PmxPhysicsMode::Dynamic,
            },
            PmxRigidBody {
                name_local: "髪物理2".to_string(),
                name_universal: "HairDyn2".to_string(),
                bone_index: Some(16),
                group_id: 1,
                collision_mask: 0x0001,
                shape: PmxRigidBodyShape::Capsule,
                shape_size: [0.3, 1.5, 0.0],
                position: [0.0, 15.5, 1.0],
                rotation: [0.0, 0.0, 0.0],
                mass: 1.0,
                linear_damping: 0.4,
                angular_damping: 0.6,
                repulsion: 0.0,
                friction: 0.5,
                physics_mode: PmxPhysicsMode::Dynamic,
            },
        ];

        PmxDocument {
            header: PmxHeader {
                version: 2.0,
                encoding: PmxTextEncoding::Utf8,
                additional_vec4_count: 0,
                vertex_index_size: 2,
                texture_index_size: 1,
                material_index_size: 1,
                bone_index_size: 1,
                morph_index_size: 1,
                rigid_body_index_size: 1,
            },
            info: PmxModelInfo {
                name_local: "テストモデル".to_string(),
                name_universal: "SyntheticPmxModel".to_string(),
                comment_local: String::new(),
                comment_universal: String::new(),
            },
            vertices,
            indices,
            textures: vec![texture_rel_path.to_string()],
            materials,
            bones,
            morphs,
            rigid_bodies,
            joints: Vec::new(),
        }
    }

    fn serialize_pmx(doc: &PmxDocument) -> Vec<u8> {
        let mut w = PmxWriter::new();
        w.push_text(&doc.info.name_local);
        w.push_text(&doc.info.name_universal);
        w.push_text(&doc.info.comment_local);
        w.push_text(&doc.info.comment_universal);

        w.push_i32(doc.vertices.len() as i32);
        for v in &doc.vertices {
            w.push_vec3(v.position);
            w.push_vec3(v.normal);
            w.push_vec2(v.uv);
            match v.skin {
                PmxSkinWeight::Bdef1 { bone } => {
                    w.push_u8(0);
                    w.push_signed_i8(bone);
                }
                PmxSkinWeight::Bdef2 { bones, weight0 } => {
                    w.push_u8(1);
                    w.push_signed_i8(bones[0]);
                    w.push_signed_i8(bones[1]);
                    w.push_f32(weight0);
                }
                PmxSkinWeight::Bdef4 { bones, weights } => {
                    w.push_u8(2);
                    for b in bones {
                        w.push_signed_i8(b);
                    }
                    for wt in weights {
                        w.push_f32(wt);
                    }
                }
                PmxSkinWeight::Sdef {
                    bones,
                    weight0,
                    c,
                    r0,
                    r1,
                } => {
                    w.push_u8(3);
                    w.push_signed_i8(bones[0]);
                    w.push_signed_i8(bones[1]);
                    w.push_f32(weight0);
                    w.push_vec3(c);
                    w.push_vec3(r0);
                    w.push_vec3(r1);
                }
                PmxSkinWeight::Qdef { bones, weights } => {
                    w.push_u8(4);
                    for b in bones {
                        w.push_signed_i8(b);
                    }
                    for wt in weights {
                        w.push_f32(wt);
                    }
                }
            }
            w.push_f32(v.edge_scale);
        }

        w.push_i32(doc.indices.len() as i32);
        for &idx in &doc.indices {
            w.push_u16(idx as u16);
        }

        w.push_i32(doc.textures.len() as i32);
        for tex in &doc.textures {
            w.push_text(tex);
        }

        w.push_i32(doc.materials.len() as i32);
        for mat in &doc.materials {
            w.push_text(&mat.name_local);
            w.push_text(&mat.name_universal);
            w.push_vec4(mat.diffuse);
            w.push_vec3(mat.specular);
            w.push_f32(mat.specular_strength);
            w.push_vec3(mat.ambient);
            w.push_u8(mat.flags.0);
            w.push_vec4(mat.edge_color);
            w.push_f32(mat.edge_scale);
            w.push_signed_i8(mat.texture_index);
            w.push_signed_i8(mat.env_texture_index);
            w.push_u8(match mat.env_blend_mode {
                PmxEnvBlendMode::Disabled => 0,
                PmxEnvBlendMode::Multiply => 1,
                PmxEnvBlendMode::Additive => 2,
                PmxEnvBlendMode::SubTexture => 3,
            });
            match mat.toon {
                PmxToonRef::Texture(t) => {
                    w.push_u8(0);
                    w.push_signed_i8(t);
                }
                PmxToonRef::Shared(s) => {
                    w.push_u8(1);
                    w.push_u8(s);
                }
            }
            w.push_text(&mat.memo);
            w.push_i32(mat.index_count as i32);
        }

        w.push_i32(doc.bones.len() as i32);
        for b in &doc.bones {
            w.push_text(&b.name_local);
            w.push_text(&b.name_universal);
            w.push_vec3(b.position);
            w.push_signed_i8(b.parent_index);
            w.push_i32(b.layer);
            w.push_u16(b.flags.0);
            match b.tail {
                PmxBoneTail::Offset(off) => w.push_vec3(off),
                PmxBoneTail::Bone(idx) => w.push_signed_i8(idx),
            }
            if let Some(inh) = b.inherit {
                w.push_signed_i8(inh.parent_index);
                w.push_f32(inh.weight);
            }
        }

        w.push_i32(doc.morphs.len() as i32);
        for m in &doc.morphs {
            w.push_text(&m.name_local);
            w.push_text(&m.name_universal);
            w.push_u8(m.panel);
            match &m.kind {
                PmxMorphKind::Group(offs) => {
                    w.push_u8(0);
                    w.push_i32(offs.len() as i32);
                    for o in offs {
                        w.push_signed_i8(o.morph_index);
                        w.push_f32(o.weight);
                    }
                }
                PmxMorphKind::Vertex(offs) => {
                    w.push_u8(1);
                    w.push_i32(offs.len() as i32);
                    for o in offs {
                        w.push_u16(o.vertex_index as u16);
                        w.push_vec3(o.translation);
                    }
                }
                _ => panic!("unexpected morph kind in test serializer"),
            }
        }

        w.push_i32(0); // display frames
        w.push_i32(doc.rigid_bodies.len() as i32);
        for rb in &doc.rigid_bodies {
            w.push_text(&rb.name_local);
            w.push_text(&rb.name_universal);
            w.push_signed_i8(rb.bone_index);
            w.push_u8(rb.group_id);
            w.push_u16(rb.collision_mask);
            w.push_u8(match rb.shape {
                PmxRigidBodyShape::Sphere => 0,
                PmxRigidBodyShape::Box => 1,
                PmxRigidBodyShape::Capsule => 2,
            });
            w.push_vec3(rb.shape_size);
            w.push_vec3(rb.position);
            w.push_vec3(rb.rotation);
            w.push_f32(rb.mass);
            w.push_f32(rb.linear_damping);
            w.push_f32(rb.angular_damping);
            w.push_f32(rb.repulsion);
            w.push_f32(rb.friction);
            w.push_u8(match rb.physics_mode {
                PmxPhysicsMode::Static => 0,
                PmxPhysicsMode::Dynamic => 1,
                PmxPhysicsMode::DynamicWithBonePosition => 2,
            });
        }
        w.push_i32(0); // joints
        w.buf
    }

    #[test]
    fn full_pmx_compile_load_coordinates_calibration_append_physics_and_morphs() {
        let tmp = TempDirGuard::new("full");
        let tex_dir = tmp.path.join("tex");
        fs::create_dir_all(&tex_dir).unwrap();

        let img = RgbaImage::from_fn(2, 2, |_, _| Rgba([240, 200, 180, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();
        fs::write(tex_dir.join("face.png"), &png_bytes).unwrap();

        let doc = build_synthetic_pmx_document(r"Tex\Face.PNG");
        let pmx_bytes = serialize_pmx(&doc);
        let pmx_path = tmp.path.join("model.pmx");
        fs::write(&pmx_path, &pmx_bytes).unwrap();

        // 1. Registry load
        let registry = AvatarLoaderRegistry::with_default_loaders();
        let model = registry.load_from_path(&pmx_path).unwrap();
        assert_eq!(model.format, AvatarFormat::Pmx);
        assert_eq!(model.name, "SyntheticPmxModel");
        assert_eq!(model.textures.len(), 1);
        assert_eq!(model.materials[0].texture_index, Some(0));
        assert!(model.materials[0].outline.is_some());
        assert!(model.has_append_bones);
        assert!(!model.spring_system.is_empty());

        // 2. Coordinate conversion & triangle winding (+Z forward, +X left arm, -X right arm)
        let prim = &model.primitives[0];
        let p0 = Vec3::from_array(prim.positions[prim.indices[0] as usize]);
        let p1 = Vec3::from_array(prim.positions[prim.indices[1] as usize]);
        let p2 = Vec3::from_array(prim.positions[prim.indices[2] as usize]);
        let ccw_normal = (p1 - p0).cross(p2 - p0).normalize();
        assert!(
            ccw_normal.z > 0.99,
            "reversed winding must face +Z, got {ccw_normal:?}"
        );
        assert!(prim.positions[0][2] > 0.0, "face must be in +Z");

        let mut rig = AvatarRig::new(&model);

        // 3. Framing & eye_viewport_uv
        let (u, v) = model.framing.eye_viewport_uv(260.0 / 320.0);
        assert!(u.is_finite() && v.is_finite());
        assert!(
            (u - 0.5).abs() < 0.1,
            "expected eye u near 0.5, got {u}"
        );
        assert!(v < 0.35, "expected eye v in upper viewport (<0.35), got {v}");

        // 4. A-pose calibration to canonical T-pose (+X left arm, -X right arm)
        let identity_pose = NormalizedPose::default();
        let worlds_tpose = rig
            .evaluate_normalized_worlds(&model, &identity_pose, 1.0 / 60.0)
            .to_vec();
        let l_arm = worlds_tpose[6].w_axis.truncate();
        let l_elbow = worlds_tpose[8].w_axis.truncate();
        let r_arm = worlds_tpose[10].w_axis.truncate();
        let r_elbow = worlds_tpose[11].w_axis.truncate();
        let l_dir = (l_elbow - l_arm).normalize();
        let r_dir = (r_elbow - r_arm).normalize();
        assert!(
            (l_dir - Vec3::X).length() < 1e-3,
            "calibrated left arm must point +X, got {l_dir:?}"
        );
        assert!(
            (r_dir - Vec3::NEG_X).length() < 1e-3,
            "calibrated right arm must point -X, got {r_dir:?}"
        );
        assert!(l_arm.x > 0.0 && r_arm.x < 0.0);

        // 5. Append bone (左腕捩 idx 7 inherits 50% rotation from 左腕 idx 6) + SpringBone physics
        let mut arm_rot_pose = NormalizedPose::default();
        arm_rot_pose.set_bone(
            HumanoidBone::LeftUpperArm,
            Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        );
        for _ in 0..8 {
            let worlds = rig.evaluate_normalized_worlds(&model, &arm_rot_pose, 1.0 / 60.0);
            for m in worlds {
                assert!(m.is_finite());
            }
        }
        let worlds_after = rig
            .evaluate_normalized_worlds(&model, &arm_rot_pose, 1.0 / 60.0)
            .to_vec();
        let (_, arm_world_rot, _) = worlds_after[6].to_scale_rotation_translation();
        let (_, twist_world_rot, _) = worlds_after[7].to_scale_rotation_translation();
        let (_, tpose_arm_rot, _) = worlds_tpose[6].to_scale_rotation_translation();
        let (_, tpose_twist_rot, _) = worlds_tpose[7].to_scale_rotation_translation();
        // Relative rotation between twist bone and arm bone should reflect the 50% inherited delta
        assert!(
            !twist_world_rot.abs_diff_eq(tpose_twist_rot, 0.1),
            "append twist bone must rotate when LeftUpperArm rotates"
        );
        let twist_local_delta = (arm_world_rot.inverse() * twist_world_rot)
            * (tpose_arm_rot.inverse() * tpose_twist_rot).inverse();
        let angle = twist_local_delta.to_axis_angle().1;
        assert!(
            (angle - std::f32::consts::FRAC_PI_4).abs() < 0.05,
            "expected ~45 deg (50% of 90 deg) on append bone, got {angle}"
        );

        // 6. Morph deformation (Aa vertex morph & Happy group morph) + reset to rest
        let rest_pose = AvatarPose::default();
        let rest_snap = rig.evaluate(&model, &rest_pose, 1.0 / 60.0, 1.0);
        let rest_verts = evaluate_skinned_vertices_reference(&model, rest_snap);

        let aa_pose = AvatarPose {
            vowels: VowelWeights {
                aa: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let aa_snap = rig.evaluate(&model, &aa_pose, 1.0 / 60.0, 1.0);
        let aa_verts = evaluate_skinned_vertices_reference(&model, aa_snap);
        let v0_delta = Vec3::from_array(aa_verts[0].position) - Vec3::from_array(rest_verts[0].position);
        let expected_aa = convert_pmx_pos([0.0, -0.5, -0.25]);
        assert!(
            (v0_delta - expected_aa).length() < 1e-4,
            "Aa morph mismatch: got {v0_delta:?}, expected {expected_aa:?}"
        );

        let happy_pose = AvatarPose {
            emotion_weights: EmotionWeights {
                happy: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let happy_snap = rig.evaluate(&model, &happy_pose, 1.0 / 60.0, 1.0);
        let happy_verts = evaluate_skinned_vertices_reference(&model, happy_snap);
        let v2_delta =
            Vec3::from_array(happy_verts[2].position) - Vec3::from_array(rest_verts[2].position);
        let expected_happy = convert_pmx_pos([0.25, 0.5, 0.0]);
        assert!(
            (v2_delta - expected_happy).length() < 1e-4,
            "Happy group morph mismatch: got {v2_delta:?}, expected {expected_happy:?}"
        );

        // Cyclic group morph "怒り" <-> "cycle_b" produced zero deltas safely without overflow
        assert!(!model.expressions.contains_key(&ExpressionKey::Angry));

        // Reset back to rest pose
        let reset_snap = rig.evaluate(&model, &rest_pose, 1.0 / 60.0, 1.0);
        let reset_verts = evaluate_skinned_vertices_reference(&model, reset_snap);
        assert!(
            (Vec3::from_array(reset_verts[0].position) - Vec3::from_array(rest_verts[0].position))
                .length()
                < 1e-5
        );
        assert!(
            (Vec3::from_array(reset_verts[2].position) - Vec3::from_array(rest_verts[2].position))
                .length()
                < 1e-5
        );
    }

    #[test]
    fn missing_textures_empty_bones_and_out_of_range_indices_do_not_fail_load() {
        let tmp = TempDirGuard::new("edge");
        let mut doc = build_synthetic_pmx_document("missing/nonexistent.tga");
        // Empty bones, out-of-range vertex index in indices, and out-of-range morph vertex
        doc.bones.clear();
        doc.rigid_bodies.clear();
        doc.indices.extend_from_slice(&[0, 999, 1]);
        doc.materials[0].index_count = doc.indices.len() as u32;
        doc.morphs.push(PmxMorph {
            name_local: "い".to_string(),
            name_universal: "i".to_string(),
            panel: 3,
            kind: PmxMorphKind::Vertex(vec![PmxVertexMorphOffset {
                vertex_index: 9999,
                translation: [1.0, 0.0, 0.0],
            }]),
        });

        let resolver = AssetResolver::new(&tmp.path);
        let model = compile_pmx_document(&doc, Some(&resolver as &dyn AssetSource)).unwrap();
        assert!(model.textures.is_empty());
        assert_eq!(model.materials[0].texture_index, None);
        assert_eq!(model.nodes.len(), 1);
        assert_eq!(model.primitives[0].indices.len(), 6);
    }

    #[test]
    fn preserves_valid_custom_normals_on_partial_degenerate_vertices_and_converts_ik_limits() {
        let mut doc = build_synthetic_pmx_document("");
        doc.textures.clear();
        doc.materials[0].texture_index = None;

        // Replace vertices with 1 triangle: 2 custom anime normals + 1 zero normal
        let custom_n0 = Vec3::new(0.6, 0.8, 0.0).normalize();
        let custom_n1 = Vec3::new(-0.3, 0.9, -0.3).normalize();
        doc.vertices = vec![
            PmxVertex {
                position: [-1.0, 0.0, 0.0],
                normal: custom_n0.to_array(),
                uv: [0.0, 0.0],
                skin: PmxSkinWeight::Bdef1 { bone: Some(0) },
                edge_scale: 1.0,
            },
            PmxVertex {
                position: [0.0, 1.0, 0.0],
                normal: custom_n1.to_array(),
                uv: [0.5, 1.0],
                skin: PmxSkinWeight::Bdef1 { bone: Some(0) },
                edge_scale: 1.0,
            },
            PmxVertex {
                position: [1.0, 0.0, 0.0],
                normal: [0.0, 0.0, 0.0], // degenerate normal
                uv: [1.0, 0.0],
                skin: PmxSkinWeight::Bdef1 { bone: Some(0) },
                edge_scale: 1.0,
            },
        ];
        doc.indices = vec![0, 1, 2];
        doc.materials[0].index_count = 3;

        // Add an IK bone targeting LeftFoot (14) with link LeftUpperLeg (13)
        doc.bones.push(PmxBone {
            name_local: "左足ＩＫ".to_string(),
            name_universal: "leg IK_L".to_string(),
            position: [1.0, 1.0, 0.0],
            parent_index: Some(0),
            layer: 0,
            flags: PmxBoneFlags(0x0020),
            tail: PmxBoneTail::Offset([0.0, -1.0, 0.0]),
            inherit: None,
            fixed_axis: None,
            local_axes: None,
            external_parent_key: None,
            ik: Some(PmxIkData {
                target_index: Some(14),
                loop_count: 40,
                limit_radian: 1.0,
                links: vec![PmxIkLink {
                    bone_index: Some(13),
                    angle_limit: Some(([-2.5, -0.2, -0.3], [-0.1, 0.4, 0.5])),
                }],
            }),
        });

        let model = compile_pmx_document(&doc, None).unwrap();
        let prim = &model.primitives[0];
        let expected_n0 = convert_pmx_normal(custom_n0.to_array());
        let expected_n1 = convert_pmx_normal(custom_n1.to_array());
        assert!(
            (Vec3::from_array(prim.normals[0]) - Vec3::from_array(expected_n0)).length() < 1e-5,
            "custom normal 0 must be preserved"
        );
        assert!(
            (Vec3::from_array(prim.normals[1]) - Vec3::from_array(expected_n1)).length() < 1e-5,
            "custom normal 1 must be preserved"
        );
        let fallback_n2 = Vec3::from_array(prim.normals[2]);
        assert!(fallback_n2.is_finite());
        assert!((fallback_n2.length() - 1.0).abs() < 1e-5);
        assert!(
            fallback_n2.z > 0.99,
            "fallback normal for CCW +Z triangle should face +Z, got {fallback_n2:?}"
        );

        assert_eq!(model.ik_chains.len(), 1);
        let (lim_min, lim_max) = model.ik_chains[0].links[0].angle_limit.unwrap();
        assert!((lim_min - Vec3::new(0.1, -0.4, -0.3)).length() < 1e-5);
        assert!((lim_max - Vec3::new(2.5, 0.2, 0.5)).length() < 1e-5);
    }
}
