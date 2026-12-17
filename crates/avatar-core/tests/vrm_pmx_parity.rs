use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use avatar_core::formats::pmx::{
    PmxBone, PmxBoneFlags, PmxBoneInherit, PmxBoneTail, PmxDocument, PmxEnvBlendMode,
    PmxGroupMorphOffset, PmxHeader, PmxMaterial, PmxMaterialFlags, PmxModelInfo, PmxMorph,
    PmxMorphKind, PmxPhysicsMode, PmxRigidBody, PmxRigidBodyShape, PmxSkinWeight,
    PmxTextEncoding, PmxToonRef, PmxVertex, PmxVertexMorphOffset, convert_pmx_pos,
};
use avatar_core::{
    AvatarFormat, AvatarLoaderRegistry, AvatarModel, AvatarPose, AvatarRig, EmotionWeights,
    ExpressionKey, HumanoidBone, VrmVersion, VrmaLibrary, evaluate_skinned_vertices_reference,
    VowelWeights,
};
use glam::{Mat4, Quat, Vec3};
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::Value;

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
            "avatar_core_parity_{prefix}_{}_{}",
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

fn build_synthetic_vrm_glb(version: VrmVersion) -> Vec<u8> {
    // 18 nodes:
    //  0: Root, 1: Hips, 2: Spine, 3: Chest, 4: Neck, 5: Head,
    //  6: LeftEye, 7: RightEye,
    //  8: LeftUpperArm, 9: LeftLowerArm, 10: LeftHand,
    // 11: RightUpperArm, 12: RightLowerArm, 13: RightHand,
    // 14: Hair1, 15: Hair2, 16: HairTip, 17: MeshNode
    let mut bin = Vec::<u8>::new();

    let mut png_bytes = Vec::new();
    {
        let img = RgbaImage::from_pixel(1, 1, Rgba([255, 255, 255, 255]));
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();
    }
    let img_offset = bin.len();
    bin.extend_from_slice(&png_bytes);
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let img_len = png_bytes.len();

    let positions: [[f32; 3]; 3] = [[0.0, 1.4, 0.0], [0.2, 1.4, 0.0], [0.0, 1.6, 0.0]];
    let pos_offset = bin.len();
    for p in positions {
        for f in p {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }

    let normals: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
    let norm_offset = bin.len();
    for n in normals {
        for f in n {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }

    let uvs: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let uv_offset = bin.len();
    for uv in uvs {
        for f in uv {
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

    let morph_aa: [[f32; 3]; 3] = [[0.0, 0.1, 0.0]; 3];
    let morph_aa_offset = bin.len();
    for p in morph_aa {
        for f in p {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }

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
                "meta": { "title": "ParityVrm0" },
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
                        { "bone": "leftLowerArm", "node": 9 },
                        { "bone": "leftHand", "node": 10 },
                        { "bone": "rightUpperArm", "node": 11 },
                        { "bone": "rightLowerArm", "node": 12 },
                        { "bone": "rightHand", "node": 13 }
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
                            "binds": [{ "mesh": 0, "index": 1, "weight": 100.0 }]
                        }
                    ]
                },
                "secondaryAnimation": {
                    "colliderGroups": [{
                        "node": 5,
                        "colliders": [{ "offset": { "x": 0.0, "y": 0.0, "z": 0.0 }, "radius": 0.12 }]
                    }],
                    "boneGroups": [{
                        "stiffiness": 1.2,
                        "dragForce": 0.4,
                        "gravityPower": 0.2,
                        "gravityDir": { "x": 0.0, "y": -1.0, "z": 0.0 },
                        "hitRadius": 0.02,
                        "bones": [14, 15],
                        "colliderGroups": [0]
                    }]
                }
            }
        }),
        VrmVersion::Vrm1 => serde_json::json!({
            "VRMC_vrm": {
                "specVersion": "1.0",
                "meta": { "name": "ParityVrm1" },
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
                        "leftLowerArm": { "node": 9 },
                        "leftHand": { "node": 10 },
                        "rightUpperArm": { "node": 11 },
                        "rightLowerArm": { "node": 12 },
                        "rightHand": { "node": 13 }
                    }
                },
                "expressions": {
                    "preset": {
                        "aa": { "morphTargetBinds": [{ "node": 17, "index": 0, "weight": 1.0 }] },
                        "happy": { "morphTargetBinds": [{ "node": 17, "index": 1, "weight": 1.0 }] }
                    }
                }
            },
            "VRMC_springBone": {
                "specVersion": "1.0",
                "colliders": [{
                    "node": 5,
                    "shape": { "sphere": { "offset": [0.0, 0.0, 0.0], "radius": 0.12 } }
                }],
                "colliderGroups": [{ "colliders": [0] }],
                "springs": [{
                    "joints": [
                        { "node": 14, "hitRadius": 0.02, "stiffness": 1.2, "dragForce": 0.4, "gravityPower": 0.2, "gravityDir": [0.0, -1.0, 0.0] },
                        { "node": 15, "hitRadius": 0.02, "stiffness": 1.2, "dragForce": 0.4, "gravityPower": 0.2, "gravityDir": [0.0, -1.0, 0.0] },
                        { "node": 16, "hitRadius": 0.02, "stiffness": 1.2, "dragForce": 0.4, "gravityPower": 0.2, "gravityDir": [0.0, -1.0, 0.0] }
                    ],
                    "colliderGroups": [0]
                }]
            }
        }),
    };

    let sign = if version == VrmVersion::Vrm0 { -1.0 } else { 1.0 };
    let json_doc = serde_json::json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": if version == VrmVersion::Vrm0 {
            vec!["VRM"]
        } else {
            vec!["VRMC_vrm", "VRMC_springBone"]
        },
        "extensions": vrm_ext,
        "scene": 0,
        "scenes": [{ "nodes": [0, 17] }],
        "nodes": [
            { "children": [1] },
            { "translation": [0.0, 0.85, 0.0], "children": [2] },
            { "translation": [0.0, 0.15, 0.0], "children": [3] },
            { "translation": [0.0, 0.20, 0.0], "children": [4, 8, 11] },
            { "translation": [0.0, 0.12, 0.0], "children": [5] },
            { "translation": [0.0, 0.10, 0.0], "children": [6, 7, 14] },
            { "translation": [0.03 * sign, 0.05, 0.05 * sign] },
            { "translation": [-0.03 * sign, 0.05, 0.05 * sign] },
            { "translation": [0.15 * sign, 0.0, 0.0], "children": [9] },
            { "translation": [0.20 * sign, 0.0, 0.0], "children": [10] },
            { "translation": [0.20 * sign, 0.0, 0.0] },
            { "translation": [-0.15 * sign, 0.0, 0.0], "children": [12] },
            { "translation": [-0.20 * sign, 0.0, 0.0], "children": [13] },
            { "translation": [-0.20 * sign, 0.0, 0.0] },
            { "translation": [0.0, 0.05, -0.05 * sign], "children": [15] },
            { "translation": [0.0, -0.15, 0.0], "children": [16] },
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

    pack_glb(&json_doc, &bin)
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

fn make_pmx_bone(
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

fn build_synthetic_pmx_document() -> PmxDocument {
    let f_rot = PmxBoneFlags(0x0002 | 0x0008 | 0x0010);
    let f_append = PmxBoneFlags(0x0002 | 0x0008 | 0x0010 | 0x0100);
    let bones = vec![
        make_pmx_bone("腰", "waist", [0.0, 10.0, 0.0], None, f_rot, PmxBoneTail::Offset([0.0, 1.0, 0.0]), None),
        make_pmx_bone("上半身", "upper body", [0.0, 11.0, 0.0], Some(0), f_rot, PmxBoneTail::Offset([0.0, 2.0, 0.0]), None),
        make_pmx_bone("首", "neck", [0.0, 16.0, 0.0], Some(1), f_rot, PmxBoneTail::Offset([0.0, 1.5, 0.0]), None),
        make_pmx_bone("頭", "head", [0.0, 17.5, 0.0], Some(2), f_rot, PmxBoneTail::Offset([0.0, 2.0, 0.0]), None),
        make_pmx_bone("左目", "eye_L", [0.4, 18.5, -0.8], Some(3), f_rot, PmxBoneTail::Offset([0.0, 0.0, -0.5]), None),
        make_pmx_bone("右目", "eye_R", [-0.4, 18.5, -0.8], Some(3), f_rot, PmxBoneTail::Offset([0.0, 0.0, -0.5]), None),
        make_pmx_bone("左腕", "arm_L", [1.5, 16.0, 0.0], Some(1), f_rot, PmxBoneTail::Offset([2.0, -2.0, 0.0]), None),
        make_pmx_bone(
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
        make_pmx_bone("左ひじ", "elbow_L", [3.5, 14.0, 0.0], Some(6), f_rot, PmxBoneTail::Offset([2.0, -2.0, 0.0]), None),
        make_pmx_bone("左手首", "wrist_L", [5.5, 12.0, 0.0], Some(8), f_rot, PmxBoneTail::Offset([0.5, -0.5, 0.0]), None),
        make_pmx_bone("右腕", "arm_R", [-1.5, 16.0, 0.0], Some(1), f_rot, PmxBoneTail::Offset([-2.0, -2.0, 0.0]), None),
        make_pmx_bone("右ひじ", "elbow_R", [-3.5, 14.0, 0.0], Some(10), f_rot, PmxBoneTail::Offset([-2.0, -2.0, 0.0]), None),
        make_pmx_bone("右手首", "wrist_R", [-5.5, 12.0, 0.0], Some(11), f_rot, PmxBoneTail::Offset([-0.5, -0.5, 0.0]), None),
        make_pmx_bone("左足", "leg_L", [1.0, 9.5, 0.0], Some(0), f_rot, PmxBoneTail::Offset([0.0, -8.5, 0.0]), None),
        make_pmx_bone("左足首", "ankle_L", [1.0, 1.0, 0.0], Some(13), f_rot, PmxBoneTail::Offset([0.0, -1.0, -1.0]), None),
        make_pmx_bone("髪1", "hair1", [0.0, 18.5, 1.0], Some(3), f_rot, PmxBoneTail::Offset([0.0, -2.0, 0.0]), None),
        make_pmx_bone("髪2", "hair2", [0.0, 16.5, 1.0], Some(15), f_rot, PmxBoneTail::Offset([0.0, -2.0, 0.0]), None),
    ];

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
        toon: PmxToonRef::Texture(Some(1)),
        memo: String::new(),
        index_count: 6,
    }];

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
            collision_mask: 0x0001,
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
            name_local: "テストミク".to_string(),
            name_universal: "ParityPmx".to_string(),
            comment_local: String::new(),
            comment_universal: String::new(),
        },
        vertices,
        indices,
        textures: vec![r"Tex\Face.PNG".to_string(), "tex/toon.tga".to_string()],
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
            _ => unreachable!("unused morph kind"),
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

fn build_vrma_glb(clip_name: &str, tracks: &[(&str, &[f32], &[Quat])]) -> Vec<u8> {
    let mut bin = Vec::new();
    let mut buffer_views = Vec::new();
    let mut accessors = Vec::new();
    let mut nodes = Vec::new();
    let mut samplers = Vec::new();
    let mut channels = Vec::new();
    let mut human_bones = serde_json::Map::new();

    for (node_idx, &(vrm1_bone, times, quats)) in tracks.iter().enumerate() {
        let t_off = bin.len();
        for &t in times {
            bin.extend_from_slice(&t.to_le_bytes());
        }
        let t_len = bin.len() - t_off;

        let q_off = bin.len();
        for q in quats {
            bin.extend_from_slice(&q.x.to_le_bytes());
            bin.extend_from_slice(&q.y.to_le_bytes());
            bin.extend_from_slice(&q.z.to_le_bytes());
            bin.extend_from_slice(&q.w.to_le_bytes());
        }
        let q_len = bin.len() - q_off;

        let t_bv = buffer_views.len();
        buffer_views.push(serde_json::json!({
            "buffer": 0,
            "byteOffset": t_off,
            "byteLength": t_len
        }));
        let q_bv = buffer_views.len();
        buffer_views.push(serde_json::json!({
            "buffer": 0,
            "byteOffset": q_off,
            "byteLength": q_len
        }));

        let t_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": t_bv,
            "componentType": 5126,
            "count": times.len(),
            "type": "SCALAR"
        }));
        let q_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": q_bv,
            "componentType": 5126,
            "count": quats.len(),
            "type": "VEC4"
        }));

        let sampler_idx = samplers.len();
        samplers.push(serde_json::json!({
            "input": t_acc,
            "output": q_acc,
            "interpolation": "LINEAR"
        }));
        channels.push(serde_json::json!({
            "sampler": sampler_idx,
            "target": { "node": node_idx, "path": "rotation" }
        }));

        nodes.push(serde_json::json!({}));
        human_bones.insert(vrm1_bone.to_string(), serde_json::json!({ "node": node_idx }));
    }

    let json_doc = serde_json::json!({
        "asset": { "version": "2.0" },
        "extensionsUsed": ["VRMC_vrm_animation"],
        "extensions": {
            "VRMC_vrm_animation": {
                "specVersion": "1.0",
                "humanoid": { "humanBones": human_bones }
            }
        },
        "nodes": nodes,
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": buffer_views,
        "accessors": accessors,
        "animations": [{
            "name": clip_name,
            "samplers": samplers,
            "channels": channels
        }]
    });

    pack_glb(&json_doc, &bin)
}

fn write_parity_assets(root: &std::path::Path) -> (PathBuf, PathBuf, PathBuf, Arc<VrmaLibrary>) {
    let vrm0_path = root.join("parity_vrm0.vrm");
    fs::write(&vrm0_path, build_synthetic_vrm_glb(VrmVersion::Vrm0)).unwrap();

    let vrm1_path = root.join("parity_vrm1.vrm");
    fs::write(&vrm1_path, build_synthetic_vrm_glb(VrmVersion::Vrm1)).unwrap();

    let pmx_dir = root.join("pmx_model");
    let tex_dir = pmx_dir.join("tex");
    fs::create_dir_all(&tex_dir).unwrap();

    let face_img = RgbaImage::from_fn(2, 2, |_, _| Rgba([245, 210, 195, 255]));
    face_img
        .write_to(&mut fs::File::create(tex_dir.join("face.png")).unwrap(), ImageFormat::Png)
        .unwrap();

    let toon_img = RgbaImage::from_fn(2, 2, |_, y| {
        if y == 0 {
            Rgba([255, 255, 255, 255])
        } else {
            Rgba([180, 175, 195, 255])
        }
    });
    toon_img
        .write_to(&mut fs::File::create(tex_dir.join("toon.tga")).unwrap(), ImageFormat::Tga)
        .unwrap();

    let pmx_path = pmx_dir.join("miku.pmx");
    fs::write(&pmx_path, serialize_pmx(&build_synthetic_pmx_document())).unwrap();

    let anim_dir = root.join("animations");
    fs::create_dir_all(&anim_dir).unwrap();

    let l_upper_idle = Quat::from_rotation_z(-1.41);
    let l_lower_idle = Quat::from_rotation_y(-0.36);
    let r_upper_idle = Quat::from_rotation_z(1.41);
    let r_lower_idle = Quat::from_rotation_y(0.42);
    let idle_vrma = build_vrma_glb(
        "idle",
        &[
            ("leftUpperArm", &[0.0, 1.0], &[l_upper_idle, l_upper_idle]),
            ("leftLowerArm", &[0.0, 1.0], &[l_lower_idle, l_lower_idle]),
            ("rightUpperArm", &[0.0, 1.0], &[r_upper_idle, r_upper_idle]),
            ("rightLowerArm", &[0.0, 1.0], &[r_lower_idle, r_lower_idle]),
        ],
    );
    fs::write(anim_dir.join("idle.vrma"), idle_vrma).unwrap();

    let r_upper_wave = Quat::from_rotation_z(-0.5);
    let r_lower_neg = Quat::from_rotation_z(-0.9);
    let r_lower_pos = Quat::from_rotation_z(-2.1);
    let wave_vrma = build_vrma_glb(
        "wave",
        &[
            (
                "rightUpperArm",
                &[0.0, 0.5, 1.0, 1.5],
                &[r_upper_wave, r_upper_wave, r_upper_wave, r_upper_wave],
            ),
            (
                "rightLowerArm",
                &[0.0, 0.5, 1.0, 1.5],
                &[r_lower_neg, r_lower_neg, r_lower_pos, r_lower_neg],
            ),
        ],
    );
    fs::write(anim_dir.join("wave.vrma"), wave_vrma).unwrap();

    let vrma_lib = Arc::new(VrmaLibrary::load_from_dir(&anim_dir));
    assert!(vrma_lib.has_required_idle());
    assert!(vrma_lib.contains("wave"));

    (vrm0_path, vrm1_path, pmx_path, vrma_lib)
}

fn node_world_from_snapshot(
    model: &AvatarModel,
    snapshot: &avatar_core::FrameSnapshot,
    node_idx: usize,
) -> Mat4 {
    let offset = model.gpu_mesh.node_matrix_offset as usize;
    Mat4::from_cols_array_2d(&snapshot.skin_matrices[offset + node_idx])
}

fn assert_all_finite(model: &AvatarModel, snapshot: &avatar_core::FrameSnapshot, label: &str) {
    for (i, mat) in snapshot.skin_matrices.iter().enumerate() {
        for col in mat {
            assert!(
                col.iter().all(|f| f.is_finite()),
                "{label}: non-finite skin matrix at index {i}"
            );
        }
    }
    for (i, v) in evaluate_skinned_vertices_reference(model, snapshot)
        .iter()
        .enumerate()
    {
        assert!(
            v.position.iter().all(|f| f.is_finite()) && v.normal.iter().all(|f| f.is_finite()),
            "{label}: non-finite skinned vertex at index {i}"
        );
    }
}

#[test]
fn vrm_and_pmx_share_identical_vrma_idle_and_wave_retargeting_and_gaze_signs() {
    let tmp = TempDirGuard::new("retarg_gaze");
    let (vrm0_path, vrm1_path, pmx_path, vrma_lib) = write_parity_assets(&tmp.path);

    let registry = AvatarLoaderRegistry::with_default_loaders();
    let vrm0 = registry.load_from_path(&vrm0_path).unwrap();
    let vrm1 = registry.load_from_path(&vrm1_path).unwrap();
    let pmx = registry.load_from_path(&pmx_path).unwrap();

    assert_eq!(vrm0.format, AvatarFormat::Vrm0);
    assert_eq!(vrm1.format, AvatarFormat::Vrm1);
    assert_eq!(pmx.format, AvatarFormat::Pmx);
    assert_eq!(pmx.textures.len(), 2, "expected PNG and TGA external textures");
    assert_eq!(pmx.materials[0].texture_index, Some(0));
    assert_eq!(pmx.materials[0].toon_texture_index, Some(1));
    assert!(pmx.has_append_bones);
    assert!(!pmx.spring_system.is_empty());

    let aspect = 260.0 / 320.0;
    for (label, model) in [("vrm0", &vrm0), ("vrm1", &vrm1), ("pmx", &pmx)] {
        let mut rig = AvatarRig::new(model);
        rig.set_vrma_library(Arc::clone(&vrma_lib));
        assert!(rig.has_required_idle_vrma());

        // 1. Idle VRMA retargeting: both arms hang downward, left on +X, right on -X
        let idle_snap = rig.evaluate(model, &AvatarPose::default(), 1.0 / 60.0, aspect);
        let l_upper = model.humanoid[&HumanoidBone::LeftUpperArm];
        let l_lower = model.humanoid[&HumanoidBone::LeftLowerArm];
        let r_upper = model.humanoid[&HumanoidBone::RightUpperArm];
        let r_lower = model.humanoid[&HumanoidBone::RightLowerArm];
        let r_hand = model.humanoid[&HumanoidBone::RightHand];

        let l_arm_dir = (node_world_from_snapshot(model, idle_snap, l_lower).w_axis.truncate()
            - node_world_from_snapshot(model, idle_snap, l_upper).w_axis.truncate())
        .normalize();
        let r_arm_dir = (node_world_from_snapshot(model, idle_snap, r_lower).w_axis.truncate()
            - node_world_from_snapshot(model, idle_snap, r_upper).w_axis.truncate())
        .normalize();
        assert!(
            l_arm_dir.y < -0.7 && l_arm_dir.x > 0.0,
            "{label} idle left upper arm should point down & +X, got {l_arm_dir:?}"
        );
        assert!(
            r_arm_dir.y < -0.7 && r_arm_dir.x < 0.0,
            "{label} idle right upper arm should point down & -X, got {r_arm_dir:?}"
        );

        // 2. Wave VRMA retargeting: right upper arm raises and right forearm oscillates horizontally
        assert!(rig.play_vrma_clip("wave", true));
        for _ in 0..30 {
            rig.evaluate(model, &AvatarPose::default(), 1.0 / 60.0, aspect);
        }
        let wave_snap_a = rig.evaluate(model, &AvatarPose::default(), 1.0 / 60.0, aspect);
        let r_upper_dir_wave = (node_world_from_snapshot(model, wave_snap_a, r_lower)
            .w_axis
            .truncate()
            - node_world_from_snapshot(model, wave_snap_a, r_upper)
                .w_axis
                .truncate())
        .normalize();
        assert!(
            r_upper_dir_wave.y > 0.15 && r_upper_dir_wave.x < -0.35,
            "{label} wave right upper arm should raise (y>0.15, x<-0.35), got {r_upper_dir_wave:?}"
        );
        let forearm_x_a = (node_world_from_snapshot(model, wave_snap_a, r_hand)
            .w_axis
            .truncate()
            - node_world_from_snapshot(model, wave_snap_a, r_lower)
                .w_axis
                .truncate())
        .normalize()
        .x;

        for _ in 0..30 {
            rig.evaluate(model, &AvatarPose::default(), 1.0 / 60.0, aspect);
        }
        let wave_snap_b = rig.evaluate(model, &AvatarPose::default(), 1.0 / 60.0, aspect);
        let forearm_x_b = (node_world_from_snapshot(model, wave_snap_b, r_hand)
            .w_axis
            .truncate()
            - node_world_from_snapshot(model, wave_snap_b, r_lower)
                .w_axis
                .truncate())
        .normalize()
        .x;
        assert!(
            (forearm_x_b - forearm_x_a).abs() > 0.20,
            "{label} wave forearm should oscillate horizontally, got x_a={forearm_x_a}, x_b={forearm_x_b}"
        );

        // 3. Reactive gaze tracking parity (+X viewer-right, +Y up, +Z forward; eye leads head)
        let gaze_pose = AvatarPose {
            head_yaw: 0.25,
            head_pitch: 0.20,
            eye_x: 0.8,
            eye_y: 0.6,
            ..Default::default()
        };
        let gaze_snap = rig.evaluate(model, &gaze_pose, 1.0 / 60.0, aspect);
        let head = model.humanoid[&HumanoidBone::Head];
        let left_eye = model.humanoid[&HumanoidBone::LeftEye];
        let local_forward = match model.format {
            AvatarFormat::Vrm0 => -Vec3::Z,
            AvatarFormat::Vrm1 | AvatarFormat::Pmx => Vec3::Z,
        };
        let head_fwd = node_world_from_snapshot(model, gaze_snap, head)
            .transform_vector3(local_forward)
            .normalize();
        let eye_fwd = node_world_from_snapshot(model, gaze_snap, left_eye)
            .transform_vector3(local_forward)
            .normalize();
        assert!(
            head_fwd.x > 0.1 && head_fwd.y > 0.1 && head_fwd.z > 0.5,
            "{label} head forward should point +X/+Y/+Z, got {head_fwd:?}"
        );
        assert!(
            eye_fwd.x > head_fwd.x && eye_fwd.y > head_fwd.y,
            "{label} eye forward should lead head toward +X/+Y, got eye={eye_fwd:?}, head={head_fwd:?}"
        );

        // 4. Extreme dt stability (SpringBone + pose evaluation stay 100% finite)
        for dt in [0.0, -1.0, 100.0, f32::NAN, f32::INFINITY, 1.0 / 60.0] {
            let snap = rig.evaluate(model, &gaze_pose, dt, aspect);
            assert_all_finite(model, snap, label);
        }
    }
}

#[test]
fn pmx_lipsync_emotion_and_zero_alloc_steady_state() {
    let tmp = TempDirGuard::new("pmx_morph_zero_alloc");
    let (_, _, pmx_path, _) = write_parity_assets(&tmp.path);

    let pmx = AvatarLoaderRegistry::with_default_loaders()
        .load_from_path(&pmx_path)
        .unwrap();
    assert!(pmx.expressions.contains_key(&ExpressionKey::Aa));
    assert!(pmx.expressions.contains_key(&ExpressionKey::Happy));

    let mut rig = AvatarRig::new(&pmx);
    let aspect = 260.0 / 320.0;
    let rest_pose = AvatarPose::default();

    let rest_snap = rig.evaluate(&pmx, &rest_pose, 1.0 / 60.0, aspect);
    let skin_ptr = rest_snap.skin_matrices.as_ptr();
    let patch_ptr = rest_snap.morph_patches[0].vertices.as_ptr();
    let rest_verts = evaluate_skinned_vertices_reference(&pmx, rest_snap);

    // Unchanged rest frame keeps pointers stable and morph_revision == 0
    let rest_snap2 = rig.evaluate(&pmx, &rest_pose, 1.0 / 60.0, aspect);
    assert_eq!(rest_snap2.morph_revision, 0);
    assert_eq!(rest_snap2.skin_matrices.as_ptr(), skin_ptr);
    assert_eq!(rest_snap2.morph_patches[0].vertices.as_ptr(), patch_ptr);

    // Drive lip-sync Aa + emotion Happy simultaneously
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
    let active_snap = rig.evaluate(&pmx, &active_pose, 1.0 / 60.0, aspect);
    let active_rev = active_snap.morph_revision;
    assert!(active_rev > 0);
    assert_eq!(active_snap.skin_matrices.as_ptr(), skin_ptr);
    assert_eq!(active_snap.morph_patches[0].vertices.as_ptr(), patch_ptr);

    let active_verts = evaluate_skinned_vertices_reference(&pmx, active_snap);
    let v0_delta =
        Vec3::from_array(active_verts[0].position) - Vec3::from_array(rest_verts[0].position);
    let expected_aa = convert_pmx_pos([0.0, -0.5, -0.25]);
    assert!(
        (v0_delta - expected_aa).length() < 1e-4,
        "PMX Aa morph mismatch: got {v0_delta:?}, expected {expected_aa:?}"
    );
    let v2_delta =
        Vec3::from_array(active_verts[2].position) - Vec3::from_array(rest_verts[2].position);
    let expected_happy = convert_pmx_pos([0.25, 0.5, 0.0]);
    assert!(
        (v2_delta - expected_happy).length() < 1e-4,
        "PMX Happy group morph mismatch: got {v2_delta:?}, expected {expected_happy:?}"
    );

    // Repeated identical pose does not re-dirty morphs or reallocate
    let active_snap2 = rig.evaluate(&pmx, &active_pose, 1.0 / 60.0, aspect);
    assert_eq!(active_snap2.morph_revision, active_rev);
    assert_eq!(active_snap2.skin_matrices.as_ptr(), skin_ptr);
    assert_eq!(active_snap2.morph_patches[0].vertices.as_ptr(), patch_ptr);

    // Reset back to rest pose
    let reset_snap = rig.evaluate(&pmx, &rest_pose, 1.0 / 60.0, aspect);
    assert!(reset_snap.morph_revision > active_rev);
    assert_eq!(reset_snap.skin_matrices.as_ptr(), skin_ptr);
    assert_eq!(reset_snap.morph_patches[0].vertices.as_ptr(), patch_ptr);
    let reset_verts = evaluate_skinned_vertices_reference(&pmx, reset_snap);
    for (idx, (r, base)) in reset_verts.iter().zip(rest_verts.iter()).enumerate() {
        let diff = (Vec3::from_array(r.position) - Vec3::from_array(base.position)).length();
        assert!(
            diff < 1e-5,
            "PMX vertex {idx} failed to reset to rest pose: diff={diff}"
        );
    }
}

#[test]
fn single_rig_hot_swaps_between_vrm_and_pmx_cleanly() {
    let tmp = TempDirGuard::new("hot_swap");
    let (_, vrm1_path, pmx_path, vrma_lib) = write_parity_assets(&tmp.path);

    let registry = AvatarLoaderRegistry::with_default_loaders();
    let vrm = registry.load_from_path(&vrm1_path).unwrap();
    let pmx = registry.load_from_path(&pmx_path).unwrap();
    assert_eq!(
        vrm.spring_system.joint_count(),
        pmx.spring_system.joint_count(),
        "parity models should share spring joint count to exercise SpringBoneRuntime reset"
    );

    let mut rig = AvatarRig::new(&vrm);
    rig.set_vrma_library(Arc::clone(&vrma_lib));
    let aspect = 260.0 / 320.0;

    let aa_pose = AvatarPose {
        vowels: VowelWeights {
            aa: 1.0,
            ..Default::default()
        },
        head_yaw: 0.2,
        ..Default::default()
    };

    // 1. Evaluate VRM with active morphs + SpringBone steps
    let mut vrm_rev = 0;
    for _ in 0..5 {
        let snap = rig.evaluate(&vrm, &aa_pose, 1.0 / 60.0, aspect);
        assert_eq!(snap.model_id, vrm.id);
        vrm_rev = snap.morph_revision;
        assert_all_finite(&vrm, snap, "vrm_before_swap");
    }
    assert!(vrm_rev > 0);

    // 2. Hot-swap to PMX with the EXACT SAME aa_pose: morph_revision must update cleanly
    let pmx_rest_snap = {
        let mut ref_rig = AvatarRig::new(&pmx);
        evaluate_skinned_vertices_reference(
            &pmx,
            ref_rig.evaluate(&pmx, &AvatarPose::default(), 1.0 / 60.0, aspect),
        )
    };
    let pmx_snap = rig.evaluate(&pmx, &aa_pose, 1.0 / 60.0, aspect);
    assert_eq!(pmx_snap.model_id, pmx.id);
    assert!(
        pmx_snap.morph_revision > 0,
        "switching models with identical active morph input must update PMX morph patch"
    );
    assert_all_finite(&pmx, pmx_snap, "pmx_first_swap_frame");
    let pmx_verts = evaluate_skinned_vertices_reference(&pmx, pmx_snap);
    let v0_delta =
        Vec3::from_array(pmx_verts[0].position) - Vec3::from_array(pmx_rest_snap[0].position);
    assert!(
        v0_delta.length() > 0.01,
        "PMX vertex 0 should deform under Aa after hot-swap, got {v0_delta:?}"
    );
    for _ in 0..5 {
        let snap = rig.evaluate(&pmx, &aa_pose, 1.0 / 60.0, aspect);
        assert_eq!(snap.model_id, pmx.id);
        assert_all_finite(&pmx, snap, "pmx_after_swap");
    }

    // 3. Hot-swap back to VRM with identical aa_pose
    let vrm_snap_back = rig.evaluate(&vrm, &aa_pose, 1.0 / 60.0, aspect);
    assert_eq!(vrm_snap_back.model_id, vrm.id);
    assert!(
        vrm_snap_back.morph_revision > 0,
        "switching back to VRM with active morph input must update VRM morph patch"
    );
    assert_all_finite(&vrm, vrm_snap_back, "vrm_after_swap_back");
}
