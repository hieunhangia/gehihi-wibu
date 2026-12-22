use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec3, Vec4};

use crate::humanoid::{
    ExpressionKey, ExpressionMetadata, ExpressionOverrideType, HumanoidBone, NormalizedPose,
    RigCalibration,
};
use crate::spring::SpringBoneSystem;
use crate::state::AvatarPose;

static NEXT_MODEL_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_model_id() -> u64 {
    NEXT_MODEL_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AvatarFormat {
    Vrm0,
    Vrm1,
    Pmx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Mask,
    Blend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SphereMapMode {
    #[default]
    None,
    Multiply,
    Additive,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutlineSpec {
    pub color: [f32; 4],
    pub width: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SparseMorphDelta {
    pub local_vert: u32,
    pub pos_delta: [f32; 3],
    pub norm_delta: [f32; 3],
}

#[derive(Debug, Clone, Default)]
pub struct SparseMorphTarget {
    pub deltas: Vec<SparseMorphDelta>,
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
pub struct AvatarTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct AvatarMaterial {
    pub base_color_factor: [f32; 4],
    pub shade_color_factor: [f32; 4],
    pub texture_index: Option<usize>,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub unlit: bool,
    pub toon_texture_index: Option<usize>,
    pub sphere_texture_index: Option<usize>,
    pub sphere_mode: SphereMapMode,
    pub outline: Option<OutlineSpec>,
}

impl Default for AvatarMaterial {
    fn default() -> Self {
        Self {
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            shade_color_factor: [0.72, 0.70, 0.78, 1.0],
            texture_index: None,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            unlit: false,
            toon_texture_index: None,
            sphere_texture_index: None,
            sphere_mode: SphereMapMode::None,
            outline: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppendTransform {
    pub source_node: usize,
    pub ratio: f32,
    pub inherit_rotation: bool,
    pub inherit_translation: bool,
    pub is_local: bool,
}

#[derive(Debug, Clone)]
pub struct AvatarNode {
    pub name: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub append: Option<AppendTransform>,
}

impl Default for AvatarNode {
    fn default() -> Self {
        Self {
            name: String::new(),
            parent: None,
            children: Vec::new(),
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
            append: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IkLinkSpec {
    pub node_index: usize,
    pub angle_limit: Option<(Vec3, Vec3)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IkChainSpec {
    pub target_node: usize,
    pub effector_node: usize,
    pub iterations: u32,
    pub max_angle_rad: f32,
    pub links: Vec<IkLinkSpec>,
}

#[derive(Debug, Clone)]
pub struct AvatarSkin {
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Vec<Mat4>,
}

#[derive(Debug, Clone)]
pub struct AvatarPrimitive {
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
    pub morph_targets: Vec<SparseMorphTarget>,
}

#[derive(Debug, Clone, Copy)]
pub struct CameraMatrices {
    pub eye: Vec3,
    pub target: Vec3,
    pub view_proj: Mat4,
}

#[derive(Debug, Clone, Copy)]
pub struct CameraFraming {
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub center: Vec3,
    pub half_extents: Vec3,
    pub eye: Vec3,
    pub target: Vec3,
    pub eye_world_pos: Vec3,
    pub fov_y_rad: f32,
}

impl CameraFraming {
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

    pub fn camera_for_aspect(&self, viewport_aspect: f32) -> CameraMatrices {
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

        CameraMatrices {
            eye,
            target,
            view_proj,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuSkinAttr {
    pub joints: [u32; 4],
    pub weights: [f32; 4],
}

#[derive(Debug, Clone, Copy)]
pub struct DrawChunk {
    pub material_index: usize,
    pub vertex_offset: u32,
    pub index_offset: u32,
    pub index_count: u32,
}

#[derive(Debug, Clone)]
pub struct MorphPrimSpan {
    pub prim_index: usize,
    pub mesh_index: usize,
    pub vertex_offset: u32,
    pub vertex_count: u32,
    pub affected_start: u32,
    pub affected_count: u32,
    pub sparse_targets: Vec<SparseMorphTarget>,
}

#[derive(Debug, Clone)]
pub struct GpuStaticMesh {
    pub base_vertices: Vec<GpuVertex>,
    pub skin_attrs: Vec<GpuSkinAttr>,
    pub indices: Vec<u32>,
    pub opaque_chunks: Vec<DrawChunk>,
    pub blend_chunks: Vec<DrawChunk>,
    pub skin_matrix_offsets: Vec<u32>,
    pub node_matrix_offset: u32,
    pub total_matrix_count: usize,
    pub morph_spans: Vec<MorphPrimSpan>,
}

#[derive(Debug, Clone)]
pub struct MorphPatch {
    /// Global vertex offset in `GpuStaticMesh::base_vertices` (`span.vertex_offset + span.affected_start`).
    pub vertex_offset: u32,
    /// Monotonically incremented only when THIS span's morph weights change.
    pub revision: u64,
    /// Contiguous morphed vertices of length `span.affected_count`.
    pub vertices: Vec<GpuVertex>,
}

#[derive(Debug)]
pub struct FrameSnapshot {
    pub model_id: u64,
    pub view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 4],
    pub skin_matrices: Vec<[[f32; 4]; 4]>,
    pub morph_patches: Vec<MorphPatch>,
    pub morph_revision: u64,
    pub total_vertex_count: usize,
    pub total_index_count: usize,
}

#[derive(Debug)]
pub struct AvatarModel {
    pub id: u64,
    pub name: String,
    pub format: AvatarFormat,
    pub nodes: Vec<AvatarNode>,
    pub topo_order: Vec<usize>,
    pub eval_order: Vec<usize>,
    pub has_append_bones: bool,
    pub humanoid: HashMap<HumanoidBone, usize>,
    pub calibration: RigCalibration,
    pub expressions: HashMap<ExpressionKey, Vec<MorphBinding>>,
    pub expr_morph_targets: [Vec<ResolvedMorphBinding>; ExpressionKey::COUNT],
    pub skins: Vec<AvatarSkin>,
    pub materials: Vec<AvatarMaterial>,
    pub textures: Vec<AvatarTexture>,
    pub primitives: Vec<AvatarPrimitive>,
    pub spring_system: SpringBoneSystem,
    pub ik_chains: Vec<IkChainSpec>,
    pub framing: CameraFraming,
    pub gpu_mesh: GpuStaticMesh,
}

impl AvatarModel {
    /// Release CPU-side raw texture pixels and uncompiled primitives after GPU upload.
    pub fn release_cpu_upload_assets(&mut self) {
        self.textures.clear();
        self.textures.shrink_to_fit();
        self.primitives.clear();
        self.primitives.shrink_to_fit();
    }
}

/// Computes a deterministic topological order respecting both `parent -> child`
/// and `append.source_node -> node` dependencies.
pub fn compute_eval_order(nodes: &[AvatarNode]) -> Vec<usize> {
    let n = nodes.len();
    let mut in_degree = vec![0usize; n];
    let mut adj = vec![Vec::new(); n];

    for (idx, node) in nodes.iter().enumerate() {
        let mut parent_dep = None;
        if let Some(p) = node.parent
            && p < n
            && p != idx
        {
            adj[p].push(idx);
            in_degree[idx] += 1;
            parent_dep = Some(p);
        }
        if let Some(app) = node.append
            && app.source_node < n
            && app.source_node != idx
            && parent_dep != Some(app.source_node)
        {
            adj[app.source_node].push(idx);
            in_degree[idx] += 1;
        }
    }

    let mut queue = VecDeque::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            queue.push_back(idx);
        }
    }

    let mut eval_order = Vec::with_capacity(n);
    let mut visited = vec![false; n];
    while let Some(u) = queue.pop_front() {
        if visited[u] {
            continue;
        }
        visited[u] = true;
        eval_order.push(u);
        for &v in &adj[u] {
            in_degree[v] = in_degree[v].saturating_sub(1);
            if in_degree[v] == 0 && !visited[v] {
                queue.push_back(v);
            }
        }
    }

    for (idx, &seen) in visited.iter().enumerate() {
        if !seen {
            eval_order.push(idx);
        }
    }

    eval_order
}

/// Applies MMD-style append/grant transforms in topological evaluation order
/// using caller-provided scratch buffers to avoid per-frame heap allocations.
#[allow(clippy::too_many_arguments)]
pub fn apply_append_transforms_with_scratch(
    nodes: &[AvatarNode],
    eval_order: &[usize],
    rest_local_trans: &[Vec3],
    rest_local_rots: &[Quat],
    local_trans: &mut [Vec3],
    local_rots: &mut [Quat],
    eff_delta_rot: &mut Vec<Quat>,
    eff_delta_trans: &mut Vec<Vec3>,
) {
    let n = nodes.len();
    eff_delta_rot.clear();
    eff_delta_rot.resize(n, Quat::IDENTITY);
    eff_delta_trans.clear();
    eff_delta_trans.resize(n, Vec3::ZERO);

    for &idx in eval_order {
        if idx >= n {
            continue;
        }
        let mut d_rot = sanitize_quat(rest_local_rots[idx].inverse() * local_rots[idx]);
        let mut d_trans = sanitize_vec3(local_trans[idx] - rest_local_trans[idx]);

        if let Some(app) = nodes[idx].append
            && app.source_node < n
            && app.source_node != idx
            && app.ratio.is_finite()
            && app.ratio.abs() > 1e-6
        {
            if app.inherit_rotation {
                let mut src = eff_delta_rot[app.source_node];
                if src.w < 0.0 {
                    src = -src;
                }
                let scaled = sanitize_quat(Quat::from_scaled_axis(sanitize_vec3(
                    src.to_scaled_axis() * app.ratio,
                )));
                d_rot = sanitize_quat(d_rot * scaled);
                local_rots[idx] = sanitize_quat(rest_local_rots[idx] * d_rot);
            }
            if app.inherit_translation {
                let scaled_t = sanitize_vec3(eff_delta_trans[app.source_node] * app.ratio);
                d_trans = sanitize_vec3(d_trans + scaled_t);
                local_trans[idx] = sanitize_vec3(rest_local_trans[idx] + d_trans);
            }
        }

        eff_delta_rot[idx] = d_rot;
        eff_delta_trans[idx] = d_trans;
    }
}

/// Applies MMD-style append/grant transforms in topological evaluation order.
pub fn apply_append_transforms(
    nodes: &[AvatarNode],
    eval_order: &[usize],
    rest_local_trans: &[Vec3],
    rest_local_rots: &[Quat],
    local_trans: &mut [Vec3],
    local_rots: &mut [Quat],
) {
    let mut eff_delta_rot = Vec::new();
    let mut eff_delta_trans = Vec::new();
    apply_append_transforms_with_scratch(
        nodes,
        eval_order,
        rest_local_trans,
        rest_local_rots,
        local_trans,
        local_rots,
        &mut eff_delta_rot,
        &mut eff_delta_trans,
    );
}

pub fn evaluate_world_matrices(
    nodes: &[AvatarNode],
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

pub fn build_expr_morph_targets(
    expressions: &HashMap<ExpressionKey, Vec<MorphBinding>>,
    morph_spans: &[MorphPrimSpan],
) -> [Vec<ResolvedMorphBinding>; ExpressionKey::COUNT] {
    let mut table: [Vec<ResolvedMorphBinding>; ExpressionKey::COUNT] =
        std::array::from_fn(|_| Vec::new());
    for (key, bindings) in expressions {
        let slot = &mut table[key.index()];
        for b in bindings {
            for (span_idx, span) in morph_spans.iter().enumerate() {
                if span.mesh_index == b.mesh_index && b.morph_index < span.sparse_targets.len() {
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

/// Infers `override_blink = Block` for emotion expressions (primarily VRM 0.0 / PMX
/// that lack explicit VRM 1.0 override metadata) when their morphs move a significant
/// portion (>= 25%) of the vertices used by `Blink`.
pub fn infer_blink_override_metadata(
    expr_morph_targets: &[Vec<ResolvedMorphBinding>; ExpressionKey::COUNT],
    morph_spans: &[MorphPrimSpan],
    expression_meta: &mut [ExpressionMetadata; ExpressionKey::COUNT],
) {
    let mut blink_verts: HashSet<(usize, u32)> = HashSet::new();
    for b in &expr_morph_targets[ExpressionKey::Blink.index()] {
        if b.weight.abs() <= 1e-4 {
            continue;
        }
        if let Some(target) = morph_spans
            .get(b.span_idx)
            .and_then(|s| s.sparse_targets.get(b.morph_idx))
        {
            for d in &target.deltas {
                let sq = d.pos_delta[0] * d.pos_delta[0]
                    + d.pos_delta[1] * d.pos_delta[1]
                    + d.pos_delta[2] * d.pos_delta[2];
                if sq > 1e-10 {
                    blink_verts.insert((b.span_idx, d.local_vert));
                }
            }
        }
    }

    if blink_verts.len() < 8 {
        return;
    }

    const EMOTION_KEYS: [ExpressionKey; 5] = [
        ExpressionKey::Happy,
        ExpressionKey::Angry,
        ExpressionKey::Sad,
        ExpressionKey::Relaxed,
        ExpressionKey::Surprised,
    ];

    let mut moved_verts: HashSet<(usize, u32)> = HashSet::new();
    for key in EMOTION_KEYS {
        let meta = &mut expression_meta[key.index()];
        if meta.override_blink != ExpressionOverrideType::None {
            continue;
        }
        moved_verts.clear();
        for b in &expr_morph_targets[key.index()] {
            if b.weight.abs() <= 1e-4 {
                continue;
            }
            if let Some(target) = morph_spans
                .get(b.span_idx)
                .and_then(|s| s.sparse_targets.get(b.morph_idx))
            {
                for d in &target.deltas {
                    let sq = d.pos_delta[0] * d.pos_delta[0]
                        + d.pos_delta[1] * d.pos_delta[1]
                        + d.pos_delta[2] * d.pos_delta[2];
                    if sq > 1e-10 && blink_verts.contains(&(b.span_idx, d.local_vert)) {
                        moved_verts.insert((b.span_idx, d.local_vert));
                    }
                }
            }
        }
        if moved_verts.len() * 4 >= blink_verts.len() {
            meta.override_blink = ExpressionOverrideType::Block;
        }
    }
}

pub fn compute_fallback_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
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

fn framing_reference_pose() -> NormalizedPose {
    let mut pose = NormalizedPose::default();
    pose.set_bone(HumanoidBone::LeftUpperArm, Quat::from_rotation_z(-1.35));
    pose.set_bone(HumanoidBone::RightUpperArm, Quat::from_rotation_z(1.35));
    pose
}

pub fn compute_framing(
    calibration: &RigCalibration,
    nodes: &[AvatarNode],
    topo_order: &[usize],
    humanoid: &HashMap<HumanoidBone, usize>,
    skins: &[AvatarSkin],
    materials: &[AvatarMaterial],
    primitives: &[AvatarPrimitive],
) -> CameraFraming {
    let fov_y_rad = 32.0_f32.to_radians();
    let default_pose = framing_reference_pose();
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
        CameraFraming::from_bounds(min_v, max_v, fov_y_rad).with_eye_world_pos(eye_world_pos);
    tracing::debug!(
        bounds_min = ?framing.bounds_min,
        bounds_max = ?framing.bounds_max,
        center = ?framing.center,
        half_extents = ?framing.half_extents,
        eye = ?framing.eye,
        eye_world_pos = ?framing.eye_world_pos,
        "computed avatar camera framing"
    );
    framing
}

pub fn build_gpu_static_mesh(
    nodes: &[AvatarNode],
    skins: &[AvatarSkin],
    materials: &[AvatarMaterial],
    primitives: &[AvatarPrimitive],
) -> GpuStaticMesh {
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
        let rigid_fallback = GpuSkinAttr {
            joints: [rigid_matrix_index, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        };

        for i in 0..vert_count {
            base_vertices.push(GpuVertex {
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
                        let inv = 1.0 / out_sum;
                        for wk in &mut out_w {
                            *wk *= inv;
                        }
                        GpuSkinAttr {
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
        let chunk = DrawChunk {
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

        if !prim.morph_targets.is_empty() && vert_count > 0 {
            let mut min_v = u32::MAX;
            let mut max_v = 0u32;
            let mut has_delta = false;
            for target in &prim.morph_targets {
                for delta in &target.deltas {
                    min_v = min_v.min(delta.local_vert);
                    max_v = max_v.max(delta.local_vert);
                    has_delta = true;
                }
            }
            if has_delta && min_v <= max_v && (max_v as usize) < vert_count {
                morph_spans.push(MorphPrimSpan {
                    prim_index,
                    mesh_index: prim.mesh_index,
                    vertex_offset,
                    vertex_count: vert_count as u32,
                    affected_start: min_v,
                    affected_count: max_v - min_v + 1,
                    sparse_targets: prim.morph_targets.clone(),
                });
            }
        }
    }

    opaque_chunks.sort_by_key(|chunk| {
        let double_sided = materials
            .get(chunk.material_index)
            .is_some_and(|m| m.double_sided);
        (double_sided, chunk.material_index)
    });

    GpuStaticMesh {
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
    model: &AvatarModel,
    snapshot: &FrameSnapshot,
) -> Vec<GpuVertex> {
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
        (w.playful * 0.45).clamp(0.0, 1.0),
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

#[inline]
fn sanitize_quat(q: Quat) -> Quat {
    if q.is_finite() && q.length_squared() > 1e-8 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

#[inline]
fn sanitize_vec3(v: Vec3) -> Vec3 {
    if v.is_finite() { v } else { Vec3::ZERO }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_4;

    #[test]
    fn append_transforms_handle_ratios_chains_cycles_and_non_finite() {
        // Chain: node 2 (source=1, ratio=0.5) -> node 1 (source=0, ratio=0.5) -> node 0
        // Order of indices is intentionally reversed relative to dependency so compute_eval_order must sort them.
        let rest_rot_0 = Quat::IDENTITY;
        let rest_rot_1 = Quat::from_rotation_x(0.2);
        let rest_rot_2 = Quat::from_rotation_z(-0.3);

        let nodes = vec![
            AvatarNode {
                name: "A".to_string(),
                rotation: rest_rot_0,
                ..Default::default()
            },
            AvatarNode {
                name: "B".to_string(),
                parent: Some(0),
                rotation: rest_rot_1,
                append: Some(AppendTransform {
                    source_node: 0,
                    ratio: 0.5,
                    inherit_rotation: true,
                    inherit_translation: true,
                    is_local: true,
                }),
                ..Default::default()
            },
            AvatarNode {
                name: "C".to_string(),
                parent: Some(1),
                rotation: rest_rot_2,
                append: Some(AppendTransform {
                    source_node: 1,
                    ratio: -0.5,
                    inherit_rotation: true,
                    inherit_translation: true,
                    is_local: true,
                }),
                ..Default::default()
            },
        ];
        assert_eq!(compute_eval_order(&nodes), vec![0, 1, 2]);

        // Put dependent nodes earlier in node array to test topological ordering: A=2 -> B=1 -> C=0
        let rev = vec![
            AvatarNode {
                name: "C".to_string(),
                parent: Some(1),
                rotation: rest_rot_2,
                append: Some(AppendTransform {
                    source_node: 1,
                    ratio: -0.5,
                    inherit_rotation: true,
                    inherit_translation: true,
                    is_local: true,
                }),
                ..Default::default()
            },
            AvatarNode {
                name: "B".to_string(),
                parent: Some(2),
                rotation: rest_rot_1,
                append: Some(AppendTransform {
                    source_node: 2,
                    ratio: 0.5,
                    inherit_rotation: true,
                    inherit_translation: true,
                    is_local: true,
                }),
                ..Default::default()
            },
            AvatarNode {
                name: "A".to_string(),
                rotation: rest_rot_0,
                ..Default::default()
            },
        ];

        let order = compute_eval_order(&rev);
        assert_eq!(order, vec![2, 1, 0]);

        let rest_t = vec![Vec3::ZERO; 3];
        let rest_r = vec![rest_rot_2, rest_rot_1, rest_rot_0];
        let mut local_t = vec![Vec3::ZERO, Vec3::ZERO, Vec3::new(0.4, 0.0, 0.0)];
        let mut local_r = vec![
            rest_rot_2,
            rest_rot_1,
            Quat::from_rotation_y(FRAC_PI_4 * 2.0), // +90 deg on A (idx 2)
        ];

        apply_append_transforms(&rev, &order, &rest_t, &rest_r, &mut local_t, &mut local_r);

        // B (idx 1) has ratio +0.5 from A (+90 deg Y, +0.4 X) -> +45 deg Y delta, +0.2 X
        let b_delta_rot = (rest_rot_1.inverse() * local_r[1]).normalize();
        assert!(b_delta_rot.abs_diff_eq(Quat::from_rotation_y(FRAC_PI_4), 1e-4));
        assert!((local_t[1] - Vec3::new(0.2, 0.0, 0.0)).length() < 1e-5);

        // C (idx 0) has ratio -0.5 from B (+45 deg Y, +0.2 X) -> -22.5 deg Y delta, -0.1 X
        let c_delta_rot = (rest_rot_2.inverse() * local_r[0]).normalize();
        assert!(c_delta_rot.abs_diff_eq(Quat::from_rotation_y(-FRAC_PI_4 * 0.5), 1e-4));
        assert!((local_t[0] - Vec3::new(-0.1, 0.0, 0.0)).length() < 1e-5);

        // Cycle, self-reference, out-of-range source, and NaN/Inf ratios must remain finite and safe
        let bad_nodes = vec![
            AvatarNode {
                name: "SelfAndCycle0".to_string(),
                append: Some(AppendTransform {
                    source_node: 1,
                    ratio: 0.5,
                    inherit_rotation: true,
                    inherit_translation: true,
                    is_local: true,
                }),
                ..Default::default()
            },
            AvatarNode {
                name: "Cycle1".to_string(),
                append: Some(AppendTransform {
                    source_node: 0,
                    ratio: f32::NAN,
                    inherit_rotation: true,
                    inherit_translation: true,
                    is_local: true,
                }),
                ..Default::default()
            },
            AvatarNode {
                name: "SelfRef".to_string(),
                append: Some(AppendTransform {
                    source_node: 2,
                    ratio: f32::INFINITY,
                    inherit_rotation: true,
                    inherit_translation: true,
                    is_local: true,
                }),
                ..Default::default()
            },
            AvatarNode {
                name: "OutOfRange".to_string(),
                append: Some(AppendTransform {
                    source_node: 999,
                    ratio: 0.5,
                    inherit_rotation: true,
                    inherit_translation: true,
                    is_local: true,
                }),
                ..Default::default()
            },
        ];

        let bad_order = compute_eval_order(&bad_nodes);
        assert_eq!(bad_order.len(), bad_nodes.len());
        let mut sorted = bad_order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![0, 1, 2, 3]);

        let bad_rest_t = vec![Vec3::ZERO; 4];
        let bad_rest_r = vec![Quat::IDENTITY; 4];
        let mut bad_local_t = vec![Vec3::new(0.1, 0.0, 0.0); 4];
        let mut bad_local_r = vec![Quat::from_rotation_y(0.3); 4];
        apply_append_transforms(
            &bad_nodes,
            &bad_order,
            &bad_rest_t,
            &bad_rest_r,
            &mut bad_local_t,
            &mut bad_local_r,
        );
        for t in &bad_local_t {
            assert!(t.is_finite());
        }
        for r in &bad_local_r {
            assert!(r.is_finite() && r.is_normalized());
        }
    }

    #[test]
    fn build_gpu_static_mesh_normalizes_skin_weights_including_partial_oob_joints() {
        let nodes = vec![AvatarNode::default(), AvatarNode::default()];
        let skins = vec![AvatarSkin {
            joints: vec![0, 1],
            inverse_bind_matrices: vec![Mat4::IDENTITY, Mat4::IDENTITY],
        }];
        let materials = vec![AvatarMaterial::default()];
        let primitives = vec![AvatarPrimitive {
            mesh_index: 0,
            node_index: 0,
            skin_index: Some(0),
            material_index: 0,
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0], [0.0, 0.0, 1.0]],
            uvs: vec![[0.0, 0.0], [1.0, 0.0]],
            joints: vec![[0, 1, 0, 0], [0, 99, 0, 0]],
            weights: vec![[0.4, 0.4, 0.0, 0.0], [0.3, 0.7, 0.0, 0.0]],
            indices: vec![0, 1, 0],
            morph_targets: Vec::new(),
        }];

        let gpu = build_gpu_static_mesh(&nodes, &skins, &materials, &primitives);
        assert_eq!(gpu.skin_attrs.len(), 2);
        assert!((gpu.skin_attrs[0].weights[0] - 0.5).abs() < 1e-6);
        assert!((gpu.skin_attrs[0].weights[1] - 0.5).abs() < 1e-6);
        assert!((gpu.skin_attrs[1].weights[0] - 1.0).abs() < 1e-6);
        assert_eq!(gpu.skin_attrs[1].weights[1], 0.0);
    }

    #[test]
    fn release_cpu_upload_assets_clears_textures_and_primitives_while_preserving_gpu_mesh() {
        let nodes = vec![AvatarNode::default()];
        let skins = Vec::new();
        let materials = vec![AvatarMaterial::default()];
        let textures = vec![AvatarTexture {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        }];
        let primitives = vec![AvatarPrimitive {
            mesh_index: 0,
            node_index: 0,
            skin_index: None,
            material_index: 0,
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0]; 3],
            joints: Vec::new(),
            weights: Vec::new(),
            indices: vec![0, 1, 2],
            morph_targets: Vec::new(),
        }];
        let gpu_mesh = build_gpu_static_mesh(&nodes, &skins, &materials, &primitives);
        let calibration = RigCalibration::build(Quat::IDENTITY, &nodes, &[0], &HashMap::new());
        let framing = CameraFraming::from_bounds(Vec3::ZERO, Vec3::ONE, 0.5);

        let mut model = AvatarModel {
            id: next_model_id(),
            name: "Test".to_string(),
            format: AvatarFormat::Vrm1,
            nodes,
            topo_order: vec![0],
            eval_order: vec![0],
            has_append_bones: false,
            humanoid: HashMap::new(),
            calibration,
            expressions: HashMap::new(),
            expr_morph_targets: std::array::from_fn(|_| Vec::new()),
            skins,
            materials,
            textures,
            primitives,
            spring_system: SpringBoneSystem::default(),
            ik_chains: Vec::new(),
            framing,
            gpu_mesh,
        };

        assert_eq!(model.textures.len(), 1);
        assert_eq!(model.primitives.len(), 1);
        model.release_cpu_upload_assets();
        assert!(model.textures.is_empty());
        assert!(model.primitives.is_empty());
        assert_eq!(model.gpu_mesh.base_vertices.len(), 3);
        assert_eq!(model.gpu_mesh.indices.len(), 3);
    }
}
