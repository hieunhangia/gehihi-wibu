use std::collections::HashSet;

use glam::Vec3;
use serde_json::Value;

use crate::formats::vrm::{VrmVersion, root_facing_rotation};
use crate::model::AvatarNode;
use crate::spring::{
    SpringBoneSystem, SpringChain, SpringCollider, SpringColliderGroup, SpringColliderShape,
    SpringJoint, compute_bone_axis_length,
};

pub(crate) fn parse_vrm_spring_system(
    extensions: &serde_json::Map<String, Value>,
    version: VrmVersion,
    nodes: &[AvatarNode],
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
    nodes: &[AvatarNode],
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
    nodes: &[AvatarNode],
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
    nodes: &[AvatarNode],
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_node(parent: Option<usize>, children: Vec<usize>, translation: Vec3) -> AvatarNode {
        AvatarNode {
            parent,
            children,
            translation,
            ..Default::default()
        }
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

        let sys = parse_vrm_spring_system(&ext_json, VrmVersion::Vrm0, &nodes);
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

        let sys = parse_vrm_spring_system(&ext_json, VrmVersion::Vrm1, &nodes);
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
}
