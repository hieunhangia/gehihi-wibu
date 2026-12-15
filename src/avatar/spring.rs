use std::collections::HashSet;

use glam::{Mat4, Quat, Vec3};
use serde_json::Value;

use crate::avatar::humanoid::safe_rotation_arc;
use crate::avatar::vrm::{VrmNode, VrmVersion, evaluate_world_matrices, root_facing_rotation};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpringColliderShape {
    Sphere { offset: Vec3, radius: f32 },
    Capsule { offset: Vec3, tail: Vec3, radius: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringCollider {
    pub node_index: usize,
    pub shape: SpringColliderShape,
}

#[derive(Debug, Clone, Default)]
pub struct SpringColliderGroup {
    pub colliders: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
pub struct SpringJoint {
    pub node_index: usize,
    pub hit_radius: f32,
    pub stiffness: f32,
    pub drag: f32,
    pub gravity_power: f32,
    pub gravity_dir: Vec3,
    pub bone_axis: Vec3,
    pub bone_length: f32,
}

#[derive(Debug, Clone)]
pub struct SpringChain {
    pub joints: Vec<SpringJoint>,
    pub collider_groups: Vec<usize>,
    pub center_node: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct SpringBoneSystem {
    pub colliders: Vec<SpringCollider>,
    pub collider_groups: Vec<SpringColliderGroup>,
    pub chains: Vec<SpringChain>,
}

impl SpringBoneSystem {
    pub fn is_empty(&self) -> bool {
        self.chains.iter().all(|c| c.joints.is_empty())
    }

    pub fn joint_count(&self) -> usize {
        self.chains.iter().map(|c| c.joints.len()).sum()
    }
}

pub fn parse_spring_system(
    extensions: &serde_json::Map<String, Value>,
    version: VrmVersion,
    nodes: &[VrmNode],
) -> SpringBoneSystem {
    let mut system = SpringBoneSystem::default();
    let mut seen_nodes = HashSet::new();

    match version {
        VrmVersion::Vrm0 => parse_vrm0_spring_system(extensions, nodes, &mut system, &mut seen_nodes),
        VrmVersion::Vrm1 => parse_vrm1_spring_system(extensions, nodes, &mut system, &mut seen_nodes),
    }

    system
}

fn parse_vrm0_spring_system(
    extensions: &serde_json::Map<String, Value>,
    nodes: &[VrmNode],
    system: &mut SpringBoneSystem,
    seen_nodes: &mut HashSet<usize>,
) {
    let Some(sa) = extensions.get("VRM").and_then(|v| v.get("secondaryAnimation")) else {
        return;
    };

    if let Some(groups) = sa.get("colliderGroups").and_then(Value::as_array) {
        for group in groups {
            let mut group_colliders = Vec::new();
            if let Some(node_idx) = group
                .get("node")
                .and_then(Value::as_u64)
                .map(|u| u as usize)
                .filter(|&idx| idx < nodes.len())
                && let Some(cols) = group.get("colliders").and_then(Value::as_array)
            {
                for col in cols {
                    let offset = parse_vec3_raw(col.get("offset"), Vec3::ZERO);
                    let radius = parse_nonneg_f32(col.get("radius"), 0.0);
                    let col_idx = system.colliders.len();
                    system.colliders.push(SpringCollider {
                        node_index: node_idx,
                        shape: SpringColliderShape::Sphere { offset, radius },
                    });
                    group_colliders.push(col_idx);
                }
            }
            // Always push a group entry so boneGroups[*].colliderGroups indices stay aligned.
            system.collider_groups.push(SpringColliderGroup {
                colliders: group_colliders,
            });
        }
    }

    let Some(bone_groups) = sa.get("boneGroups").and_then(Value::as_array) else {
        return;
    };

    let vrm0_rot = root_facing_rotation(VrmVersion::Vrm0);

    for group in bone_groups {
        // VRM 0.0 spec has the typo "stiffiness"
        let stiffness = parse_nonneg_f32(
            group.get("stiffiness").or_else(|| group.get("stiffness")),
            1.0,
        );
        let drag = parse_clamped_f32(group.get("dragForce"), 0.4, 0.0, 1.0);
        let gravity_power = parse_nonneg_f32(group.get("gravityPower"), 0.0);
        let raw_gravity_dir = parse_unit_vec3(group.get("gravityDir"), Vec3::NEG_Y);
        let gravity_dir = (vrm0_rot * raw_gravity_dir).normalize_or(Vec3::NEG_Y);
        let hit_radius = parse_nonneg_f32(group.get("hitRadius"), 0.02);

        let center_node = group
            .get("center")
            .and_then(Value::as_i64)
            .and_then(|c| (c >= 0).then_some(c as usize))
            .filter(|&c| c < nodes.len());

        let collider_groups = parse_valid_group_indices(
            group.get("colliderGroups"),
            system.collider_groups.len(),
        );

        let Some(bones) = group.get("bones").and_then(Value::as_array) else {
            continue;
        };

        for root_val in bones {
            let Some(root_idx) = root_val
                .as_u64()
                .map(|u| u as usize)
                .filter(|&idx| idx < nodes.len())
            else {
                continue;
            };

            let mut chain_joints = Vec::new();
            let mut stack = vec![(root_idx, 0usize, true)];
            while let Some((idx, depth, is_root)) = stack.pop() {
                if depth > 64 || !seen_nodes.insert(idx) {
                    continue;
                }

                let children = &nodes[idx].children;
                if children.is_empty() && !is_root {
                    continue;
                }

                let (bone_axis, bone_length) = compute_bone_axis_length(nodes, idx);
                chain_joints.push(SpringJoint {
                    node_index: idx,
                    hit_radius,
                    stiffness,
                    drag,
                    gravity_power,
                    gravity_dir,
                    bone_axis,
                    bone_length,
                });

                for &child in children.iter().rev() {
                    if child < nodes.len() {
                        stack.push((child, depth + 1, false));
                    }
                }
            }

            if !chain_joints.is_empty() {
                system.chains.push(SpringChain {
                    joints: chain_joints,
                    collider_groups: collider_groups.clone(),
                    center_node,
                });
            }
        }
    }
}

fn parse_vrm1_spring_system(
    extensions: &serde_json::Map<String, Value>,
    nodes: &[VrmNode],
    system: &mut SpringBoneSystem,
    seen_nodes: &mut HashSet<usize>,
) {
    let Some(sb) = extensions.get("VRMC_springBone") else {
        return;
    };

    let mut collider_map: Vec<Option<usize>> = Vec::new();
    if let Some(cols) = sb.get("colliders").and_then(Value::as_array) {
        collider_map.reserve(cols.len());
        for col in cols {
            let Some(node_idx) = col
                .get("node")
                .and_then(Value::as_u64)
                .map(|u| u as usize)
                .filter(|&idx| idx < nodes.len())
            else {
                collider_map.push(None);
                continue;
            };

            let Some(shape_obj) = col.get("shape").and_then(Value::as_object) else {
                collider_map.push(None);
                continue;
            };

            let shape = if let Some(sphere) = shape_obj.get("sphere") {
                let offset = parse_vec3_raw(sphere.get("offset"), Vec3::ZERO);
                let radius = parse_nonneg_f32(sphere.get("radius"), 0.0);
                SpringColliderShape::Sphere { offset, radius }
            } else if let Some(capsule) = shape_obj.get("capsule") {
                let offset = parse_vec3_raw(capsule.get("offset"), Vec3::ZERO);
                let tail = parse_vec3_raw(capsule.get("tail"), offset);
                let radius = parse_nonneg_f32(capsule.get("radius"), 0.0);
                SpringColliderShape::Capsule {
                    offset,
                    tail,
                    radius,
                }
            } else {
                collider_map.push(None);
                continue;
            };

            let col_idx = system.colliders.len();
            system.colliders.push(SpringCollider {
                node_index: node_idx,
                shape,
            });
            collider_map.push(Some(col_idx));
        }
    }

    if let Some(groups) = sb.get("colliderGroups").and_then(Value::as_array) {
        for group in groups {
            let mut group_colliders = Vec::new();
            if let Some(cols) = group.get("colliders").and_then(Value::as_array) {
                for val in cols {
                    if let Some(raw_idx) = val.as_u64().map(|u| u as usize)
                        && let Some(Some(mapped)) = collider_map.get(raw_idx)
                    {
                        group_colliders.push(*mapped);
                    }
                }
            }
            system.collider_groups.push(SpringColliderGroup {
                colliders: group_colliders,
            });
        }
    }

    let Some(springs) = sb.get("springs").and_then(Value::as_array) else {
        return;
    };

    for spring in springs {
        let center_node = spring
            .get("center")
            .and_then(Value::as_u64)
            .map(|u| u as usize)
            .filter(|&idx| idx < nodes.len());

        let collider_groups = parse_valid_group_indices(
            spring.get("colliderGroups"),
            system.collider_groups.len(),
        );

        let Some(joints) = spring.get("joints").and_then(Value::as_array) else {
            continue;
        };
        if joints.is_empty() {
            continue;
        }

        let mut chain_joints = Vec::new();
        if joints.len() == 1 {
            if let Some(joint_spec) = parse_vrm1_joint_entry(&joints[0], nodes, seen_nodes, None) {
                chain_joints.push(joint_spec);
            }
        } else {
            for k in 0..(joints.len() - 1) {
                let next_node = joints[k + 1]
                    .get("node")
                    .and_then(Value::as_u64)
                    .map(|u| u as usize)
                    .filter(|&idx| idx < nodes.len());
                if let Some(joint_spec) =
                    parse_vrm1_joint_entry(&joints[k], nodes, seen_nodes, next_node)
                {
                    chain_joints.push(joint_spec);
                }
            }
        }

        if !chain_joints.is_empty() {
            system.chains.push(SpringChain {
                joints: chain_joints,
                collider_groups,
                center_node,
            });
        }
    }
}

fn parse_vrm1_joint_entry(
    joint: &Value,
    nodes: &[VrmNode],
    seen_nodes: &mut HashSet<usize>,
    next_node_idx: Option<usize>,
) -> Option<SpringJoint> {
    let node_idx = joint
        .get("node")
        .and_then(Value::as_u64)
        .map(|u| u as usize)
        .filter(|&idx| idx < nodes.len())?;
    if !seen_nodes.insert(node_idx) {
        return None;
    }

    let hit_radius = parse_nonneg_f32(joint.get("hitRadius"), 0.02);
    let stiffness = parse_nonneg_f32(joint.get("stiffness"), 1.0);
    let drag = parse_clamped_f32(joint.get("dragForce"), 0.4, 0.0, 1.0);
    let gravity_power = parse_nonneg_f32(joint.get("gravityPower"), 0.0);
    let gravity_dir = parse_unit_vec3(joint.get("gravityDir"), Vec3::NEG_Y);

    let (bone_axis, bone_length) = if let Some(next_idx) = next_node_idx
        && nodes[next_idx].parent == Some(node_idx)
        && nodes[next_idx].translation.is_finite()
        && nodes[next_idx].translation.length() > 1e-4
    {
        let t = nodes[next_idx].translation;
        let len = t.length();
        (t / len, len)
    } else {
        compute_bone_axis_length(nodes, node_idx)
    };

    Some(SpringJoint {
        node_index: node_idx,
        hit_radius,
        stiffness,
        drag,
        gravity_power,
        gravity_dir,
        bone_axis,
        bone_length,
    })
}

fn parse_valid_group_indices(val: Option<&Value>, group_count: usize) -> Vec<usize> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_u64().map(|u| u as usize))
                .filter(|&idx| idx < group_count)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_nonneg_f32(val: Option<&Value>, default: f32) -> f32 {
    let raw = val.and_then(Value::as_f64).map(|v| v as f32).unwrap_or(default);
    if raw.is_finite() { raw.max(0.0) } else { default }
}

fn parse_clamped_f32(val: Option<&Value>, default: f32, min: f32, max: f32) -> f32 {
    let raw = val.and_then(Value::as_f64).map(|v| v as f32).unwrap_or(default);
    if raw.is_finite() {
        raw.clamp(min, max)
    } else {
        default
    }
}

fn parse_vec3_raw(val: Option<&Value>, default: Vec3) -> Vec3 {
    let Some(v) = val else {
        return default;
    };
    let finite_comp = |opt: Option<&Value>, fb: f32| -> f32 {
        let f = opt.and_then(Value::as_f64).map(|x| x as f32).unwrap_or(fb);
        if f.is_finite() { f } else { fb }
    };

    if let Some(arr) = v.as_array()
        && arr.len() >= 3
    {
        return Vec3::new(
            finite_comp(arr.first(), default.x),
            finite_comp(arr.get(1), default.y),
            finite_comp(arr.get(2), default.z),
        );
    }
    if let Some(obj) = v.as_object() {
        return Vec3::new(
            finite_comp(obj.get("x"), default.x),
            finite_comp(obj.get("y"), default.y),
            finite_comp(obj.get("z"), default.z),
        );
    }
    default
}

fn parse_unit_vec3(val: Option<&Value>, default: Vec3) -> Vec3 {
    let vec = parse_vec3_raw(val, default);
    if vec.is_finite() && vec.length_squared() > 1e-8 {
        vec.normalize()
    } else {
        default
    }
}

fn compute_bone_axis_length(nodes: &[VrmNode], idx: usize) -> (Vec3, f32) {
    if let Some(&child_idx) = nodes[idx].children.first()
        && let Some(child) = nodes.get(child_idx)
        && child.translation.is_finite()
    {
        let len = child.translation.length();
        if len > 1e-4 {
            return (child.translation / len, len);
        }
    }
    (Vec3::NEG_Y, 0.07)
}

#[derive(Debug, Clone, Copy)]
enum WorldCollider {
    Sphere { center: Vec3, radius: f32 },
    Capsule { head: Vec3, tail: Vec3, radius: f32 },
}

#[derive(Debug, Clone, Copy, Default)]
struct SpringJointState {
    prev_tail: Vec3,
    current_tail: Vec3,
}

#[derive(Debug, Default)]
pub struct SpringBoneRuntime {
    joint_states: Vec<SpringJointState>,
    rest_local_rots: Vec<Quat>,
    world_colliders: Vec<WorldCollider>,
    initialized: bool,
}

impl SpringBoneRuntime {
    pub fn new(system: &SpringBoneSystem) -> Self {
        let joint_count = system.joint_count();
        Self {
            joint_states: vec![SpringJointState::default(); joint_count],
            rest_local_rots: vec![Quat::IDENTITY; joint_count],
            world_colliders: vec![
                WorldCollider::Sphere {
                    center: Vec3::ZERO,
                    radius: 0.0,
                };
                system.colliders.len()
            ],
            initialized: false,
        }
    }

    pub fn reset(&mut self) {
        self.initialized = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        system: &SpringBoneSystem,
        nodes: &[VrmNode],
        topo_order: &[usize],
        root_facing_rot: Quat,
        local_trans: &[Vec3],
        local_rots: &mut [Quat],
        world: &mut [Mat4],
        dt_sec: f32,
    ) {
        if system.is_empty() {
            return;
        }

        let joint_count = system.joint_count();
        if self.joint_states.len() != joint_count {
            self.joint_states.resize(joint_count, SpringJointState::default());
            self.rest_local_rots.resize(joint_count, Quat::IDENTITY);
            self.initialized = false;
        }
        if self.world_colliders.len() != system.colliders.len() {
            self.world_colliders.resize(
                system.colliders.len(),
                WorldCollider::Sphere {
                    center: Vec3::ZERO,
                    radius: 0.0,
                },
            );
        }

        if !self.initialized {
            let mut state_idx = 0;
            for chain in &system.chains {
                let world_to_center = chain.center_node.and_then(|c| {
                    let m = world.get(c)?;
                    if m.is_finite() {
                        let inv = m.inverse();
                        inv.is_finite().then_some(inv)
                    } else {
                        None
                    }
                });
                for joint in &chain.joints {
                    let m = world[joint.node_index];
                    let head_world = m.w_axis.truncate();
                    let tail_world =
                        head_world + m.transform_vector3(joint.bone_axis * joint.bone_length);
                    let stored = match world_to_center {
                        Some(inv) => inv.transform_point3(tail_world),
                        None => tail_world,
                    };
                    self.joint_states[state_idx] = SpringJointState {
                        prev_tail: stored,
                        current_tail: stored,
                    };
                    state_idx += 1;
                }
            }
            self.initialized = true;
            return;
        }

        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.min(0.05)
        } else {
            0.0
        };
        if dt <= 0.0 {
            return;
        }

        for (dst, col) in self.world_colliders.iter_mut().zip(&system.colliders) {
            let m = world[col.node_index];
            let max_s = m
                .x_axis
                .truncate()
                .length()
                .max(m.y_axis.truncate().length())
                .max(m.z_axis.truncate().length());
            let scale = if max_s.is_finite() && max_s > 1e-6 {
                max_s
            } else {
                1.0
            };
            *dst = match col.shape {
                SpringColliderShape::Sphere { offset, radius } => WorldCollider::Sphere {
                    center: m.transform_point3(offset),
                    radius: (radius * scale).max(0.0),
                },
                SpringColliderShape::Capsule {
                    offset,
                    tail,
                    radius,
                } => WorldCollider::Capsule {
                    head: m.transform_point3(offset),
                    tail: m.transform_point3(tail),
                    radius: (radius * scale).max(0.0),
                },
            };
        }

        let mut state_idx = 0;
        for chain in &system.chains {
            for joint in &chain.joints {
                self.rest_local_rots[state_idx] = local_rots[joint.node_index];
                state_idx += 1;
            }
        }

        const MAX_SUBSTEP: f32 = 1.0 / 60.0;
        let substeps = ((dt / MAX_SUBSTEP).ceil() as u32).clamp(1, 4);
        let sub_dt = dt / (substeps as f32);
        let root_mat = Mat4::from_quat(root_facing_rot);

        for _ in 0..substeps {
            let mut state_idx = 0;
            for chain in &system.chains {
                let (center_to_world, world_to_center) = match chain.center_node {
                    Some(c) => {
                        let m = world[c];
                        if m.is_finite() {
                            let inv = m.inverse();
                            if inv.is_finite() {
                                (Some(m), Some(inv))
                            } else {
                                (None, None)
                            }
                        } else {
                            (None, None)
                        }
                    }
                    None => (None, None),
                };

                for joint in &chain.joints {
                    let idx = joint.node_index;
                    let parent_world = match nodes[idx].parent {
                        Some(p) => world[p],
                        None => root_mat,
                    };
                    let parent_rot = extract_rotation(parent_world, root_facing_rot);
                    let head_world = parent_world.transform_point3(local_trans[idx]);
                    let rest_world_rot = (parent_rot * self.rest_local_rots[state_idx]).normalize();
                    let rest_dir = (rest_world_rot * joint.bone_axis).normalize_or_zero();

                    let cur_stored = self.joint_states[state_idx].current_tail;
                    let prev_stored = self.joint_states[state_idx].prev_tail;
                    let cur_world = match center_to_world {
                        Some(m) => m.transform_point3(cur_stored),
                        None => cur_stored,
                    };
                    let prev_world = match center_to_world {
                        Some(m) => m.transform_point3(prev_stored),
                        None => prev_stored,
                    };

                    let inertia = (cur_world - prev_world) * (1.0 - joint.drag);
                    let stiffness_force = rest_dir * (joint.stiffness * sub_dt);
                    let gravity_force = joint.gravity_dir * (joint.gravity_power * sub_dt);
                    let mut next_tail = cur_world + inertia + stiffness_force + gravity_force;
                    next_tail = constrain_length(head_world, next_tail, rest_dir, joint.bone_length);

                    for &group_idx in &chain.collider_groups {
                        for &col_idx in &system.collider_groups[group_idx].colliders {
                            next_tail = resolve_collider(
                                next_tail,
                                head_world,
                                rest_dir,
                                joint.bone_length,
                                joint.hit_radius,
                                self.world_colliders[col_idx],
                            );
                        }
                    }

                    if !next_tail.is_finite() {
                        next_tail = head_world + rest_dir * joint.bone_length;
                    }

                    let next_stored = match world_to_center {
                        Some(inv) => inv.transform_point3(next_tail),
                        None => next_tail,
                    };
                    self.joint_states[state_idx] = SpringJointState {
                        prev_tail: cur_stored,
                        current_tail: next_stored,
                    };

                    let dir_norm = (next_tail - head_world).normalize_or_zero();
                    if rest_dir.length_squared() > 1e-8 && dir_norm.length_squared() > 1e-8 {
                        let delta_world = safe_rotation_arc(rest_dir, dir_norm, Vec3::Z);
                        let new_world_rot = (delta_world * rest_world_rot).normalize();
                        let local_rot = (parent_rot.inverse() * new_world_rot).normalize();
                        if local_rot.is_finite() && local_rot.length_squared() > 1e-8 {
                            local_rots[idx] = local_rot;
                        }
                    }

                    world[idx] = parent_world
                        * Mat4::from_scale_rotation_translation(
                            nodes[idx].scale,
                            local_rots[idx],
                            local_trans[idx],
                        );

                    state_idx += 1;
                }
            }
        }

        evaluate_world_matrices(
            nodes,
            topo_order,
            root_mat,
            local_trans,
            local_rots,
            world,
        );
    }
}

#[inline]
fn extract_rotation(m: Mat4, fallback: Quat) -> Quat {
    let (_, r, _) = m.to_scale_rotation_translation();
    if r.is_finite() && r.length_squared() > 1e-8 {
        r.normalize()
    } else {
        fallback
    }
}

#[inline]
fn constrain_length(head: Vec3, tail: Vec3, fallback_dir: Vec3, bone_length: f32) -> Vec3 {
    let diff = tail - head;
    let dir = if diff.is_finite() && diff.length_squared() > 1e-12 {
        diff.normalize()
    } else if fallback_dir.is_finite() && fallback_dir.length_squared() > 1e-12 {
        fallback_dir.normalize()
    } else {
        Vec3::NEG_Y
    };
    head + dir * bone_length
}

#[inline]
fn resolve_sphere(
    tail: Vec3,
    head: Vec3,
    rest_dir: Vec3,
    bone_length: f32,
    hit_radius: f32,
    center: Vec3,
    radius: f32,
) -> Vec3 {
    let r_sum = radius + hit_radius;
    let diff = tail - center;
    let dist_sq = diff.length_squared();
    if dist_sq < r_sum * r_sum {
        let n = if dist_sq > 1e-12 {
            diff / dist_sq.sqrt()
        } else if rest_dir.length_squared() > 1e-12 {
            rest_dir.normalize()
        } else {
            Vec3::Y
        };
        let pushed = center + n * r_sum;
        constrain_length(head, pushed, rest_dir, bone_length)
    } else {
        tail
    }
}

#[inline]
fn resolve_collider(
    tail: Vec3,
    head: Vec3,
    rest_dir: Vec3,
    bone_length: f32,
    hit_radius: f32,
    collider: WorldCollider,
) -> Vec3 {
    match collider {
        WorldCollider::Sphere { center, radius } => {
            resolve_sphere(tail, head, rest_dir, bone_length, hit_radius, center, radius)
        }
        WorldCollider::Capsule {
            head: cap_head,
            tail: cap_tail,
            radius,
        } => {
            let seg = cap_tail - cap_head;
            let seg_len_sq = seg.length_squared();
            let closest = if seg_len_sq > 1e-12 {
                let t = ((tail - cap_head).dot(seg) / seg_len_sq).clamp(0.0, 1.0);
                cap_head + seg * t
            } else {
                cap_head
            };
            resolve_sphere(tail, head, rest_dir, bone_length, hit_radius, closest, radius)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_node(parent: Option<usize>, children: Vec<usize>, translation: Vec3) -> VrmNode {
        VrmNode {
            parent,
            children,
            translation,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }

    fn init_pose_arrays(nodes: &[VrmNode]) -> (Vec<usize>, Vec<Vec3>, Vec<Quat>, Vec<Mat4>) {
        let topo_order: Vec<usize> = (0..nodes.len()).collect();
        let local_trans: Vec<Vec3> = nodes.iter().map(|n| n.translation).collect();
        let local_rots: Vec<Quat> = nodes.iter().map(|n| n.rotation).collect();
        let mut world = vec![Mat4::IDENTITY; nodes.len()];
        evaluate_world_matrices(
            nodes,
            &topo_order,
            Mat4::IDENTITY,
            &local_trans,
            &local_rots,
            &mut world,
        );
        (topo_order, local_trans, local_rots, world)
    }

    #[test]
    fn parses_vrm0_secondary_animation_colliders_typo_center_and_branching_dfs() {
        // 0: Head (center), 1: HairRoot -> [2, 4], 2: BranchA -> [3], 3: TipA, 4: BranchB -> [5], 5: TipB
        let nodes = vec![
            make_node(None, vec![1], Vec3::new(0.0, 1.5, 0.0)),
            make_node(Some(0), vec![2, 4], Vec3::new(0.0, 0.0, 0.0)),
            make_node(Some(1), vec![3], Vec3::new(-0.1, -0.2, 0.0)),
            make_node(Some(2), vec![], Vec3::new(0.0, -0.2, 0.0)),
            make_node(Some(1), vec![5], Vec3::new(0.1, -0.2, 0.0)),
            make_node(Some(4), vec![], Vec3::new(0.0, -0.2, 0.0)),
        ];

        let ext_json: serde_json::Map<String, Value> = serde_json::from_value(serde_json::json!({
            "VRM": {
                "secondaryAnimation": {
                    "colliderGroups": [
                        { "node": 999, "colliders": [{ "offset": { "x": 1.0, "y": 2.0, "z": 3.0 }, "radius": 0.5 }] },
                        { "node": 0, "colliders": [{ "offset": { "x": 0.0, "y": 0.1, "z": 0.2 }, "radius": 0.15 }] }
                    ],
                    "boneGroups": [
                        {
                            "stiffiness": 1.5,
                            "dragForce": 0.35,
                            "gravityPower": 0.5,
                            "gravityDir": { "x": 0.0, "y": -1.0, "z": 1.0 },
                            "hitRadius": 0.04,
                            "center": 0,
                            "colliderGroups": [1, 99],
                            "bones": [1]
                        },
                        {
                            "stiffness": 2.0,
                            "center": -1,
                            "bones": []
                        }
                    ]
                }
            }
        }))
        .unwrap();

        let sys = parse_spring_system(&ext_json, VrmVersion::Vrm0, &nodes);
        assert_eq!(sys.collider_groups.len(), 2);
        assert!(sys.collider_groups[0].colliders.is_empty());
        assert_eq!(sys.collider_groups[1].colliders, vec![0]);
        assert_eq!(
            sys.colliders[0],
            SpringCollider {
                node_index: 0,
                shape: SpringColliderShape::Sphere {
                    offset: Vec3::new(0.0, 0.1, 0.2),
                    radius: 0.15,
                },
            }
        );

        assert_eq!(sys.chains.len(), 1);
        let chain = &sys.chains[0];
        assert_eq!(chain.center_node, Some(0));
        assert_eq!(chain.collider_groups, vec![1]);
        // Pre-order DFS: 1 -> 2 (skip leaf 3) -> 4 (skip leaf 5)
        let joint_nodes: Vec<usize> = chain.joints.iter().map(|j| j.node_index).collect();
        assert_eq!(joint_nodes, vec![1, 2, 4]);
        assert!((chain.joints[0].stiffness - 1.5).abs() < 1e-6);
        assert!((chain.joints[0].hit_radius - 0.04).abs() < 1e-6);
        // VRM 0.0 gravityDir (0, -1, 1) rotated by PI around Y -> (0, -1, -1) normalized
        let expected_g = Vec3::new(0.0, -1.0, -1.0).normalize();
        assert!((chain.joints[0].gravity_dir - expected_g).length() < 1e-5);
    }

    #[test]
    fn parses_vrm1_spring_bone_sphere_capsule_multi_and_single_joint() {
        // 0: Body, 1: ChainA0 -> 2: ChainA1 -> 3: ChainA_Tail, 4: SingleJoint -> 5: SingleTip
        let nodes = vec![
            make_node(None, vec![1, 4], Vec3::ZERO),
            make_node(Some(0), vec![2], Vec3::new(0.0, 1.5, 0.0)),
            make_node(Some(1), vec![3], Vec3::new(0.0, -0.25, 0.0)),
            make_node(Some(2), vec![], Vec3::new(0.0, -0.30, 0.0)),
            make_node(Some(0), vec![5], Vec3::new(0.2, 1.4, 0.0)),
            make_node(Some(4), vec![], Vec3::new(0.0, -0.18, 0.0)),
        ];

        let ext_json: serde_json::Map<String, Value> = serde_json::from_value(serde_json::json!({
            "VRMC_springBone": {
                "specVersion": "1.0",
                "colliders": [
                    { "node": 99, "shape": { "sphere": { "offset": [0.0, 0.0, 0.0], "radius": 0.1 } } },
                    { "node": 0, "shape": { "sphere": { "offset": [0.0, 1.0, 0.0], "radius": 0.2 } } },
                    { "node": 0, "shape": { "capsule": { "offset": [0.0, 0.8, 0.0], "tail": [0.0, 1.2, 0.0], "radius": 0.12 } } }
                ],
                "colliderGroups": [
                    { "colliders": [0, 1, 2, 99] }
                ],
                "springs": [
                    {
                        "center": 0,
                        "colliderGroups": [0],
                        "joints": [
                            { "node": 1, "hitRadius": 0.03, "stiffness": 1.1, "dragForce": 0.5, "gravityPower": 0.4, "gravityDir": [0.0, -1.0, 0.0] },
                            { "node": 2, "hitRadius": 0.02, "stiffness": 0.9, "dragForce": 0.3 },
                            { "node": 3 }
                        ]
                    },
                    {
                        "joints": [
                            { "node": 4, "hitRadius": 0.05, "stiffness": 2.0 }
                        ]
                    }
                ]
            }
        }))
        .unwrap();

        let sys = parse_spring_system(&ext_json, VrmVersion::Vrm1, &nodes);
        assert_eq!(sys.colliders.len(), 2);
        assert_eq!(sys.collider_groups.len(), 1);
        assert_eq!(sys.collider_groups[0].colliders, vec![0, 1]);
        assert!(matches!(
            sys.colliders[0].shape,
            SpringColliderShape::Sphere { offset, radius } if offset == Vec3::new(0.0, 1.0, 0.0) && (radius - 0.2).abs() < 1e-6
        ));
        assert!(matches!(
            sys.colliders[1].shape,
            SpringColliderShape::Capsule { offset, tail, radius }
                if offset == Vec3::new(0.0, 0.8, 0.0) && tail == Vec3::new(0.0, 1.2, 0.0) && (radius - 0.12).abs() < 1e-6
        ));

        assert_eq!(sys.chains.len(), 2);
        assert_eq!(sys.chains[0].center_node, Some(0));
        assert_eq!(sys.chains[0].joints.len(), 2);
        assert_eq!(sys.chains[0].joints[0].node_index, 1);
        assert!((sys.chains[0].joints[0].bone_length - 0.25).abs() < 1e-5);
        assert_eq!(sys.chains[0].joints[1].node_index, 2);
        assert!((sys.chains[0].joints[1].bone_length - 0.30).abs() < 1e-5);

        assert_eq!(sys.chains[1].joints.len(), 1);
        assert_eq!(sys.chains[1].joints[0].node_index, 4);
        assert!((sys.chains[1].joints[0].bone_length - 0.18).abs() < 1e-5);
    }

    #[test]
    fn sphere_collider_pushes_out_tail_while_preserving_bone_length() {
        // Node 0: collider anchor at origin
        // Node 1: spring joint at (0, 1.0, 0), hanging down -Y with length 0.5 -> rest tail at (0, 0.5, 0)
        // Sphere collider at (0.05, 0.55, 0) with radius 0.25, joint hit_radius 0.05 -> min dist 0.30
        let nodes = vec![
            make_node(None, vec![1, 2], Vec3::ZERO),
            make_node(Some(0), vec![2], Vec3::new(0.0, 1.0, 0.0)),
            make_node(Some(1), vec![], Vec3::new(0.0, -0.5, 0.0)),
        ];
        let (topo_order, local_trans, mut local_rots, mut world) = init_pose_arrays(&nodes);

        let col_center = Vec3::new(0.05, 0.55, 0.0);
        let col_radius = 0.25;
        let hit_radius = 0.05;
        let bone_length = 0.5;

        let system = SpringBoneSystem {
            colliders: vec![SpringCollider {
                node_index: 0,
                shape: SpringColliderShape::Sphere {
                    offset: col_center,
                    radius: col_radius,
                },
            }],
            collider_groups: vec![SpringColliderGroup { colliders: vec![0] }],
            chains: vec![SpringChain {
                joints: vec![SpringJoint {
                    node_index: 1,
                    hit_radius,
                    stiffness: 1.0,
                    drag: 0.4,
                    gravity_power: 0.0,
                    gravity_dir: Vec3::NEG_Y,
                    bone_axis: Vec3::NEG_Y,
                    bone_length,
                }],
                collider_groups: vec![0],
                center_node: None,
            }],
        };

        let mut runtime = SpringBoneRuntime::new(&system);
        for _ in 0..5 {
            runtime.step(
                &system,
                &nodes,
                &topo_order,
                Quat::IDENTITY,
                &local_trans,
                &mut local_rots,
                &mut world,
                1.0 / 60.0,
            );
        }

        let head_pos = world[1].w_axis.truncate();
        let tail_pos = world[2].w_axis.truncate();
        let dist_to_collider = (tail_pos - col_center).length();
        let actual_len = (tail_pos - head_pos).length();

        assert!(
            dist_to_collider >= col_radius + hit_radius - 1e-3,
            "tail should stay outside sphere collider: dist={dist_to_collider}, min={}",
            col_radius + hit_radius
        );
        assert!(
            (actual_len - bone_length).abs() < 1e-4,
            "bone_length must be preserved: actual={actual_len}, expected={bone_length}"
        );
    }

    #[test]
    fn capsule_collider_pushes_out_tail_along_segment_while_preserving_bone_length() {
        let nodes = vec![
            make_node(None, vec![1], Vec3::ZERO),
            make_node(Some(0), vec![2], Vec3::new(0.0, 1.0, 0.0)),
            make_node(Some(1), vec![], Vec3::new(0.0, -0.5, 0.0)),
        ];
        let (topo_order, local_trans, mut local_rots, mut world) = init_pose_arrays(&nodes);

        let cap_a = Vec3::new(-0.4, 0.5, 0.05);
        let cap_b = Vec3::new(0.4, 0.5, 0.05);
        let col_radius = 0.20;
        let hit_radius = 0.05;
        let bone_length = 0.5;

        let system = SpringBoneSystem {
            colliders: vec![SpringCollider {
                node_index: 0,
                shape: SpringColliderShape::Capsule {
                    offset: cap_a,
                    tail: cap_b,
                    radius: col_radius,
                },
            }],
            collider_groups: vec![SpringColliderGroup { colliders: vec![0] }],
            chains: vec![SpringChain {
                joints: vec![SpringJoint {
                    node_index: 1,
                    hit_radius,
                    stiffness: 1.0,
                    drag: 0.4,
                    gravity_power: 0.0,
                    gravity_dir: Vec3::NEG_Y,
                    bone_axis: Vec3::NEG_Y,
                    bone_length,
                }],
                collider_groups: vec![0],
                center_node: None,
            }],
        };

        let mut runtime = SpringBoneRuntime::new(&system);
        for _ in 0..5 {
            runtime.step(
                &system,
                &nodes,
                &topo_order,
                Quat::IDENTITY,
                &local_trans,
                &mut local_rots,
                &mut world,
                1.0 / 60.0,
            );
        }

        let head_pos = world[1].w_axis.truncate();
        let tail_pos = world[2].w_axis.truncate();
        let seg = cap_b - cap_a;
        let t = ((tail_pos - cap_a).dot(seg) / seg.length_squared()).clamp(0.0, 1.0);
        let closest = cap_a + seg * t;
        let dist = (tail_pos - closest).length();
        let actual_len = (tail_pos - head_pos).length();

        assert!(
            dist >= col_radius + hit_radius - 1e-3,
            "tail should stay outside capsule collider: dist={dist}, min={}",
            col_radius + hit_radius
        );
        assert!(
            (actual_len - bone_length).abs() < 1e-4,
            "bone_length must be preserved: actual={actual_len}, expected={bone_length}"
        );
    }

    #[test]
    fn multi_joint_chain_propagates_live_without_detaching() {
        // 3 active joints: 0 -> 1 -> 2 -> 3 (tip)
        let nodes = vec![
            make_node(None, vec![1], Vec3::new(0.0, 1.5, 0.0)),
            make_node(Some(0), vec![2], Vec3::new(0.0, -0.2, 0.0)),
            make_node(Some(1), vec![3], Vec3::new(0.0, -0.2, 0.0)),
            make_node(Some(2), vec![], Vec3::new(0.0, -0.2, 0.0)),
        ];
        let (topo_order, local_trans, mut local_rots, mut world) = init_pose_arrays(&nodes);

        let system = SpringBoneSystem {
            colliders: Vec::new(),
            collider_groups: Vec::new(),
            chains: vec![SpringChain {
                joints: vec![
                    SpringJoint {
                        node_index: 0,
                        hit_radius: 0.02,
                        stiffness: 0.5,
                        drag: 0.2,
                        gravity_power: 2.0,
                        gravity_dir: Vec3::X,
                        bone_axis: Vec3::NEG_Y,
                        bone_length: 0.2,
                    },
                    SpringJoint {
                        node_index: 1,
                        hit_radius: 0.02,
                        stiffness: 0.5,
                        drag: 0.2,
                        gravity_power: 2.0,
                        gravity_dir: Vec3::X,
                        bone_axis: Vec3::NEG_Y,
                        bone_length: 0.2,
                    },
                    SpringJoint {
                        node_index: 2,
                        hit_radius: 0.02,
                        stiffness: 0.5,
                        drag: 0.2,
                        gravity_power: 2.0,
                        gravity_dir: Vec3::X,
                        bone_axis: Vec3::NEG_Y,
                        bone_length: 0.2,
                    },
                ],
                collider_groups: Vec::new(),
                center_node: None,
            }],
        };

        let mut runtime = SpringBoneRuntime::new(&system);
        for _ in 0..10 {
            runtime.step(
                &system,
                &nodes,
                &topo_order,
                Quat::IDENTITY,
                &local_trans,
                &mut local_rots,
                &mut world,
                1.0 / 60.0,
            );
        }

        let p0 = world[0].w_axis.truncate();
        let p1 = world[1].w_axis.truncate();
        let p2 = world[2].w_axis.truncate();
        let p3 = world[3].w_axis.truncate();

        assert!(p0.is_finite() && p1.is_finite() && p2.is_finite() && p3.is_finite());
        assert!(((p1 - p0).length() - 0.2).abs() < 1e-4);
        assert!(((p2 - p1).length() - 0.2).abs() < 1e-4);
        assert!(((p3 - p2).length() - 0.2).abs() < 1e-4);
        // Sideways gravity (+X) must swing the chain toward +X
        assert!(p3.x > 0.05, "expected chain tip to swing +X, got {p3:?}");
    }

    #[test]
    fn center_node_translation_invariance_prevents_whipping() {
        // 0: CenterNode (root), 1: HairJoint, 2: HairTip
        let nodes = vec![
            make_node(None, vec![1], Vec3::new(0.0, 1.5, 0.0)),
            make_node(Some(0), vec![2], Vec3::new(0.0, 0.0, 0.0)),
            make_node(Some(1), vec![], Vec3::new(0.0, -0.3, 0.0)),
        ];
        let (topo_order, mut local_trans, mut local_rots, mut world) = init_pose_arrays(&nodes);

        let system = SpringBoneSystem {
            colliders: Vec::new(),
            collider_groups: Vec::new(),
            chains: vec![SpringChain {
                joints: vec![SpringJoint {
                    node_index: 1,
                    hit_radius: 0.02,
                    stiffness: 1.0,
                    drag: 0.4,
                    gravity_power: 0.0,
                    gravity_dir: Vec3::NEG_Y,
                    bone_axis: Vec3::NEG_Y,
                    bone_length: 0.3,
                }],
                collider_groups: Vec::new(),
                center_node: Some(0),
            }],
        };

        let mut runtime = SpringBoneRuntime::new(&system);
        // Frame 1: initialize
        runtime.step(
            &system,
            &nodes,
            &topo_order,
            Quat::IDENTITY,
            &local_trans,
            &mut local_rots,
            &mut world,
            1.0 / 60.0,
        );

        // Frame 2: instantaneously translate center_node by (5.0, 0.0, 0.0)
        local_trans[0] = Vec3::new(5.0, 1.5, 0.0);
        evaluate_world_matrices(
            &nodes,
            &topo_order,
            Mat4::IDENTITY,
            &local_trans,
            &local_rots,
            &mut world,
        );
        runtime.step(
            &system,
            &nodes,
            &topo_order,
            Quat::IDENTITY,
            &local_trans,
            &mut local_rots,
            &mut world,
            1.0 / 60.0,
        );

        let tip_pos = world[2].w_axis.truncate();
        assert!(
            (tip_pos - Vec3::new(5.0, 1.2, 0.0)).length() < 1e-4,
            "tip should move cleanly with center_node without lagging behind: got {tip_pos:?}"
        );
    }

    #[test]
    fn extreme_dt_and_degenerate_capsule_stay_finite() {
        let nodes = vec![
            make_node(None, vec![1], Vec3::ZERO),
            make_node(Some(0), vec![2], Vec3::new(0.0, 1.0, 0.0)),
            make_node(Some(1), vec![], Vec3::new(0.0, -0.2, 0.0)),
        ];
        let (topo_order, local_trans, mut local_rots, mut world) = init_pose_arrays(&nodes);

        // Degenerate capsule where offset == tail and coincident with rest tail
        let system = SpringBoneSystem {
            colliders: vec![SpringCollider {
                node_index: 0,
                shape: SpringColliderShape::Capsule {
                    offset: Vec3::new(0.0, 0.8, 0.0),
                    tail: Vec3::new(0.0, 0.8, 0.0),
                    radius: 0.15,
                },
            }],
            collider_groups: vec![SpringColliderGroup { colliders: vec![0] }],
            chains: vec![SpringChain {
                joints: vec![SpringJoint {
                    node_index: 1,
                    hit_radius: 0.05,
                    stiffness: 1.0,
                    drag: 0.4,
                    gravity_power: 1.0,
                    gravity_dir: Vec3::Y, // Opposite to bone_axis (180 deg)
                    bone_axis: Vec3::NEG_Y,
                    bone_length: 0.2,
                }],
                collider_groups: vec![0],
                center_node: None,
            }],
        };

        let mut runtime = SpringBoneRuntime::new(&system);
        for dt in [1.0 / 60.0, -1.0, 0.0, 100.0, f32::NAN, f32::INFINITY, 0.05] {
            runtime.step(
                &system,
                &nodes,
                &topo_order,
                Quat::IDENTITY,
                &local_trans,
                &mut local_rots,
                &mut world,
                dt,
            );
            for m in &world {
                assert!(m.is_finite());
            }
            for q in &local_rots {
                assert!(q.is_finite());
            }
        }
    }
}
