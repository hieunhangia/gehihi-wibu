use std::collections::{HashMap, HashSet};

use glam::{EulerRot, Quat, Vec3};

use crate::formats::pmx::compiler::{MMD_TO_METERS, convert_pmx_pos};
use crate::formats::pmx::parser::{
    PmxBoneTail, PmxDocument, PmxPhysicsMode, PmxRigidBody, PmxRigidBodyShape,
};
use crate::humanoid::HumanoidBone;
use crate::model::AvatarNode;
use crate::spring::{
    SpringBoneSystem, SpringChain, SpringCollider, SpringColliderGroup, SpringColliderShape,
    SpringJoint, compute_bone_axis_length,
};

const MAX_SPRING_CHAIN_DEPTH: usize = 32;

/// Converts PMX left-handed Euler angles `(rx, ry, rz)` into a right-handed
/// canonical quaternion under `(x, y, z) -> (x, y, -z)`.
pub fn pmx_euler_to_rh_quat(rot: [f32; 3]) -> Quat {
    let rx = if rot[0].is_finite() { rot[0] } else { 0.0 };
    let ry = if rot[1].is_finite() { rot[1] } else { 0.0 };
    let rz = if rot[2].is_finite() { rot[2] } else { 0.0 };
    let q = Quat::from_euler(EulerRot::YXZ, -ry, -rx, rz);
    if q.is_finite() && q.length_squared() > 1e-8 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

#[inline]
fn finite_abs(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v.abs() } else { fallback }
}

fn convert_static_collider_shape(rb: &PmxRigidBody, offset: Vec3) -> SpringColliderShape {
    let s = rb.shape_size;
    let rb_rot = pmx_euler_to_rh_quat(rb.rotation);

    match rb.shape {
        PmxRigidBodyShape::Sphere => {
            let radius = (finite_abs(s[0], 0.5) * MMD_TO_METERS).clamp(0.005, 0.5);
            SpringColliderShape::Sphere { offset, radius }
        }
        PmxRigidBodyShape::Capsule => {
            let radius = (finite_abs(s[0], 0.5) * MMD_TO_METERS).clamp(0.005, 0.5);
            let half_h = (finite_abs(s[1], 0.0) * 0.5 * MMD_TO_METERS).clamp(0.0, 1.0);
            let axis = rb_rot * Vec3::Y;
            SpringColliderShape::Capsule {
                offset: offset - axis * half_h,
                tail: offset + axis * half_h,
                radius,
            }
        }
        PmxRigidBodyShape::Box => {
            let hx = finite_abs(s[0], 0.5) * MMD_TO_METERS;
            let hy = finite_abs(s[1], 0.5) * MMD_TO_METERS;
            let hz = finite_abs(s[2], 0.5) * MMD_TO_METERS;

            let (max_ext, local_axis, other_a, other_b) = if hx >= hy && hx >= hz {
                (hx, Vec3::X, hy, hz)
            } else if hy >= hx && hy >= hz {
                (hy, Vec3::Y, hx, hz)
            } else {
                (hz, Vec3::Z, hx, hy)
            };

            let min_other = other_a.min(other_b);
            if max_ext > 1.25 * min_other && max_ext > 1e-4 {
                let radius = ((other_a + other_b) * 0.5).clamp(0.005, 0.5);
                let half_h = (max_ext - radius).clamp(0.0, 1.0);
                let axis = rb_rot * local_axis;
                SpringColliderShape::Capsule {
                    offset: offset - axis * half_h,
                    tail: offset + axis * half_h,
                    radius,
                }
            } else {
                let radius = ((hx + hy + hz) / 3.0).clamp(0.005, 0.5);
                SpringColliderShape::Sphere { offset, radius }
            }
        }
    }
}

fn resolve_spring_bone_axis_length(
    doc: &PmxDocument,
    nodes: &[AvatarNode],
    world_rest_positions: &[Vec3],
    idx: usize,
) -> (Vec3, f32) {
    let has_valid_child = nodes[idx].children.first().is_some_and(|&child_idx| {
        nodes.get(child_idx).is_some_and(|child| {
            child.translation.is_finite() && child.translation.length() > 1e-4
        })
    });
    if has_valid_child {
        return compute_bone_axis_length(nodes, idx);
    }

    if let Some(bone) = doc.bones.get(idx) {
        match bone.tail {
            PmxBoneTail::Offset(off) => {
                let v = convert_pmx_pos(off);
                let len = v.length();
                if v.is_finite() && len > 1e-4 {
                    return (v / len, len);
                }
            }
            PmxBoneTail::Bone(Some(t)) if t < world_rest_positions.len() && t != idx => {
                let v = world_rest_positions[t] - world_rest_positions[idx];
                let len = v.length();
                if v.is_finite() && len > 1e-4 {
                    return (v / len, len);
                }
            }
            PmxBoneTail::Bone(None) | PmxBoneTail::Bone(Some(_)) => {}
        }
    }

    (Vec3::NEG_Y, 0.07)
}

/// Converts PMX static and dynamic rigid bodies into a [`SpringBoneSystem`]
/// compatible with the Verlet solver in [`crate::spring::SpringBoneRuntime`].
pub fn build_pmx_spring_system(
    doc: &PmxDocument,
    nodes: &[AvatarNode],
    world_rest_positions: &[Vec3],
    humanoid: &HashMap<HumanoidBone, usize>,
) -> SpringBoneSystem {
    let mut system = SpringBoneSystem {
        colliders: Vec::new(),
        collider_groups: vec![SpringColliderGroup::default(); 16],
        chains: Vec::new(),
    };

    // 1. Colliders from static rigid bodies
    for rb in &doc.rigid_bodies {
        if rb.physics_mode != PmxPhysicsMode::Static {
            continue;
        }
        let Some(bone_idx) = rb.bone_index else {
            continue;
        };
        if bone_idx >= nodes.len()
            || bone_idx >= world_rest_positions.len()
            || (rb.group_id as usize) >= 16
        {
            continue;
        }

        let rb_pos = convert_pmx_pos(rb.position);
        let raw_offset = rb_pos - world_rest_positions[bone_idx];
        let offset = if raw_offset.is_finite() {
            raw_offset
        } else {
            Vec3::ZERO
        };

        let col_idx = system.colliders.len();
        system.colliders.push(SpringCollider {
            node_index: bone_idx,
            shape: convert_static_collider_shape(rb, offset),
        });
        system.collider_groups[rb.group_id as usize]
            .colliders
            .push(col_idx);
    }

    // 2. Dynamic rigid bodies mapped to non-humanoid bones
    let humanoid_nodes: HashSet<usize> = humanoid.values().copied().collect();
    let mut bone_to_rb: HashMap<usize, &PmxRigidBody> = HashMap::new();
    for rb in &doc.rigid_bodies {
        if !matches!(
            rb.physics_mode,
            PmxPhysicsMode::Dynamic | PmxPhysicsMode::DynamicWithBonePosition
        ) {
            continue;
        }
        let Some(idx) = rb.bone_index else {
            continue;
        };
        if idx < nodes.len() && !humanoid_nodes.contains(&idx) {
            bone_to_rb.entry(idx).or_insert(rb);
        }
    }

    let mut dynamic_bones: Vec<usize> = bone_to_rb.keys().copied().collect();
    dynamic_bones.sort_unstable();

    let center_node = humanoid.get(&HumanoidBone::Hips).copied();
    let mut visited: HashSet<usize> = HashSet::new();

    for root in dynamic_bones {
        let is_root = nodes[root]
            .parent
            .is_none_or(|p| !bone_to_rb.contains_key(&p));
        if !is_root {
            continue;
        }

        let mut chain_joints = Vec::new();
        let mut stack = vec![(root, 0usize)];
        while let Some((idx, depth)) = stack.pop() {
            if depth > MAX_SPRING_CHAIN_DEPTH || !visited.insert(idx) {
                continue;
            }
            let Some(&rb) = bone_to_rb.get(&idx) else {
                continue;
            };

            let (bone_axis, bone_length) =
                resolve_spring_bone_axis_length(doc, nodes, world_rest_positions, idx);
            let hit_radius = (finite_abs(rb.shape_size[0], 0.25) * MMD_TO_METERS).clamp(0.005, 0.08);
            let drag = if rb.angular_damping.is_finite() {
                rb.angular_damping.clamp(0.30, 0.90)
            } else {
                0.55
            };
            let stiffness = if rb.angular_damping.is_finite() && rb.angular_damping > 0.7 {
                1.2 + ((rb.angular_damping - 0.7) / 0.3).clamp(0.0, 1.0) * 0.8
            } else {
                1.2
            };

            chain_joints.push(SpringJoint {
                node_index: idx,
                hit_radius,
                stiffness,
                drag,
                gravity_power: 0.45,
                gravity_dir: Vec3::NEG_Y,
                bone_axis,
                bone_length,
            });

            for &child in nodes[idx].children.iter().rev() {
                if child < nodes.len() && bone_to_rb.contains_key(&child) {
                    stack.push((child, depth + 1));
                }
            }
        }

        if !chain_joints.is_empty() {
            let root_rb = bone_to_rb[&root];
            let mut collider_groups = Vec::new();
            for (g, group) in system.collider_groups.iter().enumerate().take(16) {
                if (root_rb.collision_mask & (1u16 << g)) != 0 && !group.colliders.is_empty() {
                    collider_groups.push(g);
                }
            }
            system.chains.push(SpringChain {
                joints: chain_joints,
                collider_groups,
                center_node,
            });
        }
    }

    system
}

#[cfg(test)]
mod tests {
    use glam::Mat3;

    use super::*;

    #[test]
    fn pmx_euler_to_rh_quat_matches_z_mirrored_lh_rotations_and_sanitizes_bad_inputs() {
        // Explicit left-handed rotation matrices in MMD coordinates (left-hand thumb along +axis):
        //   R_lh_x(a): +Y -> (0, cos a, sin a),  +Z -> (0, -sin a, cos a)
        //   R_lh_y(a): +X -> (cos a, 0, -sin a), +Z -> (sin a, 0, cos a)
        //   R_lh_z(a): +X -> (cos a, sin a, 0),  +Y -> (-sin a, cos a, 0)
        // Conjugated by S = diag(1, 1, -1): S * R_lh * S.
        let s = Mat3::from_diagonal(Vec3::new(1.0, 1.0, -1.0));
        let lh_rx = Mat3::from_rotation_x;
        let lh_ry = Mat3::from_rotation_y;
        let lh_rz = Mat3::from_rotation_z;

        // rx = -0.5 tilts +Y forward to (0, cos(0.5), +sin(0.5)) in RH
        let qx = pmx_euler_to_rh_quat([-0.5, 0.0, 0.0]);
        let vy = qx * Vec3::Y;
        assert!((vy - Vec3::new(0.0, 0.5_f32.cos(), 0.5_f32.sin())).length() < 1e-6);
        assert!((Mat3::from_quat(qx) * Vec3::Y - (s * lh_rx(-0.5) * s * Vec3::Y)).length() < 1e-6);

        // ry = +0.5 rotates forward (0, 0, +1) in RH to (-sin(0.5), 0, cos(0.5))
        let qy = pmx_euler_to_rh_quat([0.0, 0.5, 0.0]);
        let vz = qy * Vec3::Z;
        assert!((vz - Vec3::new(-0.5_f32.sin(), 0.0, 0.5_f32.cos())).length() < 1e-6);
        assert!((Mat3::from_quat(qy) * Vec3::Z - (s * lh_ry(0.5) * s * Vec3::Z)).length() < 1e-6);

        // rz = +0.5 rotates +Y to (-sin(0.5), cos(0.5), 0) in RH
        let qz = pmx_euler_to_rh_quat([0.0, 0.0, 0.5]);
        let vy_z = qz * Vec3::Y;
        assert!((vy_z - Vec3::new(-0.5_f32.sin(), 0.5_f32.cos(), 0.0)).length() < 1e-6);
        assert!((Mat3::from_quat(qz) * Vec3::Y - (s * lh_rz(0.5) * s * Vec3::Y)).length() < 1e-6);

        // Combined YXZ rotation matches conjugated LH matrix S * (R_lh_y * R_lh_x * R_lh_z) * S
        let q_combo = pmx_euler_to_rh_quat([-0.3, 0.4, 0.25]);
        let expected_mat = s * lh_ry(0.4) * lh_rx(-0.3) * lh_rz(0.25) * s;
        let actual_mat = Mat3::from_quat(q_combo);
        for col in [Vec3::X, Vec3::Y, Vec3::Z] {
            assert!((actual_mat * col - expected_mat * col).length() < 1e-5);
        }

        // Non-finite inputs sanitize cleanly to Quat::IDENTITY
        assert_eq!(
            pmx_euler_to_rh_quat([f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
            Quat::IDENTITY
        );
    }
}
