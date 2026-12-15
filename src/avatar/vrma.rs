use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const DEFAULT_ANIMATIONS_SUBDIR: &str = "animations";
pub const REQUIRED_IDLE_CLIP: &str = "idle";
pub const RESERVED_LOOP_CLIPS: [&str; 4] = ["idle", "listening", "thinking", "speaking"];

use anyhow::{Context, Result, anyhow, bail};
use glam::{Mat4, Quat, Vec3, Vec4};
use serde_json::Value;

use crate::avatar::humanoid::{BoneMask, ExpressionKey, HumanoidBone, NormalizedPose};
use crate::avatar::vrm::{evaluate_world_matrices, extract_buffers, parse_nodes};

/// Interpolation mode for VRMA animation tracks (matching glTF 2.0 sampler modes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VrmaInterpolation {
    Step,
    Linear,
    CubicSpline,
}

/// Keyframed `Vec3` animation track (used for hips translation and expression weights).
#[derive(Debug, Clone)]
pub struct Vec3Track {
    pub times: Vec<f32>,
    /// For Step/Linear: `times.len()` values.
    /// For CubicSpline: `3 * times.len()` values packed as `[in_tangent, value, out_tangent]` per keyframe.
    pub values: Vec<Vec3>,
    pub interpolation: VrmaInterpolation,
}

/// Keyframed quaternion animation track stored as raw XYZW `Vec4` values.
#[derive(Debug, Clone)]
pub struct QuatTrack {
    pub times: Vec<f32>,
    /// For Step/Linear: `times.len()` values.
    /// For CubicSpline: `3 * times.len()` raw XYZW Vec4 tuples packed as `[in_tangent, value, out_tangent]` per keyframe.
    pub values: Vec<glam::Vec4>,
    pub interpolation: VrmaInterpolation,
}

/// Retargetable humanoid bone rotation track from a VRMA clip.
#[derive(Debug, Clone)]
pub struct VrmaBoneTrack {
    pub bone: HumanoidBone,
    pub rotation: QuatTrack,
    /// Source node parent's world rotation in VRMA rest pose.
    pub parent_rest_world_rot: Quat,
    /// Inverse of source node's world rotation in VRMA rest pose.
    pub node_rest_world_rot_inv: Quat,
}

/// Retargetable hips root translation track from a VRMA clip.
#[derive(Debug, Clone)]
pub struct VrmaHipsTranslationTrack {
    pub track: Vec3Track,
    pub rest_local_trans: Vec3,
    pub parent_rest_world_rot: Quat,
    pub parent_rest_world_scale: Vec3,
    /// Source VRMA hips rest world Y height (> 0.05, fallback 1.0).
    pub source_hips_height: f32,
}

/// Facial expression weight track from a VRMA clip.
#[derive(Debug, Clone)]
pub struct VrmaExpressionTrack {
    pub key: ExpressionKey,
    /// Expression weight is encoded in `translation.x` of the VRMA expression node.
    pub weight_track: Vec3Track,
}

/// Parsed VRM Animation 1.0 (`.vrma`) clip ready for zero-allocation sampling.
#[derive(Debug, Clone)]
pub struct VrmaClip {
    pub name: String,
    pub duration_sec: f32,
    pub loop_seam_blend_sec: f32,
    pub bone_mask: BoneMask,
    pub bone_tracks: Vec<VrmaBoneTrack>,
    pub hips_translation: Option<VrmaHipsTranslationTrack>,
    pub expression_tracks: Vec<VrmaExpressionTrack>,
}

/// Compute an adaptive loop-seam overlap crossfade duration for `clip`.
///
/// Returns `0.0` if the clip is too short or already seamless at `t = 0` vs `t = duration`.
pub fn compute_loop_seam_blend_sec(clip: &VrmaClip) -> f32 {
    if !clip.duration_sec.is_finite() || clip.duration_sec < 0.15 {
        return 0.0;
    }

    let start = clip.sample(0.0, false, 1.0);
    let end = clip.sample(clip.duration_sec, false, 1.0);

    let mut max_angle_rad = 0.0f32;
    for bone in HumanoidBone::ALL {
        if clip.bone_mask.contains(bone) {
            let bi = bone.index();
            let angle = start.bone_rotations[bi].angle_between(end.bone_rotations[bi]);
            if angle.is_finite() {
                max_angle_rad = max_angle_rad.max(angle);
            }
        }
    }

    let hips_dist = if clip.hips_translation.is_some() {
        let d = (start.hips_translation - end.hips_translation).length();
        if d.is_finite() { d } else { 0.0 }
    } else {
        0.0
    };

    let mut max_expr_diff = 0.0f32;
    for k in 0..ExpressionKey::COUNT {
        let d = (start.expressions[k] - end.expressions[k]).abs();
        if d.is_finite() {
            max_expr_diff = max_expr_diff.max(d);
        }
    }

    if max_angle_rad <= 0.04 && hips_dist <= 0.005 && max_expr_diff <= 0.03 {
        return 0.0;
    }

    let severity = (max_angle_rad / std::f32::consts::PI)
        .max(hips_dist / 0.15)
        .max(max_expr_diff)
        .clamp(0.0, 1.0);
    let desired = 0.24 + severity * 0.24;
    let max_allowed = clip.duration_sec * 0.30;
    if max_allowed < 0.04 {
        return 0.0;
    }
    desired.min(max_allowed).max(0.0)
}

#[derive(Debug, Clone, Copy)]
enum TrackSampleSegment {
    Single(usize),
    Segment { i0: usize, i1: usize, dt: f32, s: f32 },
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

#[inline]
fn cubic_hermite_weights(s: f32, dt: f32) -> (f32, f32, f32, f32) {
    let s2 = s * s;
    let s3 = s2 * s;
    let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h10 = (s3 - 2.0 * s2 + s) * dt;
    let h01 = -2.0 * s3 + 3.0 * s2;
    let h11 = (s3 - s2) * dt;
    (h00, h10, h01, h11)
}

fn resolve_sample_segment(
    times: &[f32],
    values_len: usize,
    interpolation: VrmaInterpolation,
    time_sec: f32,
) -> Option<TrackSampleSegment> {
    if times.is_empty() {
        return None;
    }
    let stride = match interpolation {
        VrmaInterpolation::CubicSpline => 3,
        VrmaInterpolation::Step | VrmaInterpolation::Linear => 1,
    };
    let kf_count = times.len().min(values_len / stride);
    if kf_count == 0 {
        return None;
    }
    let valid_times = &times[..kf_count];
    if kf_count == 1 || !time_sec.is_finite() || time_sec <= valid_times[0] {
        return Some(TrackSampleSegment::Single(0));
    }
    let last = kf_count - 1;
    if time_sec >= valid_times[last] {
        return Some(TrackSampleSegment::Single(last));
    }
    let idx = valid_times.partition_point(|&t| t <= time_sec);
    let i1 = idx.min(last);
    let i0 = i1.saturating_sub(1);
    let dt = valid_times[i1] - valid_times[i0];
    if !dt.is_finite() || dt <= 1e-7 {
        return Some(TrackSampleSegment::Single(i0));
    }
    let s = ((time_sec - valid_times[i0]) / dt).clamp(0.0, 1.0);
    Some(TrackSampleSegment::Segment { i0, i1, dt, s })
}

impl Vec3Track {
    /// Sample this `Vec3` track at `time_sec` with zero heap allocations.
    pub fn sample(&self, time_sec: f32) -> Vec3 {
        let Some(seg) =
            resolve_sample_segment(&self.times, self.values.len(), self.interpolation, time_sec)
        else {
            return Vec3::ZERO;
        };

        match (seg, self.interpolation) {
            (TrackSampleSegment::Single(k), VrmaInterpolation::CubicSpline) => {
                sanitize_vec3(self.values[3 * k + 1])
            }
            (TrackSampleSegment::Single(k), _) => sanitize_vec3(self.values[k]),
            (TrackSampleSegment::Segment { i0, .. }, VrmaInterpolation::Step) => {
                sanitize_vec3(self.values[i0])
            }
            (TrackSampleSegment::Segment { i0, i1, s, .. }, VrmaInterpolation::Linear) => {
                let v0 = sanitize_vec3(self.values[i0]);
                let v1 = sanitize_vec3(self.values[i1]);
                sanitize_vec3(v0.lerp(v1, s))
            }
            (TrackSampleSegment::Segment { i0, i1, dt, s }, VrmaInterpolation::CubicSpline) => {
                let v0 = self.values[3 * i0 + 1];
                let b0 = self.values[3 * i0 + 2];
                let a1 = self.values[3 * i1];
                let v1 = self.values[3 * i1 + 1];
                let (h00, h10, h01, h11) = cubic_hermite_weights(s, dt);
                sanitize_vec3(v0 * h00 + b0 * h10 + v1 * h01 + a1 * h11)
            }
        }
    }
}

impl QuatTrack {
    /// Sample this quaternion track at `time_sec` with zero heap allocations.
    pub fn sample(&self, time_sec: f32) -> Quat {
        let Some(seg) =
            resolve_sample_segment(&self.times, self.values.len(), self.interpolation, time_sec)
        else {
            return Quat::IDENTITY;
        };

        match (seg, self.interpolation) {
            (TrackSampleSegment::Single(k), VrmaInterpolation::CubicSpline) => {
                sanitize_quat(Quat::from_vec4(self.values[3 * k + 1]))
            }
            (TrackSampleSegment::Single(k), _) => sanitize_quat(Quat::from_vec4(self.values[k])),
            (TrackSampleSegment::Segment { i0, .. }, VrmaInterpolation::Step) => {
                sanitize_quat(Quat::from_vec4(self.values[i0]))
            }
            (TrackSampleSegment::Segment { i0, i1, s, .. }, VrmaInterpolation::Linear) => {
                let q0 = sanitize_quat(Quat::from_vec4(self.values[i0]));
                let q1 = sanitize_quat(Quat::from_vec4(self.values[i1]));
                sanitize_quat(q0.slerp(q1, s))
            }
            (TrackSampleSegment::Segment { i0, i1, dt, s }, VrmaInterpolation::CubicSpline) => {
                let v0 = self.values[3 * i0 + 1];
                let b0 = self.values[3 * i0 + 2];
                let a1 = self.values[3 * i1];
                let v1 = self.values[3 * i1 + 1];
                let (h00, h10, h01, h11) = cubic_hermite_weights(s, dt);
                let res = v0 * h00 + b0 * h10 + v1 * h01 + a1 * h11;
                sanitize_quat(Quat::from_vec4(res))
            }
        }
    }
}

impl VrmaClip {
    /// Load and parse a `.vrma` file from disk.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read VRMA file {}", path.display()))?;
        let fallback_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("vrma_clip");
        Self::load_from_bytes(&bytes, fallback_name)
    }

    /// Load and parse a `.vrma` clip from raw GLB/glTF bytes.
    pub fn load_from_bytes(bytes: &[u8], fallback_name: &str) -> Result<Self> {
        if bytes.is_empty() {
            bail!("VRMA buffer is empty");
        }

        let gltf = gltf::Gltf::from_slice(bytes).context("invalid VRMA GLB/glTF container")?;
        let buffers = extract_buffers(&gltf)?;

        let root_json: Value = if let Ok(glb) = gltf::Glb::from_slice(bytes) {
            serde_json::from_slice(&glb.json).context("invalid VRMA GLB JSON chunk")?
        } else {
            serde_json::from_slice(bytes)
                .or_else(|_| serde_json::to_value(gltf.document.as_json()))
                .context("failed to parse VRMA glTF JSON metadata")?
        };

        let vrma_ext = root_json
            .get("extensions")
            .and_then(|e| e.get("VRMC_vrm_animation"))
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("File does not contain VRMC_vrm_animation extension"))?;

        let (nodes, topo_order) = parse_nodes(&gltf)?;
        let node_count = nodes.len();

        let rest_local_trans: Vec<Vec3> = nodes
            .iter()
            .map(|n| sanitize_vec3(n.translation))
            .collect();
        let rest_local_rots: Vec<Quat> = nodes.iter().map(|n| sanitize_quat(n.rotation)).collect();
        let mut rest_world_mat = vec![Mat4::IDENTITY; node_count];
        // VRMA 1.0 always uses VRM 1.0 +Z forward coordinates, so root_mat is IDENTITY.
        evaluate_world_matrices(
            &nodes,
            &topo_order,
            Mat4::IDENTITY,
            &rest_local_trans,
            &rest_local_rots,
            &mut rest_world_mat,
        );

        let mut rest_world_rot = vec![Quat::IDENTITY; node_count];
        let mut rest_world_scale = vec![Vec3::ONE; node_count];
        for (i, mat) in rest_world_mat.iter().enumerate() {
            let (scale, rot, _) = mat.to_scale_rotation_translation();
            rest_world_rot[i] = sanitize_quat(rot);
            rest_world_scale[i] = if scale.is_finite() { scale } else { Vec3::ONE };
        }

        let node_to_bone = parse_vrma_humanoid_bones(vrma_ext, node_count);
        let node_to_expression = parse_vrma_expression_presets(vrma_ext, node_count);

        let anim = gltf
            .document
            .animations()
            .next()
            .ok_or_else(|| anyhow!("VRMA file contains no animations"))?;

        let name = anim
            .name()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_name)
            .to_string();

        let mut duration_sec: f32 = 0.0;
        let mut bone_mask = BoneMask::NONE;
        let mut bone_tracks = Vec::new();
        let mut hips_translation = None;
        let mut expression_tracks = Vec::new();

        for channel in anim.channels() {
            let node_idx = channel.target().node().index();
            if node_idx >= node_count {
                continue;
            }
            let sampler = channel.sampler();
            let reader = channel.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
            let Some(inputs_iter) = reader.read_inputs() else {
                continue;
            };
            let times: Vec<f32> = inputs_iter.collect();
            if times.is_empty() {
                continue;
            }

            let interpolation = match sampler.interpolation() {
                gltf::animation::Interpolation::Step => VrmaInterpolation::Step,
                gltf::animation::Interpolation::Linear => VrmaInterpolation::Linear,
                gltf::animation::Interpolation::CubicSpline => VrmaInterpolation::CubicSpline,
            };
            let expected_len = match interpolation {
                VrmaInterpolation::CubicSpline => times.len().saturating_mul(3),
                VrmaInterpolation::Step | VrmaInterpolation::Linear => times.len(),
            };

            let Some(outputs) = reader.read_outputs() else {
                continue;
            };

            match outputs {
                gltf::animation::util::ReadOutputs::Rotations(rot_iter) => {
                    let Some(&bone) = node_to_bone.get(&node_idx) else {
                        continue;
                    };
                    let mut values: Vec<Vec4> =
                        rot_iter.into_f32().map(Vec4::from_array).collect();
                    if values.len() < expected_len {
                        tracing::warn!(
                            node_idx,
                            bone = ?bone,
                            expected = expected_len,
                            actual = values.len(),
                            "skipping malformed VRMA rotation track"
                        );
                        continue;
                    }
                    values.truncate(expected_len);
                    update_duration(&mut duration_sec, &times);

                    let parent_rest_world_rot = nodes[node_idx]
                        .parent
                        .map_or(Quat::IDENTITY, |p| rest_world_rot[p]);
                    let node_rest_world_rot_inv = rest_world_rot[node_idx].inverse();

                    bone_mask = bone_mask.with(bone);
                    bone_tracks.push(VrmaBoneTrack {
                        bone,
                        rotation: QuatTrack {
                            times,
                            values,
                            interpolation,
                        },
                        parent_rest_world_rot,
                        node_rest_world_rot_inv,
                    });
                }
                gltf::animation::util::ReadOutputs::Translations(trans_iter) => {
                    let is_hips = node_to_bone.get(&node_idx) == Some(&HumanoidBone::Hips);
                    let expr_key = node_to_expression.get(&node_idx).copied();
                    if !is_hips && expr_key.is_none() {
                        continue;
                    }

                    let mut values: Vec<Vec3> = trans_iter.map(Vec3::from_array).collect();
                    if values.len() < expected_len {
                        tracing::warn!(
                            node_idx,
                            expected = expected_len,
                            actual = values.len(),
                            "skipping malformed VRMA translation track"
                        );
                        continue;
                    }
                    values.truncate(expected_len);
                    update_duration(&mut duration_sec, &times);

                    if is_hips {
                        let hips_rest_y = rest_world_mat[node_idx].w_axis.y;
                        let source_hips_height =
                            if hips_rest_y.is_finite() && hips_rest_y > 0.05 {
                                hips_rest_y
                            } else {
                                1.0
                            };
                        let parent_rest_world_rot = nodes[node_idx]
                            .parent
                            .map_or(Quat::IDENTITY, |p| rest_world_rot[p]);
                        let parent_rest_world_scale = nodes[node_idx]
                            .parent
                            .map_or(Vec3::ONE, |p| rest_world_scale[p]);
                        hips_translation = Some(VrmaHipsTranslationTrack {
                            track: Vec3Track {
                                times,
                                values,
                                interpolation,
                            },
                            rest_local_trans: rest_local_trans[node_idx],
                            parent_rest_world_rot,
                            parent_rest_world_scale,
                            source_hips_height,
                        });
                    } else if let Some(key) = expr_key {
                        expression_tracks.push(VrmaExpressionTrack {
                            key,
                            weight_track: Vec3Track {
                                times,
                                values,
                                interpolation,
                            },
                        });
                    }
                }
                _ => {}
            }
        }

        Ok(Self {
            name,
            duration_sec: duration_sec.max(0.0),
            loop_seam_blend_sec: 0.0,
            bone_mask,
            bone_tracks,
            hips_translation,
            expression_tracks,
        }
        .with_auto_loop_seam())
    }

    /// Compute and store `loop_seam_blend_sec` from this clip's start/end discontinuity.
    pub fn with_auto_loop_seam(mut self) -> Self {
        self.loop_seam_blend_sec = compute_loop_seam_blend_sec(&self);
        self
    }

    /// Sample this VRMA clip into Canonical Normalized Humanoid Space with zero heap allocations.
    pub fn sample(
        &self,
        time_sec: f32,
        looping: bool,
        target_hips_height: f32,
    ) -> NormalizedPose {
        let t = if !time_sec.is_finite() || self.duration_sec <= 1e-6 {
            0.0
        } else if looping {
            time_sec.rem_euclid(self.duration_sec)
        } else {
            time_sec.clamp(0.0, self.duration_sec)
        };

        let mut pose = NormalizedPose::default();

        for bt in &self.bone_tracks {
            let q_local = bt.rotation.sample(t);
            let q_norm =
                sanitize_quat(bt.parent_rest_world_rot * q_local * bt.node_rest_world_rot_inv);
            pose.set_bone(bt.bone, q_norm);
        }

        if let Some(hips) = &self.hips_translation {
            let t_local = hips.track.sample(t);
            let delta_local = t_local - hips.rest_local_trans;
            let delta_world =
                hips.parent_rest_world_rot * (hips.parent_rest_world_scale * delta_local);
            let scale = if target_hips_height.is_finite() && target_hips_height > 0.05 {
                target_hips_height / hips.source_hips_height
            } else {
                1.0
            };
            let scaled = delta_world * scale;
            if scaled.is_finite() {
                pose.hips_translation = scaled;
            }
        }

        for et in &self.expression_tracks {
            let w = et.weight_track.sample(t).x;
            pose.set_expression(et.key, w);
        }

        pose
    }

    /// Sample this VRMA clip for looping playback with C2 overlap crossfading across non-seamless
    /// loop boundaries, using zero heap allocations.
    pub fn sample_looping_smooth(&self, time_sec: f32, target_hips_height: f32) -> NormalizedPose {
        if !time_sec.is_finite()
            || !self.duration_sec.is_finite()
            || self.duration_sec <= 1e-6
            || !self.loop_seam_blend_sec.is_finite()
            || self.loop_seam_blend_sec <= 1e-5
        {
            return self.sample(time_sec, true, target_hips_height);
        }

        let b = self.loop_seam_blend_sec.min(self.duration_sec * 0.35);
        let period = self.duration_sec - b;
        if period <= 1e-5 {
            return self.sample(time_sec, true, target_hips_height);
        }

        // Cycle 0 plays cleanly from t = 0 without blending against a non-existent prior tail.
        if (0.0..period).contains(&time_sec) {
            return self.sample(time_sec, false, target_hips_height);
        }

        let t_eff = time_sec.rem_euclid(period);
        if t_eff < b {
            let u = (t_eff / b).clamp(0.0, 1.0);
            let alpha = u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
            let mut tail_pose = self.sample(period + t_eff, false, target_hips_height);
            let head_pose = self.sample(t_eff, false, target_hips_height);
            let tail_hips = tail_pose.hips_translation;
            let combined_mask = tail_pose.bone_mask.union(head_pose.bone_mask);
            tail_pose.blend_override(&head_pose, alpha, combined_mask);
            if self.hips_translation.is_some() {
                tail_pose.hips_translation = tail_hips.lerp(head_pose.hips_translation, alpha);
            }
            tail_pose.blend_expressions_override(&head_pose, alpha);
            tail_pose
        } else {
            self.sample(t_eff, false, target_hips_height)
        }
    }
}

fn update_duration(duration_sec: &mut f32, times: &[f32]) {
    if let Some(last_t) = times.iter().rev().copied().find(|t| t.is_finite()) {
        *duration_sec = duration_sec.max(last_t.max(0.0));
    }
}

fn parse_vrma_humanoid_bones(
    vrma_ext: &serde_json::Map<String, Value>,
    node_count: usize,
) -> HashMap<usize, HumanoidBone> {
    let mut map = HashMap::new();
    let Some(human_bones) = vrma_ext
        .get("humanoid")
        .and_then(|h| h.get("humanBones"))
        .and_then(Value::as_object)
    else {
        return map;
    };
    for (bone_name, val) in human_bones {
        if let Some(bone) = HumanoidBone::from_vrm1_name(bone_name)
            && let Some(node_idx) = val.get("node").and_then(Value::as_u64)
        {
            let idx = node_idx as usize;
            if idx < node_count {
                map.insert(idx, bone);
            }
        }
    }
    map
}

fn parse_vrma_expression_presets(
    vrma_ext: &serde_json::Map<String, Value>,
    node_count: usize,
) -> HashMap<usize, ExpressionKey> {
    let mut map = HashMap::new();
    let Some(presets) = vrma_ext
        .get("expressions")
        .and_then(|e| e.get("preset"))
        .and_then(Value::as_object)
    else {
        return map;
    };
    for (preset_name, val) in presets {
        if let Some(expr_key) = ExpressionKey::from_vrm1_preset(preset_name)
            && let Some(node_idx) = val.get("node").and_then(Value::as_u64)
        {
            let idx = node_idx as usize;
            if idx < node_count {
                map.insert(idx, expr_key);
            }
        }
    }
    map
}

/// Normalize a VRMA clip lookup key: trim whitespace, lowercase ASCII, map spaces and `-` to `_`,
/// and collapse consecutive `_`.
pub fn normalize_clip_key(name: &str) -> String {
    let trimmed = name.trim();
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_underscore = false;
    for ch in trimmed.chars() {
        let mapped = match ch {
            ' ' | '-' | '_' => '_',
            c => c.to_ascii_lowercase(),
        };
        if mapped == '_' {
            if !prev_underscore {
                out.push('_');
                prev_underscore = true;
            }
        } else {
            out.push(mapped);
            prev_underscore = false;
        }
    }
    out
}

#[inline]
fn is_already_normalized_key(name: &str) -> bool {
    let mut prev_underscore = false;
    for b in name.bytes() {
        match b {
            b'a'..=b'z' | b'0'..=b'9' => prev_underscore = false,
            b'_' if !prev_underscore => prev_underscore = true,
            _ => return false,
        }
    }
    true
}

/// Library of loaded `.vrma` animation clips keyed by normalized clip name.
#[derive(Debug, Clone, Default)]
pub struct VrmaLibrary {
    clips: HashMap<String, Arc<VrmaClip>>,
}

impl VrmaLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load all valid `.vrma` files from `dir`, skipping non-`.vrma` and corrupt files.
    pub fn load_from_dir(dir: &Path) -> Self {
        let mut lib = Self::new();
        if !dir.exists() {
            return lib;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) => {
                tracing::warn!(dir = %dir.display(), error = %err, "failed to read VRMA directory");
                return lib;
            }
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let is_vrma = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("vrma"));
            if !is_vrma {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let key = normalize_clip_key(stem);
            match VrmaClip::load_from_path(&path) {
                Ok(clip) => {
                    tracing::info!(
                        clip_key = %key,
                        duration_sec = clip.duration_sec,
                        bones = clip.bone_tracks.len(),
                        expressions = clip.expression_tracks.len(),
                        path = %path.display(),
                        "loaded VRMA animation clip"
                    );
                    lib.insert(key, Arc::new(clip));
                }
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "skipping invalid VRMA animation file"
                    );
                }
            }
        }

        lib
    }

    pub fn insert(&mut self, name: impl AsRef<str>, clip: Arc<VrmaClip>) {
        self.clips.insert(normalize_clip_key(name.as_ref()), clip);
    }

    pub fn get(&self, name: &str) -> Option<&Arc<VrmaClip>> {
        if is_already_normalized_key(name) {
            self.clips.get(name)
        } else {
            self.clips.get(&normalize_clip_key(name))
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        if is_already_normalized_key(name) {
            self.clips.contains_key(name)
        } else {
            self.clips.contains_key(&normalize_clip_key(name))
        }
    }

    pub fn len(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn clip_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.clips.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    pub fn has_required_idle(&self) -> bool {
        self.contains(REQUIRED_IDLE_CLIP)
    }

    pub fn action_clip_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .clips
            .keys()
            .filter(|k| !RESERVED_LOOP_CLIPS.contains(&k.as_str()))
            .cloned()
            .collect();
        names.sort_unstable();
        names
    }

    pub fn ensure_and_load_from_avatar_dir(avatar_dir: &Path) -> (PathBuf, Self) {
        let anim_dir = avatar_dir.join(DEFAULT_ANIMATIONS_SUBDIR);
        let _ = std::fs::create_dir_all(&anim_dir);
        let lib = Self::load_from_dir(&anim_dir);
        (anim_dir, lib)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avatar::humanoid::RigCalibration;
    use crate::avatar::vrm::{VrmNode, VrmVersion, root_facing_rotation};
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

    fn pack_glb(json_doc: &Value, bin: &[u8]) -> Vec<u8> {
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

    fn push_f32s(bin: &mut Vec<u8>, data: &[f32]) -> (usize, usize) {
        let offset = bin.len();
        for &v in data {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        (offset, bin.len() - offset)
    }

    fn push_vec3s(bin: &mut Vec<u8>, data: &[Vec3]) -> (usize, usize) {
        let offset = bin.len();
        for v in data {
            bin.extend_from_slice(&v.x.to_le_bytes());
            bin.extend_from_slice(&v.y.to_le_bytes());
            bin.extend_from_slice(&v.z.to_le_bytes());
        }
        (offset, bin.len() - offset)
    }

    fn push_quat_xyzw(bin: &mut Vec<u8>, data: &[Quat]) -> (usize, usize) {
        let offset = bin.len();
        for q in data {
            bin.extend_from_slice(&q.x.to_le_bytes());
            bin.extend_from_slice(&q.y.to_le_bytes());
            bin.extend_from_slice(&q.z.to_le_bytes());
            bin.extend_from_slice(&q.w.to_le_bytes());
        }
        (offset, bin.len() - offset)
    }

    fn build_standard_test_vrma_glb(anim_name: Option<&str>) -> Vec<u8> {
        // Node hierarchy with non-identity rest rotations and an intermediate non-humanoid node:
        // 0: Root (rotated +30 deg Y) -> [1: Hips]
        // 1: Hips (trans [0, 1.0, 0], rot +15 deg X) -> [2: Intermediate]
        // 2: Intermediate (non-humanoid, rot -15 deg X) -> [3: Head]
        // 3: Head (rot +45 deg Z)
        // 4: ExprHappy (expression node)
        // 5: ExprBlink (expression node)
        // 6: ExprAa (expression node)
        let root_rot = Quat::from_rotation_y(0.5);
        let hips_rot = Quat::from_rotation_x(0.25);
        let inter_rot = Quat::from_rotation_x(-0.25);
        let head_rest_rot = Quat::from_rotation_z(FRAC_PI_4);

        // World rest rot of Head: root_rot * hips_rot * inter_rot * head_rest_rot
        // We want at t=1.0 to apply a canonical world-space delta of +90 deg around Y to Head:
        // q_norm_target = Quat::from_rotation_y(FRAC_PI_2)
        // Since q_norm = parent_rest_world_rot * q_local * node_rest_world_rot_inv,
        // q_local(1.0) = parent_rest_world_rot.inverse() * q_norm_target * node_rest_world_rot
        let parent_rest_world = root_rot * hips_rot * inter_rot;
        let head_rest_world = parent_rest_world * head_rest_rot;
        let head_anim_local =
            (parent_rest_world.inverse() * Quat::from_rotation_y(FRAC_PI_2) * head_rest_world)
                .normalize();

        let mut bin = Vec::new();
        let (t_off, t_len) = push_f32s(&mut bin, &[0.0, 1.0]);
        let (head_r_off, head_r_len) = push_quat_xyzw(&mut bin, &[head_rest_rot, head_anim_local]);
        let (hips_t_off, hips_t_len) =
            push_vec3s(&mut bin, &[Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.9, 0.0)]);
        let (happy_off, happy_len) =
            push_vec3s(&mut bin, &[Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.8, 0.0, 0.0)]);
        let (blink_off, blink_len) =
            push_vec3s(&mut bin, &[Vec3::new(-0.5, 0.0, 0.0), Vec3::new(1.5, 0.0, 0.0)]);
        let (aa_off, aa_len) =
            push_vec3s(&mut bin, &[Vec3::new(0.25, 0.0, 0.0), Vec3::new(0.75, 0.0, 0.0)]);

        let mut anim_obj = serde_json::json!({
            "samplers": [
                { "input": 0, "output": 1, "interpolation": "LINEAR" },
                { "input": 0, "output": 2, "interpolation": "LINEAR" },
                { "input": 0, "output": 3, "interpolation": "LINEAR" },
                { "input": 0, "output": 4, "interpolation": "LINEAR" },
                { "input": 0, "output": 5, "interpolation": "LINEAR" }
            ],
            "channels": [
                { "sampler": 0, "target": { "node": 3, "path": "rotation" } },
                { "sampler": 1, "target": { "node": 1, "path": "translation" } },
                { "sampler": 2, "target": { "node": 4, "path": "translation" } },
                { "sampler": 3, "target": { "node": 5, "path": "translation" } },
                { "sampler": 4, "target": { "node": 6, "path": "translation" } }
            ]
        });
        if let Some(n) = anim_name {
            anim_obj["name"] = serde_json::json!(n);
        }

        let json_doc = serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsUsed": ["VRMC_vrm_animation"],
            "extensions": {
                "VRMC_vrm_animation": {
                    "specVersion": "1.0",
                    "humanoid": {
                        "humanBones": {
                            "hips": { "node": 1 },
                            "head": { "node": 3 }
                        }
                    },
                    "expressions": {
                        "preset": {
                            "happy": { "node": 4 },
                            "blink": { "node": 5 },
                            "aa": { "node": 6 }
                        }
                    }
                }
            },
            "nodes": [
                { "rotation": root_rot.to_array(), "children": [1] },
                { "translation": [0.0, 1.0, 0.0], "rotation": hips_rot.to_array(), "children": [2] },
                { "rotation": inter_rot.to_array(), "children": [3] },
                { "rotation": head_rest_rot.to_array() },
                { "translation": [0.0, 0.0, 0.0] },
                { "translation": [0.0, 0.0, 0.0] },
                { "translation": [0.0, 0.0, 0.0] }
            ],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": t_off, "byteLength": t_len },
                { "buffer": 0, "byteOffset": head_r_off, "byteLength": head_r_len },
                { "buffer": 0, "byteOffset": hips_t_off, "byteLength": hips_t_len },
                { "buffer": 0, "byteOffset": happy_off, "byteLength": happy_len },
                { "buffer": 0, "byteOffset": blink_off, "byteLength": blink_len },
                { "buffer": 0, "byteOffset": aa_off, "byteLength": aa_len }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 2, "type": "SCALAR" },
                { "bufferView": 1, "componentType": 5126, "count": 2, "type": "VEC4" },
                { "bufferView": 2, "componentType": 5126, "count": 2, "type": "VEC3" },
                { "bufferView": 3, "componentType": 5126, "count": 2, "type": "VEC3" },
                { "bufferView": 4, "componentType": 5126, "count": 2, "type": "VEC3" },
                { "bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC3" }
            ],
            "animations": [anim_obj]
        });

        pack_glb(&json_doc, &bin)
    }

    #[test]
    fn rejects_invalid_and_incomplete_vrma_inputs() {
        assert!(VrmaClip::load_from_bytes(&[], "empty").is_err());
        assert!(VrmaClip::load_from_bytes(b"not a glb", "bad").is_err());

        // Valid GLB missing VRMC_vrm_animation
        let missing_ext = pack_glb(
            &serde_json::json!({
                "asset": { "version": "2.0" },
                "nodes": [{}]
            }),
            &[],
        );
        let err = VrmaClip::load_from_bytes(&missing_ext, "missing").unwrap_err();
        assert!(err.to_string().contains("VRMC_vrm_animation"));

        // Valid VRMA extension with zero animations
        let zero_anims = pack_glb(
            &serde_json::json!({
                "asset": { "version": "2.0" },
                "extensions": { "VRMC_vrm_animation": { "specVersion": "1.0" } },
                "nodes": [{}],
                "animations": []
            }),
            &[],
        );
        let err = VrmaClip::load_from_bytes(&zero_anims, "no_anim").unwrap_err();
        assert!(err.to_string().contains("no animations"));
    }

    #[test]
    fn track_interpolation_step_linear_cubicspline_and_edge_cases() {
        // STEP
        let step_v = Vec3Track {
            times: vec![0.0, 1.0, 2.0],
            values: vec![Vec3::X, Vec3::Y, Vec3::Z],
            interpolation: VrmaInterpolation::Step,
        };
        assert!((step_v.sample(0.5) - Vec3::X).length() < 1e-5);
        assert!((step_v.sample(1.0) - Vec3::Y).length() < 1e-5);
        assert!((step_v.sample(-1.0) - Vec3::X).length() < 1e-5);
        assert!((step_v.sample(5.0) - Vec3::Z).length() < 1e-5);
        assert!((step_v.sample(f32::NAN) - Vec3::X).length() < 1e-5);

        // LINEAR with duplicate timestamps
        let dup_v = Vec3Track {
            times: vec![0.0, 1.0, 1.0, 2.0],
            values: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z],
            interpolation: VrmaInterpolation::Linear,
        };
        assert!(dup_v.sample(1.0).is_finite());
        assert!((dup_v.sample(1.5) - Vec3::new(0.0, 0.5, 0.5)).length() < 1e-5);

        // CUBICSPLINE Vec3: p(t) = t^2 on [0, 1] -> v0=0, b0=0, a1=2, v1=1
        // At s=0.5, p(0.5) = 0.25
        let cubic_v = Vec3Track {
            times: vec![0.0, 1.0],
            values: vec![
                Vec3::ZERO,             // in_tangent 0
                Vec3::ZERO,             // value 0
                Vec3::ZERO,             // out_tangent 0
                Vec3::new(2.0, 0.0, 0.0), // in_tangent 1
                Vec3::X,                // value 1
                Vec3::ZERO,             // out_tangent 1
            ],
            interpolation: VrmaInterpolation::CubicSpline,
        };
        assert!((cubic_v.sample(0.5).x - 0.25).abs() < 1e-5);

        // LINEAR & CUBICSPLINE QuatTrack
        let q0 = Quat::IDENTITY;
        let q1 = Quat::from_rotation_y(FRAC_PI_2);
        let lin_q = QuatTrack {
            times: vec![0.0, 1.0],
            values: vec![Vec4::from(q0), Vec4::from(q1)],
            interpolation: VrmaInterpolation::Linear,
        };
        let mid = lin_q.sample(0.5);
        let expected_mid = Quat::from_rotation_y(FRAC_PI_4);
        assert!(mid.abs_diff_eq(expected_mid, 1e-4));

        let cubic_q = QuatTrack {
            times: vec![0.0, 1.0],
            values: vec![
                Vec4::ZERO,
                Vec4::from(q0),
                Vec4::ZERO,
                Vec4::ZERO,
                Vec4::from(q1),
                Vec4::ZERO,
            ],
            interpolation: VrmaInterpolation::CubicSpline,
        };
        assert!(cubic_q.sample(0.0).abs_diff_eq(q0, 1e-5));
        assert!(cubic_q.sample(1.0).abs_diff_eq(q1, 1e-5));
        assert!(cubic_q.sample(0.5).is_normalized());
    }

    #[test]
    fn retargets_non_identity_rest_vrma_onto_vrm0_and_vrm1_targets() {
        let bytes = build_standard_test_vrma_glb(Some("HeadTurn"));
        let clip = VrmaClip::load_from_bytes(&bytes, "fallback").expect("VRMA should load");
        assert_eq!(clip.name, "HeadTurn");
        assert!((clip.duration_sec - 1.0).abs() < 1e-6);
        assert!(clip.bone_mask.contains(HumanoidBone::Head));

        // At rest keyframe (t=0.0), NormalizedPose::Head must be Quat::IDENTITY
        let rest_pose = clip.sample(0.0, false, 1.0);
        assert!(rest_pose.bone_rotations[HumanoidBone::Head.index()].abs_diff_eq(Quat::IDENTITY, 1e-4));

        // At t=1.0, NormalizedPose::Head must be +90 deg around Y
        let anim_pose = clip.sample(1.0, false, 1.0);
        let expected_norm = Quat::from_rotation_y(FRAC_PI_2);
        assert!(
            anim_pose.bone_rotations[HumanoidBone::Head.index()].abs_diff_eq(expected_norm, 1e-4)
        );

        // Looping wrap-around (t=1.5 wraps to 0.5) & non-looping clamping (t=2.0 clamps to 1.0)
        let loop_mid = clip.sample(1.5, true, 1.0);
        assert!(
            loop_mid.bone_rotations[HumanoidBone::Head.index()]
                .abs_diff_eq(Quat::from_rotation_y(FRAC_PI_4), 1e-4)
        );
        let clamped_end = clip.sample(2.0, false, 1.0);
        assert!(
            clamped_end.bone_rotations[HumanoidBone::Head.index()].abs_diff_eq(expected_norm, 1e-4)
        );
        // Non-finite time_sec falls back safely to t=0.0
        let nan_pose = clip.sample(f32::NAN, true, 1.0);
        assert!(nan_pose.bone_rotations[HumanoidBone::Head.index()].abs_diff_eq(Quat::IDENTITY, 1e-4));

        // Apply onto both VRM 0.0 and VRM 1.0 target rigs with non-identity bone rest poses
        for version in [VrmVersion::Vrm0, VrmVersion::Vrm1] {
            let nodes = vec![
                VrmNode {
                    parent: None,
                    children: vec![1],
                    translation: Vec3::new(0.0, 0.85, 0.0),
                    rotation: Quat::from_rotation_x(0.2),
                    scale: Vec3::ONE,
                },
                VrmNode {
                    parent: Some(0),
                    children: vec![],
                    translation: Vec3::new(0.0, 0.4, 0.0),
                    rotation: Quat::from_rotation_z(-0.3),
                    scale: Vec3::ONE,
                },
            ];
            let topo = vec![0, 1];
            let mut humanoid = HashMap::new();
            humanoid.insert(HumanoidBone::Hips, 0);
            humanoid.insert(HumanoidBone::Head, 1);

            let cal = RigCalibration::build(version, &nodes, &topo, &humanoid);
            let mut local_t = vec![Vec3::ZERO; 2];
            let mut local_r = vec![Quat::IDENTITY; 2];
            let mut world_rest = vec![Mat4::IDENTITY; 2];
            let mut world_anim = vec![Mat4::IDENTITY; 2];

            cal.apply_normalized_pose(&nodes, &topo, &rest_pose, &mut local_t, &mut local_r, &mut world_rest);
            cal.apply_normalized_pose(&nodes, &topo, &anim_pose, &mut local_t, &mut local_r, &mut world_anim);

            let (_, head_world_rest, _) = world_rest[1].to_scale_rotation_translation();
            let (_, head_world_anim, _) = world_anim[1].to_scale_rotation_translation();
            let actual_world_delta = (head_world_anim * head_world_rest.inverse()).normalize();
            assert!(
                actual_world_delta.angle_between(expected_norm) < 1e-4,
                "world delta mismatch for {version:?}: got {actual_world_delta:?}"
            );
            let _ = root_facing_rotation(version);
        }
    }

    #[test]
    fn hips_translation_scales_with_target_hips_height_and_expressions_clamp() {
        let bytes = build_standard_test_vrma_glb(None);
        let clip = VrmaClip::load_from_bytes(&bytes, "fallback_clip").expect("VRMA should load");
        assert_eq!(clip.name, "fallback_clip");

        // Source hips height is 1.0, dropping -0.10 m at t=1.0
        let pose_08 = clip.sample(1.0, false, 0.80);
        assert!((pose_08.hips_translation - Vec3::new(0.0, -0.08, 0.0)).length() < 1e-5);

        let pose_12 = clip.sample(1.0, false, 1.20);
        assert!((pose_12.hips_translation - Vec3::new(0.0, -0.12, 0.0)).length() < 1e-5);

        // Expressions at t=1.0: Happy=0.8, Blink=1.5->clamped 1.0, Aa=0.75
        assert!((pose_08.expression(ExpressionKey::Happy) - 0.8).abs() < 1e-5);
        assert!((pose_08.expression(ExpressionKey::Blink) - 1.0).abs() < 1e-5);
        assert!((pose_08.expression(ExpressionKey::Aa) - 0.75).abs() < 1e-5);

        // At t=0.0: Blink=-0.5->clamped 0.0
        let pose_00 = clip.sample(0.0, false, 1.0);
        assert!((pose_00.expression(ExpressionKey::Blink) - 0.0).abs() < 1e-5);
        assert!((pose_00.expression(ExpressionKey::Aa) - 0.25).abs() < 1e-5);
    }

    #[test]
    fn vrma_library_loads_valid_files_and_skips_corrupt_or_missing_dirs() {
        let missing_dir = std::env::temp_dir().join("gehihi_nonexistent_vrma_dir_12345");
        let empty_lib = VrmaLibrary::load_from_dir(&missing_dir);
        assert!(empty_lib.is_empty());

        let temp_dir = std::env::temp_dir().join(format!(
            "gehihi_vrma_lib_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let valid_bytes = build_standard_test_vrma_glb(Some("Wave"));
        std::fs::write(temp_dir.join("Wave--Hand 01.VRMA"), &valid_bytes).unwrap();
        std::fs::write(temp_dir.join("corrupt.vrma"), b"not valid glb").unwrap();
        std::fs::write(temp_dir.join("readme.txt"), b"ignore me").unwrap();

        let lib = VrmaLibrary::load_from_dir(&temp_dir);
        assert_eq!(lib.len(), 1);
        assert!(lib.contains("  wave_hand_01 "));
        assert!(lib.get("WAVE-HAND 01").is_some());
        assert_eq!(lib.clip_names(), vec!["wave_hand_01"]);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn has_required_idle_action_clip_names_and_ensure_from_avatar_dir() {
        let mut lib = VrmaLibrary::new();
        assert!(!lib.has_required_idle());
        assert!(lib.action_clip_names().is_empty());

        let clip = Arc::new(
            VrmaClip::load_from_bytes(&build_standard_test_vrma_glb(Some("Sample")), "sample")
                .unwrap(),
        );
        for name in ["idle", "listening", "thinking", "speaking", "wave", "dance", "bow"] {
            lib.insert(name, Arc::clone(&clip));
        }
        assert!(lib.has_required_idle());
        assert_eq!(lib.action_clip_names(), vec!["bow", "dance", "wave"]);

        let avatar_dir = std::env::temp_dir().join(format!(
            "gehihi_vrma_ensure_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&avatar_dir);
        std::fs::create_dir_all(&avatar_dir).unwrap();

        let (anim_dir, loaded_empty) = VrmaLibrary::ensure_and_load_from_avatar_dir(&avatar_dir);
        assert_eq!(anim_dir, avatar_dir.join(DEFAULT_ANIMATIONS_SUBDIR));
        assert!(anim_dir.is_dir());
        assert!(!loaded_empty.has_required_idle());

        let valid_bytes = build_standard_test_vrma_glb(Some("Idle"));
        std::fs::write(anim_dir.join("idle.vrma"), &valid_bytes).unwrap();
        std::fs::write(anim_dir.join("speaking.vrma"), &valid_bytes).unwrap();
        std::fs::write(anim_dir.join("Wave-Hello.vrma"), &valid_bytes).unwrap();

        let (_, loaded) = VrmaLibrary::ensure_and_load_from_avatar_dir(&avatar_dir);
        assert!(loaded.has_required_idle());
        assert_eq!(loaded.action_clip_names(), vec!["wave_hello"]);

        let _ = std::fs::remove_dir_all(&avatar_dir);
    }

    #[test]
    fn seamless_clip_has_zero_seam_blend_and_matches_raw_sample() {
        let q_start = Quat::from_rotation_z(-1.2);
        let q_mid = Quat::from_rotation_z(-0.4);
        let clip = VrmaClip {
            name: "seamless_idle".to_string(),
            duration_sec: 1.0,
            loop_seam_blend_sec: 0.0,
            bone_mask: BoneMask::from_bone(HumanoidBone::LeftUpperArm),
            bone_tracks: vec![VrmaBoneTrack {
                bone: HumanoidBone::LeftUpperArm,
                rotation: QuatTrack {
                    times: vec![0.0, 0.5, 1.0],
                    values: vec![q_start.into(), q_mid.into(), q_start.into()],
                    interpolation: VrmaInterpolation::Linear,
                },
                parent_rest_world_rot: Quat::IDENTITY,
                node_rest_world_rot_inv: Quat::IDENTITY,
            }],
            hips_translation: Some(VrmaHipsTranslationTrack {
                track: Vec3Track {
                    times: vec![0.0, 0.5, 1.0],
                    values: vec![
                        Vec3::new(0.0, 1.0, 0.0),
                        Vec3::new(0.0, 1.02, 0.0),
                        Vec3::new(0.0, 1.0, 0.0),
                    ],
                    interpolation: VrmaInterpolation::Linear,
                },
                rest_local_trans: Vec3::new(0.0, 1.0, 0.0),
                parent_rest_world_rot: Quat::IDENTITY,
                parent_rest_world_scale: Vec3::ONE,
                source_hips_height: 1.0,
            }),
            expression_tracks: vec![VrmaExpressionTrack {
                key: ExpressionKey::Relaxed,
                weight_track: Vec3Track {
                    times: vec![0.0, 0.5, 1.0],
                    values: vec![
                        Vec3::new(0.2, 0.0, 0.0),
                        Vec3::new(0.4, 0.0, 0.0),
                        Vec3::new(0.2, 0.0, 0.0),
                    ],
                    interpolation: VrmaInterpolation::Linear,
                },
            }],
        }
        .with_auto_loop_seam();

        assert_eq!(clip.loop_seam_blend_sec, 0.0);

        for step in 0..180 {
            let t = step as f32 / 60.0;
            let raw = clip.sample(t, true, 0.9);
            let smooth = clip.sample_looping_smooth(t, 0.9);
            assert!(
                raw.bone_rotations[HumanoidBone::LeftUpperArm.index()]
                    .abs_diff_eq(smooth.bone_rotations[HumanoidBone::LeftUpperArm.index()], 1e-6)
            );
            assert!((raw.hips_translation - smooth.hips_translation).length() < 1e-6);
            assert!(
                (raw.expression(ExpressionKey::Relaxed)
                    - smooth.expression(ExpressionKey::Relaxed))
                .abs()
                    < 1e-6
            );
        }
    }

    #[test]
    fn non_seamless_loop_seam_eliminates_snaps_across_cycles() {
        let q0 = Quat::IDENTITY;
        let q1 = Quat::from_rotation_y(FRAC_PI_2);
        let clip = VrmaClip {
            name: "jumpy_loop".to_string(),
            duration_sec: 1.2,
            loop_seam_blend_sec: 0.0,
            bone_mask: BoneMask::from_bone(HumanoidBone::Head),
            bone_tracks: vec![VrmaBoneTrack {
                bone: HumanoidBone::Head,
                rotation: QuatTrack {
                    times: vec![0.0, 1.2],
                    values: vec![q0.into(), q1.into()],
                    interpolation: VrmaInterpolation::Linear,
                },
                parent_rest_world_rot: Quat::IDENTITY,
                node_rest_world_rot_inv: Quat::IDENTITY,
            }],
            hips_translation: Some(VrmaHipsTranslationTrack {
                track: Vec3Track {
                    times: vec![0.0, 1.2],
                    values: vec![Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 1.12, 0.0)],
                    interpolation: VrmaInterpolation::Linear,
                },
                rest_local_trans: Vec3::new(0.0, 1.0, 0.0),
                parent_rest_world_rot: Quat::IDENTITY,
                parent_rest_world_scale: Vec3::ONE,
                source_hips_height: 1.0,
            }),
            expression_tracks: vec![VrmaExpressionTrack {
                key: ExpressionKey::Happy,
                weight_track: Vec3Track {
                    times: vec![0.0, 1.2],
                    values: vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.9, 0.0, 0.0)],
                    interpolation: VrmaInterpolation::Linear,
                },
            }],
        }
        .with_auto_loop_seam();

        assert!(
            clip.loop_seam_blend_sec > 0.15,
            "expected adaptive loop_seam_blend_sec > 0.15, got {}",
            clip.loop_seam_blend_sec
        );

        // Cycle 0 starts cleanly at t = 0
        let start_pose = clip.sample_looping_smooth(0.0, 1.0);
        assert!(
            start_pose.bone_rotations[HumanoidBone::Head.index()].abs_diff_eq(q0, 1e-5),
            "cycle 0 frame t=0 must match clip start"
        );
        assert!(start_pose.hips_translation.length() < 1e-5);
        assert!(start_pose.expression(ExpressionKey::Happy) < 1e-5);

        // Step across 3 full cycles at 60 fps and verify zero snap on any frame
        let dt = 1.0 / 60.0;
        let total_frames = ((clip.duration_sec * 3.0) / dt).ceil() as usize;
        let mut prev = start_pose;
        let mut max_ang_delta = 0.0f32;
        let mut max_hips_delta = 0.0f32;
        let mut max_expr_delta = 0.0f32;

        for frame in 1..=total_frames {
            let t = frame as f32 * dt;
            let cur = clip.sample_looping_smooth(t, 1.0);
            let ang = prev.bone_rotations[HumanoidBone::Head.index()]
                .angle_between(cur.bone_rotations[HumanoidBone::Head.index()]);
            let hips = (cur.hips_translation - prev.hips_translation).length();
            let expr = (cur.expression(ExpressionKey::Happy)
                - prev.expression(ExpressionKey::Happy))
            .abs();
            max_ang_delta = max_ang_delta.max(ang);
            max_hips_delta = max_hips_delta.max(hips);
            max_expr_delta = max_expr_delta.max(expr);
            prev = cur;
        }

        assert!(
            max_ang_delta < 0.12,
            "angular delta across loop seam too large: {max_ang_delta}"
        );
        assert!(
            max_hips_delta < 0.02,
            "hips translation delta across loop seam too large: {max_hips_delta}"
        );
        assert!(
            max_expr_delta < 0.15,
            "expression delta across loop seam too large: {max_expr_delta}"
        );

        // Short and 1-keyframe clips must stay safe with zero seam blend
        let short_clip = VrmaClip {
            name: "short".to_string(),
            duration_sec: 0.10,
            loop_seam_blend_sec: 0.0,
            bone_mask: BoneMask::from_bone(HumanoidBone::Head),
            bone_tracks: vec![VrmaBoneTrack {
                bone: HumanoidBone::Head,
                rotation: QuatTrack {
                    times: vec![0.0, 0.10],
                    values: vec![q0.into(), q1.into()],
                    interpolation: VrmaInterpolation::Linear,
                },
                parent_rest_world_rot: Quat::IDENTITY,
                node_rest_world_rot_inv: Quat::IDENTITY,
            }],
            hips_translation: None,
            expression_tracks: Vec::new(),
        }
        .with_auto_loop_seam();
        assert_eq!(short_clip.loop_seam_blend_sec, 0.0);
        assert!(short_clip
            .sample_looping_smooth(f32::NAN, 1.0)
            .bone_rotations[HumanoidBone::Head.index()]
            .is_finite());
    }
}
