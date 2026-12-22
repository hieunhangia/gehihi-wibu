use std::sync::Arc;

use glam::{Mat4, Quat, Vec3, Vec4};

use crate::formats::vrma::VrmaLibrary;
use crate::humanoid::{ExpressionKey, NormalizedPose};
use crate::model::{
    AvatarModel, FrameSnapshot, MorphPatch, apply_append_transforms_with_scratch,
    evaluate_world_matrices,
};
use crate::pose_engine::AvatarPoseEngine;
use crate::spring::SpringBoneRuntime;
use crate::state::AvatarPose;

#[derive(Debug)]
pub struct AvatarRig {
    pose_engine: AvatarPoseEngine,
    spring_runtime: SpringBoneRuntime,
    last_morph_weights: Vec<Vec<f32>>,
    morph_revision: u64,
    latest: FrameSnapshot,
    scratch_local_trans: Vec<Vec3>,
    scratch_local_rots: Vec<Quat>,
    scratch_world: Vec<Mat4>,
    scratch_append_rot: Vec<Quat>,
    scratch_append_trans: Vec<Vec3>,
    scratch_morph_weights: Vec<Vec<f32>>,
}

impl AvatarRig {
    pub fn new(model: &AvatarModel) -> Self {
        let node_count = model.nodes.len();
        let last_morph_weights: Vec<Vec<f32>> = model
            .gpu_mesh
            .morph_spans
            .iter()
            .map(|span| vec![0.0; span.sparse_targets.len()])
            .collect();
        let scratch_morph_weights = last_morph_weights.clone();
        let mut state = Self {
            pose_engine: AvatarPoseEngine::new(),
            spring_runtime: SpringBoneRuntime::new(&model.spring_system),
            last_morph_weights,
            morph_revision: 0,
            latest: FrameSnapshot {
                model_id: 0,
                view_proj: Mat4::IDENTITY.to_cols_array_2d(),
                camera_pos: [0.0, 0.0, 1.0, 1.0],
                skin_matrices: Vec::with_capacity(model.gpu_mesh.total_matrix_count),
                morph_patches: Vec::new(),
                morph_revision: 0,
                total_vertex_count: model.gpu_mesh.base_vertices.len(),
                total_index_count: model.gpu_mesh.indices.len(),
            },
            scratch_local_trans: vec![Vec3::ZERO; node_count],
            scratch_local_rots: vec![Quat::IDENTITY; node_count],
            scratch_world: vec![Mat4::IDENTITY; node_count],
            scratch_append_rot: vec![Quat::IDENTITY; node_count],
            scratch_append_trans: vec![Vec3::ZERO; node_count],
            scratch_morph_weights,
        };
        let _ = state.evaluate(model, &AvatarPose::default(), 1.0 / 60.0, 260.0 / 320.0);
        state
    }

    pub fn latest_snapshot(&self) -> &FrameSnapshot {
        &self.latest
    }

    pub fn set_vrma_library(&mut self, library: Arc<VrmaLibrary>) {
        self.pose_engine.set_vrma_library(library);
    }

    pub fn play_vrma_clip(&mut self, name: &str, looping: bool) -> bool {
        self.pose_engine.play_vrma_clip(name, looping)
    }

    pub fn stop_vrma_clip(&mut self) {
        self.pose_engine.stop_vrma_clip();
    }

    pub fn active_vrma_clip_name(&self) -> Option<&str> {
        self.pose_engine.active_vrma_clip_name()
    }

    pub fn active_base_loop_name(&self) -> Option<&str> {
        self.pose_engine.active_base_loop_name()
    }

    pub fn has_required_idle_vrma(&self) -> bool {
        self.pose_engine.has_required_idle_vrma()
    }

    pub fn is_busy_animating(&self) -> bool {
        self.pose_engine.is_busy_animating()
    }

    fn sync_snapshot_for_model(&mut self, model: &AvatarModel) {
        let model_changed = self.latest.model_id != model.id;
        if model_changed
            || self.latest.morph_patches.len() != model.gpu_mesh.morph_spans.len()
        {
            if model_changed {
                self.spring_runtime.reset();
                self.last_morph_weights
                    .resize_with(model.gpu_mesh.morph_spans.len(), Vec::new);
                for (dst, span) in self
                    .last_morph_weights
                    .iter_mut()
                    .zip(&model.gpu_mesh.morph_spans)
                {
                    dst.clear();
                    dst.resize(span.sparse_targets.len(), 0.0);
                }
            }
            self.latest.morph_patches.clear();
            self.latest
                .morph_patches
                .reserve(model.gpu_mesh.morph_spans.len());
            for span in &model.gpu_mesh.morph_spans {
                let base_start = span.vertex_offset as usize + span.affected_start as usize;
                let base_end = base_start + span.affected_count as usize;
                let vertices = model
                    .gpu_mesh
                    .base_vertices
                    .get(base_start..base_end)
                    .map(|s| s.to_vec())
                    .unwrap_or_default();
                self.latest.morph_patches.push(MorphPatch {
                    vertex_offset: span.vertex_offset + span.affected_start,
                    revision: 0,
                    vertices,
                });
            }
            self.morph_revision = 0;
            self.latest.morph_revision = 0;
            self.latest.model_id = model.id;
            self.latest.total_vertex_count = model.gpu_mesh.base_vertices.len();
            self.latest.total_index_count = model.gpu_mesh.indices.len();
            self.latest
                .skin_matrices
                .reserve(model.gpu_mesh.total_matrix_count);
        }
    }

    fn ensure_scratch_buffers(&mut self, model: &AvatarModel) {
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
                .map(|span| vec![0.0; span.sparse_targets.len()])
                .collect();
        }
        if self.scratch_morph_weights.len() != span_count {
            self.scratch_morph_weights = model
                .gpu_mesh
                .morph_spans
                .iter()
                .map(|span| vec![0.0; span.sparse_targets.len()])
                .collect();
        }
        for (span_idx, span) in model.gpu_mesh.morph_spans.iter().enumerate() {
            let target_len = span.sparse_targets.len();
            if self.last_morph_weights[span_idx].len() != target_len {
                self.last_morph_weights[span_idx].resize(target_len, 0.0);
            }
            if self.scratch_morph_weights[span_idx].len() != target_len {
                self.scratch_morph_weights[span_idx].resize(target_len, 0.0);
            }
        }
    }

    pub fn evaluate_normalized_worlds(
        &mut self,
        model: &AvatarModel,
        pose: &NormalizedPose,
        dt_sec: f32,
    ) -> &[Mat4] {
        self.ensure_scratch_buffers(model);
        if model.has_append_bones {
            model.calibration.apply_normalized_pose_local(
                pose,
                &mut self.scratch_local_trans,
                &mut self.scratch_local_rots,
            );
            apply_append_transforms_with_scratch(
                &model.nodes,
                &model.eval_order,
                &model.calibration.rest_local_trans,
                &model.calibration.tpose_local_rots,
                &mut self.scratch_local_trans,
                &mut self.scratch_local_rots,
                &mut self.scratch_append_rot,
                &mut self.scratch_append_trans,
            );
            evaluate_world_matrices(
                &model.nodes,
                &model.topo_order,
                Mat4::from_quat(model.calibration.root_facing_rot),
                &self.scratch_local_trans,
                &self.scratch_local_rots,
                &mut self.scratch_world,
            );
        } else {
            model.calibration.apply_normalized_pose(
                &model.nodes,
                &model.topo_order,
                pose,
                &mut self.scratch_local_trans,
                &mut self.scratch_local_rots,
                &mut self.scratch_world,
            );
        }

        // SpringBone Verlet Step
        if !model.spring_system.is_empty() {
            self.spring_runtime.step(
                &model.spring_system,
                &model.nodes,
                &model.topo_order,
                model.calibration.root_facing_rot,
                &self.scratch_local_trans,
                &mut self.scratch_local_rots,
                &mut self.scratch_world,
                dt_sec,
            );
        }

        &self.scratch_world
    }

    #[cfg(test)]
    pub(crate) fn evaluate_pose_worlds(
        &mut self,
        model: &AvatarModel,
        pose: &AvatarPose,
        dt_sec: f32,
    ) -> Vec<Mat4> {
        let norm_pose = self.pose_engine.evaluate(pose, &model.calibration, 0.0);
        self.evaluate_normalized_worlds(model, &norm_pose, dt_sec)
            .to_vec()
    }

    pub fn evaluate_normalized(
        &mut self,
        model: &AvatarModel,
        pose: &NormalizedPose,
        dt_sec: f32,
        viewport_aspect: f32,
    ) -> &FrameSnapshot {
        self.sync_snapshot_for_model(model);
        self.evaluate_normalized_worlds(model, pose, dt_sec);

        // Build compact skin + node matrices in-place for GPU Linear Blend Skinning
        self.latest.skin_matrices.clear();
        let needed_mats = model.gpu_mesh.total_matrix_count.max(1);
        if self.latest.skin_matrices.capacity() < needed_mats {
            self.latest
                .skin_matrices
                .reserve(needed_mats - self.latest.skin_matrices.capacity());
        }
        for skin in &model.skins {
            for (&joint_node, &inv_bind) in
                skin.joints.iter().zip(skin.inverse_bind_matrices.iter())
            {
                self.latest
                    .skin_matrices
                    .push((self.scratch_world[joint_node] * inv_bind).to_cols_array_2d());
            }
        }
        for &node_world in &self.scratch_world {
            self.latest.skin_matrices.push(node_world.to_cols_array_2d());
        }
        if self.latest.skin_matrices.is_empty() {
            self.latest
                .skin_matrices
                .push(Mat4::IDENTITY.to_cols_array_2d());
        }

        // Expression & Lip-Sync Weight Mapping + Per-Span Dirty-Tracked Sparse Morph Patches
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

        for (span_idx, span) in model.gpu_mesh.morph_spans.iter().enumerate() {
            let mut span_dirty = false;
            for morph_idx in 0..span.sparse_targets.len() {
                let w = self.scratch_morph_weights[span_idx][morph_idx];
                let effective_w = if w > 0.001 { w } else { 0.0 };
                let last_w = &mut self.last_morph_weights[span_idx][morph_idx];
                if (effective_w - *last_w).abs() > 1e-4 {
                    span_dirty = true;
                    *last_w = effective_w;
                }
            }

            if span_dirty {
                self.morph_revision = self.morph_revision.wrapping_add(1).max(1);
                let patch = &mut self.latest.morph_patches[span_idx];
                let base_start = span.vertex_offset as usize + span.affected_start as usize;
                let base_end = base_start + span.affected_count as usize;
                if let Some(base_slice) = model.gpu_mesh.base_vertices.get(base_start..base_end) {
                    patch.vertices.copy_from_slice(base_slice);
                }
                for (morph_idx, target) in span.sparse_targets.iter().enumerate() {
                    let w = self.last_morph_weights[span_idx][morph_idx];
                    if w <= 0.001 {
                        continue;
                    }
                    for d in &target.deltas {
                        let local = (d.local_vert - span.affected_start) as usize;
                        if let Some(v) = patch.vertices.get_mut(local) {
                            v.position[0] += d.pos_delta[0] * w;
                            v.position[1] += d.pos_delta[1] * w;
                            v.position[2] += d.pos_delta[2] * w;
                            v.normal[0] += d.norm_delta[0] * w;
                            v.normal[1] += d.norm_delta[1] * w;
                            v.normal[2] += d.norm_delta[2] * w;
                        }
                    }
                }
                patch.revision = self.morph_revision;
            }
        }

        self.latest.morph_revision = self.morph_revision;

        // Camera View-Projection (glam::Mat4::perspective_rh uses [0, 1] depth for wgpu)
        let cam = model.framing.camera_for_aspect(viewport_aspect);
        self.latest.view_proj = cam.view_proj.to_cols_array_2d();
        self.latest.camera_pos = Vec4::from((cam.eye, 1.0)).to_array();
        &self.latest
    }

    pub fn evaluate(
        &mut self,
        model: &AvatarModel,
        pose: &AvatarPose,
        dt_sec: f32,
        viewport_aspect: f32,
    ) -> &FrameSnapshot {
        let norm_pose = self.pose_engine.evaluate(pose, &model.calibration, dt_sec);
        self.evaluate_normalized(model, &norm_pose, dt_sec, viewport_aspect)
    }
}
