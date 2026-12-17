use anyhow::{Context, Result, bail};

const MAX_PREALLOC: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmxTextEncoding {
    Utf16Le,
    Utf8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PmxHeader {
    pub version: f32,
    pub encoding: PmxTextEncoding,
    pub additional_vec4_count: u8,
    pub vertex_index_size: u8,
    pub texture_index_size: u8,
    pub material_index_size: u8,
    pub bone_index_size: u8,
    pub morph_index_size: u8,
    pub rigid_body_index_size: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PmxModelInfo {
    pub name_local: String,
    pub name_universal: String,
    pub comment_local: String,
    pub comment_universal: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PmxSkinWeight {
    Bdef1 {
        bone: Option<usize>,
    },
    Bdef2 {
        bones: [Option<usize>; 2],
        weight0: f32,
    },
    Bdef4 {
        bones: [Option<usize>; 4],
        weights: [f32; 4],
    },
    Sdef {
        bones: [Option<usize>; 2],
        weight0: f32,
        c: [f32; 3],
        r0: [f32; 3],
        r1: [f32; 3],
    },
    Qdef {
        bones: [Option<usize>; 4],
        weights: [f32; 4],
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PmxVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub skin: PmxSkinWeight,
    pub edge_scale: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmxEnvBlendMode {
    Disabled,
    Multiply,
    Additive,
    SubTexture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmxToonRef {
    Texture(Option<usize>),
    Shared(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PmxMaterialFlags(pub u8);

impl PmxMaterialFlags {
    pub fn double_sided(self) -> bool {
        (self.0 & 0x01) != 0
    }

    pub fn draw_edge(self) -> bool {
        (self.0 & 0x10) != 0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PmxMaterial {
    pub name_local: String,
    pub name_universal: String,
    pub diffuse: [f32; 4],
    pub specular: [f32; 3],
    pub specular_strength: f32,
    pub ambient: [f32; 3],
    pub flags: PmxMaterialFlags,
    pub edge_color: [f32; 4],
    pub edge_scale: f32,
    pub texture_index: Option<usize>,
    pub env_texture_index: Option<usize>,
    pub env_blend_mode: PmxEnvBlendMode,
    pub toon: PmxToonRef,
    pub memo: String,
    pub index_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PmxBoneTail {
    Offset([f32; 3]),
    Bone(Option<usize>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PmxBoneInherit {
    pub parent_index: Option<usize>,
    pub weight: f32,
    pub inherit_rotation: bool,
    pub inherit_translation: bool,
    pub is_local: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PmxIkLink {
    pub bone_index: Option<usize>,
    pub angle_limit: Option<([f32; 3], [f32; 3])>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PmxIkData {
    pub target_index: Option<usize>,
    pub loop_count: u32,
    pub limit_radian: f32,
    pub links: Vec<PmxIkLink>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PmxBoneFlags(pub u16);

impl PmxBoneFlags {
    pub fn indexed_tail(self) -> bool {
        (self.0 & 0x0001) != 0
    }

    pub fn rotatable(self) -> bool {
        (self.0 & 0x0002) != 0
    }

    pub fn translatable(self) -> bool {
        (self.0 & 0x0004) != 0
    }

    pub fn visible(self) -> bool {
        (self.0 & 0x0008) != 0
    }

    pub fn enabled(self) -> bool {
        (self.0 & 0x0010) != 0
    }

    pub fn ik(self) -> bool {
        (self.0 & 0x0020) != 0
    }

    pub fn local_inherit(self) -> bool {
        (self.0 & 0x0080) != 0
    }

    pub fn inherit_rotation(self) -> bool {
        (self.0 & 0x0100) != 0
    }

    pub fn inherit_translation(self) -> bool {
        (self.0 & 0x0200) != 0
    }

    pub fn fixed_axis(self) -> bool {
        (self.0 & 0x0400) != 0
    }

    pub fn local_axes(self) -> bool {
        (self.0 & 0x0800) != 0
    }

    pub fn physics_after_deform(self) -> bool {
        (self.0 & 0x1000) != 0
    }

    pub fn external_parent(self) -> bool {
        (self.0 & 0x2000) != 0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PmxBone {
    pub name_local: String,
    pub name_universal: String,
    pub position: [f32; 3],
    pub parent_index: Option<usize>,
    pub layer: i32,
    pub flags: PmxBoneFlags,
    pub tail: PmxBoneTail,
    pub inherit: Option<PmxBoneInherit>,
    pub fixed_axis: Option<[f32; 3]>,
    pub local_axes: Option<([f32; 3], [f32; 3])>,
    pub external_parent_key: Option<i32>,
    pub ik: Option<PmxIkData>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PmxGroupMorphOffset {
    pub morph_index: Option<usize>,
    pub weight: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PmxVertexMorphOffset {
    pub vertex_index: u32,
    pub translation: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub enum PmxMorphKind {
    Group(Vec<PmxGroupMorphOffset>),
    Vertex(Vec<PmxVertexMorphOffset>),
    Flip(Vec<PmxGroupMorphOffset>),
    Bone { count: usize },
    Uv { channel: u8, count: usize },
    Material { count: usize },
    Impulse { count: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PmxMorph {
    pub name_local: String,
    pub name_universal: String,
    pub panel: u8,
    pub kind: PmxMorphKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmxRigidBodyShape {
    Sphere,
    Box,
    Capsule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmxPhysicsMode {
    Static,
    Dynamic,
    DynamicWithBonePosition,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PmxRigidBody {
    pub name_local: String,
    pub name_universal: String,
    pub bone_index: Option<usize>,
    pub group_id: u8,
    pub collision_mask: u16,
    pub shape: PmxRigidBodyShape,
    pub shape_size: [f32; 3],
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub mass: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub repulsion: f32,
    pub friction: f32,
    pub physics_mode: PmxPhysicsMode,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PmxJoint {
    pub name_local: String,
    pub name_universal: String,
    pub joint_type: u8,
    pub rigid_body_a: Option<usize>,
    pub rigid_body_b: Option<usize>,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub pos_limit_min: [f32; 3],
    pub pos_limit_max: [f32; 3],
    pub rot_limit_min: [f32; 3],
    pub rot_limit_max: [f32; 3],
    pub spring_pos: [f32; 3],
    pub spring_rot: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct PmxDocument {
    pub header: PmxHeader,
    pub info: PmxModelInfo,
    pub vertices: Vec<PmxVertex>,
    pub indices: Vec<u32>,
    pub textures: Vec<String>,
    pub materials: Vec<PmxMaterial>,
    pub bones: Vec<PmxBone>,
    pub morphs: Vec<PmxMorph>,
    pub rigid_bodies: Vec<PmxRigidBody>,
    pub joints: Vec<PmxJoint>,
}

struct PmxReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> PmxReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| anyhow::anyhow!("PMX read offset overflow"))?;
        if end > self.bytes.len() {
            bail!(
                "unexpected EOF in PMX stream at offset {} (need {len} bytes, {} remaining)",
                self.offset,
                self.remaining()
            );
        }
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn skip(&mut self, len: usize) -> Result<()> {
        self.read_bytes(len).map(|_| ())
    }

    fn skip_checked(&mut self, count: usize, stride: usize) -> Result<()> {
        let total = count
            .checked_mul(stride)
            .ok_or_else(|| anyhow::anyhow!("PMX section byte size overflow"))?;
        self.skip(total)
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_i8(&mut self) -> Result<i8> {
        Ok(self.read_bytes(1)?[0] as i8)
    }

    fn read_u16(&mut self) -> Result<u16> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_i16(&mut self) -> Result<i16> {
        let b = self.read_bytes(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    fn read_i32(&mut self) -> Result<i32> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_f32(&mut self) -> Result<f32> {
        let b = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_vec2(&mut self) -> Result<[f32; 2]> {
        Ok([self.read_f32()?, self.read_f32()?])
    }

    fn read_vec3(&mut self) -> Result<[f32; 3]> {
        Ok([self.read_f32()?, self.read_f32()?, self.read_f32()?])
    }

    fn read_vec4(&mut self) -> Result<[f32; 4]> {
        Ok([
            self.read_f32()?,
            self.read_f32()?,
            self.read_f32()?,
            self.read_f32()?,
        ])
    }

    fn read_count(&mut self, label: &str) -> Result<usize> {
        let count = self
            .read_i32()
            .with_context(|| format!("failed to read PMX {label} count"))?;
        if count < 0 {
            bail!("negative PMX {label} count: {count}");
        }
        Ok(count as usize)
    }

    fn read_text(&mut self, encoding: PmxTextEncoding) -> Result<String> {
        let byte_len = self.read_i32().context("failed to read PMX text length")?;
        if byte_len < 0 {
            bail!("negative PMX text byte length: {byte_len}");
        }
        let len = byte_len as usize;
        if len > self.remaining() {
            bail!(
                "PMX text byte length {len} exceeds remaining {} bytes",
                self.remaining()
            );
        }
        let raw = self.read_bytes(len)?;
        let decoded = match encoding {
            PmxTextEncoding::Utf16Le => {
                if !len.is_multiple_of(2) {
                    bail!("PMX UTF-16LE text buffer has odd byte length: {len}");
                }
                let (chunks, _) = raw.as_chunks::<2>();
                let code_units: Vec<u16> = chunks
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair))
                    .collect();
                String::from_utf16_lossy(&code_units)
            }
            PmxTextEncoding::Utf8 => String::from_utf8_lossy(raw).into_owned(),
        };
        Ok(decoded.trim_end_matches('\0').to_string())
    }

    fn read_vertex_index(&mut self, size: u8) -> Result<u32> {
        match size {
            1 => Ok(self.read_u8()? as u32),
            2 => Ok(self.read_u16()? as u32),
            4 => {
                let v = self.read_i32()?;
                if v < 0 {
                    bail!("negative PMX vertex index {v}");
                }
                Ok(v as u32)
            }
            _ => bail!("invalid PMX vertex index size: {size}"),
        }
    }

    fn read_signed_index(&mut self, size: u8) -> Result<Option<usize>> {
        let v = match size {
            1 => self.read_i8()? as i32,
            2 => self.read_i16()? as i32,
            4 => self.read_i32()?,
            _ => bail!("invalid PMX index size: {size}"),
        };
        Ok(if v < 0 { None } else { Some(v as usize) })
    }
}

pub fn parse_pmx(bytes: &[u8]) -> Result<PmxDocument> {
    let mut r = PmxReader::new(bytes);

    let header = parse_header(&mut r)?;
    let info = parse_model_info(&mut r, header.encoding)?;
    let vertices = parse_vertices(&mut r, &header)?;
    let indices = parse_indices(&mut r, header.vertex_index_size)?;
    let textures = parse_textures(&mut r, header.encoding)?;
    let materials = parse_materials(&mut r, &header)?;
    let bones = parse_bones(&mut r, &header)?;
    let morphs = parse_morphs(&mut r, &header)?;
    skip_display_frames(&mut r, &header)?;
    let rigid_bodies = parse_rigid_bodies(&mut r, &header)?;
    let joints = parse_joints(&mut r, &header)?;

    Ok(PmxDocument {
        header,
        info,
        vertices,
        indices,
        textures,
        materials,
        bones,
        morphs,
        rigid_bodies,
        joints,
    })
}

fn validate_index_size(size: u8, name: &str) -> Result<u8> {
    match size {
        1 | 2 | 4 => Ok(size),
        _ => bail!("invalid PMX {name} index size: {size} (expected 1, 2, or 4)"),
    }
}

fn parse_header(r: &mut PmxReader<'_>) -> Result<PmxHeader> {
    let magic = r.read_bytes(4).context("missing PMX magic header")?;
    if magic != b"PMX " {
        bail!("Invalid PMX magic header");
    }

    let version = r.read_f32().context("missing PMX version")?;
    if !((version - 2.0).abs() <= 0.01 || (version - 2.1).abs() <= 0.01) {
        bail!("Unsupported PMX version: {version}");
    }

    let globals_count = r.read_u8().context("missing PMX globals count")?;
    if globals_count < 8 {
        bail!("invalid PMX globals count: {globals_count} (expected >= 8)");
    }

    let globals = r.read_bytes(8).context("truncated PMX globals")?;
    if globals_count > 8 {
        r.skip((globals_count - 8) as usize)
            .context("truncated PMX trailing globals")?;
    }

    let encoding = match globals[0] {
        0 => PmxTextEncoding::Utf16Le,
        1 => PmxTextEncoding::Utf8,
        other => bail!("invalid PMX text encoding: {other}"),
    };

    let additional_vec4_count = globals[1];
    if additional_vec4_count > 4 {
        bail!("invalid PMX additional vec4 count: {additional_vec4_count} (expected 0..=4)");
    }

    Ok(PmxHeader {
        version,
        encoding,
        additional_vec4_count,
        vertex_index_size: validate_index_size(globals[2], "vertex")?,
        texture_index_size: validate_index_size(globals[3], "texture")?,
        material_index_size: validate_index_size(globals[4], "material")?,
        bone_index_size: validate_index_size(globals[5], "bone")?,
        morph_index_size: validate_index_size(globals[6], "morph")?,
        rigid_body_index_size: validate_index_size(globals[7], "rigid body")?,
    })
}

fn parse_model_info(r: &mut PmxReader<'_>, encoding: PmxTextEncoding) -> Result<PmxModelInfo> {
    Ok(PmxModelInfo {
        name_local: r.read_text(encoding)?,
        name_universal: r.read_text(encoding)?,
        comment_local: r.read_text(encoding)?,
        comment_universal: r.read_text(encoding)?,
    })
}

fn parse_vertices(r: &mut PmxReader<'_>, header: &PmxHeader) -> Result<Vec<PmxVertex>> {
    let count = r.read_count("vertex")?;
    let mut vertices = Vec::with_capacity(count.min(MAX_PREALLOC));
    let extra_uv_bytes = (header.additional_vec4_count as usize) * 16;

    for idx in 0..count {
        let position = r.read_vec3()?;
        let normal = r.read_vec3()?;
        let uv = r.read_vec2()?;
        if extra_uv_bytes > 0 {
            r.skip(extra_uv_bytes)?;
        }

        let weight_type = r.read_u8()?;
        let skin = match weight_type {
            0 => PmxSkinWeight::Bdef1 {
                bone: r.read_signed_index(header.bone_index_size)?,
            },
            1 => PmxSkinWeight::Bdef2 {
                bones: [
                    r.read_signed_index(header.bone_index_size)?,
                    r.read_signed_index(header.bone_index_size)?,
                ],
                weight0: r.read_f32()?,
            },
            2 => PmxSkinWeight::Bdef4 {
                bones: [
                    r.read_signed_index(header.bone_index_size)?,
                    r.read_signed_index(header.bone_index_size)?,
                    r.read_signed_index(header.bone_index_size)?,
                    r.read_signed_index(header.bone_index_size)?,
                ],
                weights: [
                    r.read_f32()?,
                    r.read_f32()?,
                    r.read_f32()?,
                    r.read_f32()?,
                ],
            },
            3 => PmxSkinWeight::Sdef {
                bones: [
                    r.read_signed_index(header.bone_index_size)?,
                    r.read_signed_index(header.bone_index_size)?,
                ],
                weight0: r.read_f32()?,
                c: r.read_vec3()?,
                r0: r.read_vec3()?,
                r1: r.read_vec3()?,
            },
            4 => PmxSkinWeight::Qdef {
                bones: [
                    r.read_signed_index(header.bone_index_size)?,
                    r.read_signed_index(header.bone_index_size)?,
                    r.read_signed_index(header.bone_index_size)?,
                    r.read_signed_index(header.bone_index_size)?,
                ],
                weights: [
                    r.read_f32()?,
                    r.read_f32()?,
                    r.read_f32()?,
                    r.read_f32()?,
                ],
            },
            other => bail!("unsupported PMX vertex weight type {other} at vertex {idx}"),
        };

        let edge_scale = r.read_f32()?;
        vertices.push(PmxVertex {
            position,
            normal,
            uv,
            skin,
            edge_scale,
        });
    }

    Ok(vertices)
}

fn parse_indices(r: &mut PmxReader<'_>, vertex_index_size: u8) -> Result<Vec<u32>> {
    let count = r.read_count("surface index")?;
    if !count.is_multiple_of(3) {
        bail!("PMX surface index count {count} is not a multiple of 3");
    }
    let mut indices = Vec::with_capacity(count.min(MAX_PREALLOC));
    for _ in 0..count {
        indices.push(r.read_vertex_index(vertex_index_size)?);
    }
    Ok(indices)
}

fn parse_textures(r: &mut PmxReader<'_>, encoding: PmxTextEncoding) -> Result<Vec<String>> {
    let count = r.read_count("texture")?;
    let mut textures = Vec::with_capacity(count.min(MAX_PREALLOC));
    for _ in 0..count {
        textures.push(r.read_text(encoding)?);
    }
    Ok(textures)
}

fn parse_materials(r: &mut PmxReader<'_>, header: &PmxHeader) -> Result<Vec<PmxMaterial>> {
    let count = r.read_count("material")?;
    let mut materials = Vec::with_capacity(count.min(MAX_PREALLOC));

    for idx in 0..count {
        let name_local = r.read_text(header.encoding)?;
        let name_universal = r.read_text(header.encoding)?;
        let diffuse = r.read_vec4()?;
        let specular = r.read_vec3()?;
        let specular_strength = r.read_f32()?;
        let ambient = r.read_vec3()?;
        let flags = PmxMaterialFlags(r.read_u8()?);
        let edge_color = r.read_vec4()?;
        let edge_scale = r.read_f32()?;
        let texture_index = r.read_signed_index(header.texture_index_size)?;
        let env_texture_index = r.read_signed_index(header.texture_index_size)?;
        let env_blend_mode = match r.read_u8()? {
            0 => PmxEnvBlendMode::Disabled,
            1 => PmxEnvBlendMode::Multiply,
            2 => PmxEnvBlendMode::Additive,
            3 => PmxEnvBlendMode::SubTexture,
            other => bail!("invalid PMX material env blend mode {other} at material {idx}"),
        };
        let toon = match r.read_u8()? {
            0 => PmxToonRef::Texture(r.read_signed_index(header.texture_index_size)?),
            1 => PmxToonRef::Shared(r.read_u8()?),
            other => bail!("invalid PMX material toon flag {other} at material {idx}"),
        };
        let memo = r.read_text(header.encoding)?;
        let raw_index_count = r.read_i32()?;
        if raw_index_count < 0 || !(raw_index_count as usize).is_multiple_of(3) {
            bail!("invalid PMX material index count {raw_index_count} at material {idx}");
        }

        materials.push(PmxMaterial {
            name_local,
            name_universal,
            diffuse,
            specular,
            specular_strength,
            ambient,
            flags,
            edge_color,
            edge_scale,
            texture_index,
            env_texture_index,
            env_blend_mode,
            toon,
            memo,
            index_count: raw_index_count as u32,
        });
    }

    Ok(materials)
}

fn parse_bones(r: &mut PmxReader<'_>, header: &PmxHeader) -> Result<Vec<PmxBone>> {
    let count = r.read_count("bone")?;
    let mut bones = Vec::with_capacity(count.min(MAX_PREALLOC));

    for _ in 0..count {
        let name_local = r.read_text(header.encoding)?;
        let name_universal = r.read_text(header.encoding)?;
        let position = r.read_vec3()?;
        let parent_index = r.read_signed_index(header.bone_index_size)?;
        let layer = r.read_i32()?;
        let flags = PmxBoneFlags(r.read_u16()?);

        let tail = if flags.indexed_tail() {
            PmxBoneTail::Bone(r.read_signed_index(header.bone_index_size)?)
        } else {
            PmxBoneTail::Offset(r.read_vec3()?)
        };

        let inherit = if flags.inherit_rotation() || flags.inherit_translation() {
            Some(PmxBoneInherit {
                parent_index: r.read_signed_index(header.bone_index_size)?,
                weight: r.read_f32()?,
                inherit_rotation: flags.inherit_rotation(),
                inherit_translation: flags.inherit_translation(),
                is_local: flags.local_inherit(),
            })
        } else {
            None
        };

        let fixed_axis = if flags.fixed_axis() {
            Some(r.read_vec3()?)
        } else {
            None
        };

        let local_axes = if flags.local_axes() {
            Some((r.read_vec3()?, r.read_vec3()?))
        } else {
            None
        };

        let external_parent_key = if flags.external_parent() {
            Some(r.read_i32()?)
        } else {
            None
        };

        let ik = if flags.ik() {
            let target_index = r.read_signed_index(header.bone_index_size)?;
            let loop_count = r.read_i32()?.max(0) as u32;
            let limit_radian = r.read_f32()?;
            let link_count = r.read_count("IK link")?;
            let mut links = Vec::with_capacity(link_count.min(MAX_PREALLOC));
            for _ in 0..link_count {
                let bone_index = r.read_signed_index(header.bone_index_size)?;
                let has_limits = r.read_u8()?;
                let angle_limit = if has_limits != 0 {
                    Some((r.read_vec3()?, r.read_vec3()?))
                } else {
                    None
                };
                links.push(PmxIkLink {
                    bone_index,
                    angle_limit,
                });
            }
            Some(PmxIkData {
                target_index,
                loop_count,
                limit_radian,
                links,
            })
        } else {
            None
        };

        bones.push(PmxBone {
            name_local,
            name_universal,
            position,
            parent_index,
            layer,
            flags,
            tail,
            inherit,
            fixed_axis,
            local_axes,
            external_parent_key,
            ik,
        });
    }

    Ok(bones)
}

fn parse_group_morph_offsets(
    r: &mut PmxReader<'_>,
    morph_index_size: u8,
    offset_count: usize,
) -> Result<Vec<PmxGroupMorphOffset>> {
    let mut offsets = Vec::with_capacity(offset_count.min(MAX_PREALLOC));
    for _ in 0..offset_count {
        offsets.push(PmxGroupMorphOffset {
            morph_index: r.read_signed_index(morph_index_size)?,
            weight: r.read_f32()?,
        });
    }
    Ok(offsets)
}

fn parse_morphs(r: &mut PmxReader<'_>, header: &PmxHeader) -> Result<Vec<PmxMorph>> {
    let count = r.read_count("morph")?;
    let mut morphs = Vec::with_capacity(count.min(MAX_PREALLOC));

    for idx in 0..count {
        let name_local = r.read_text(header.encoding)?;
        let name_universal = r.read_text(header.encoding)?;
        let panel = r.read_u8()?;
        let morph_type = r.read_u8()?;
        let offset_count = r.read_count("morph offset")?;

        let kind = match morph_type {
            0 => PmxMorphKind::Group(parse_group_morph_offsets(
                r,
                header.morph_index_size,
                offset_count,
            )?),
            1 => {
                let mut offsets = Vec::with_capacity(offset_count.min(MAX_PREALLOC));
                for _ in 0..offset_count {
                    offsets.push(PmxVertexMorphOffset {
                        vertex_index: r.read_vertex_index(header.vertex_index_size)?,
                        translation: r.read_vec3()?,
                    });
                }
                PmxMorphKind::Vertex(offsets)
            }
            2 => {
                r.skip_checked(offset_count, (header.bone_index_size as usize) + 28)?;
                PmxMorphKind::Bone {
                    count: offset_count,
                }
            }
            3..=7 => {
                r.skip_checked(offset_count, (header.vertex_index_size as usize) + 16)?;
                PmxMorphKind::Uv {
                    channel: morph_type - 3,
                    count: offset_count,
                }
            }
            8 => {
                r.skip_checked(offset_count, (header.material_index_size as usize) + 1 + 112)?;
                PmxMorphKind::Material {
                    count: offset_count,
                }
            }
            9 => PmxMorphKind::Flip(parse_group_morph_offsets(
                r,
                header.morph_index_size,
                offset_count,
            )?),
            10 => {
                r.skip_checked(offset_count, (header.rigid_body_index_size as usize) + 1 + 24)?;
                PmxMorphKind::Impulse {
                    count: offset_count,
                }
            }
            other => bail!("unsupported PMX morph type {other} at morph {idx}"),
        };

        morphs.push(PmxMorph {
            name_local,
            name_universal,
            panel,
            kind,
        });
    }

    Ok(morphs)
}

fn skip_display_frames(r: &mut PmxReader<'_>, header: &PmxHeader) -> Result<()> {
    if r.remaining() == 0 {
        return Ok(());
    }
    let count = r.read_count("display frame")?;
    for frame_idx in 0..count {
        let _ = r.read_text(header.encoding)?;
        let _ = r.read_text(header.encoding)?;
        let _special_flag = r.read_u8()?;
        let elem_count = r.read_count("display frame element")?;
        for _ in 0..elem_count {
            match r.read_u8()? {
                0 => r.skip(header.bone_index_size as usize)?,
                1 => r.skip(header.morph_index_size as usize)?,
                other => {
                    bail!("invalid PMX display frame element type {other} in frame {frame_idx}")
                }
            }
        }
    }
    Ok(())
}

fn parse_rigid_bodies(r: &mut PmxReader<'_>, header: &PmxHeader) -> Result<Vec<PmxRigidBody>> {
    if r.remaining() == 0 {
        return Ok(Vec::new());
    }
    let count = r.read_count("rigid body")?;
    let mut bodies = Vec::with_capacity(count.min(MAX_PREALLOC));

    for idx in 0..count {
        let name_local = r.read_text(header.encoding)?;
        let name_universal = r.read_text(header.encoding)?;
        let bone_index = r.read_signed_index(header.bone_index_size)?;
        let group_id = r.read_u8()?;
        let collision_mask = r.read_u16()?;
        let shape = match r.read_u8()? {
            0 => PmxRigidBodyShape::Sphere,
            1 => PmxRigidBodyShape::Box,
            2 => PmxRigidBodyShape::Capsule,
            other => bail!("invalid PMX rigid body shape {other} at body {idx}"),
        };
        let shape_size = r.read_vec3()?;
        let position = r.read_vec3()?;
        let rotation = r.read_vec3()?;
        let mass = r.read_f32()?;
        let linear_damping = r.read_f32()?;
        let angular_damping = r.read_f32()?;
        let repulsion = r.read_f32()?;
        let friction = r.read_f32()?;
        let physics_mode = match r.read_u8()? {
            0 => PmxPhysicsMode::Static,
            1 => PmxPhysicsMode::Dynamic,
            2 => PmxPhysicsMode::DynamicWithBonePosition,
            other => bail!("invalid PMX rigid body physics mode {other} at body {idx}"),
        };

        bodies.push(PmxRigidBody {
            name_local,
            name_universal,
            bone_index,
            group_id,
            collision_mask,
            shape,
            shape_size,
            position,
            rotation,
            mass,
            linear_damping,
            angular_damping,
            repulsion,
            friction,
            physics_mode,
        });
    }

    Ok(bodies)
}

fn parse_joints(r: &mut PmxReader<'_>, header: &PmxHeader) -> Result<Vec<PmxJoint>> {
    if r.remaining() == 0 {
        return Ok(Vec::new());
    }
    let count = r.read_count("joint")?;
    let mut joints = Vec::with_capacity(count.min(MAX_PREALLOC));

    for idx in 0..count {
        let name_local = r.read_text(header.encoding)?;
        let name_universal = r.read_text(header.encoding)?;
        let joint_type = r.read_u8()?;
        if joint_type > 5 {
            bail!("unsupported PMX joint type {joint_type} at joint {idx}");
        }
        let rigid_body_a = r.read_signed_index(header.rigid_body_index_size)?;
        let rigid_body_b = r.read_signed_index(header.rigid_body_index_size)?;
        let position = r.read_vec3()?;
        let rotation = r.read_vec3()?;
        let pos_limit_min = r.read_vec3()?;
        let pos_limit_max = r.read_vec3()?;
        let rot_limit_min = r.read_vec3()?;
        let rot_limit_max = r.read_vec3()?;
        let spring_pos = r.read_vec3()?;
        let spring_rot = r.read_vec3()?;

        joints.push(PmxJoint {
            name_local,
            name_universal,
            joint_type,
            rigid_body_a,
            rigid_body_b,
            position,
            rotation,
            pos_limit_min,
            pos_limit_max,
            rot_limit_min,
            rot_limit_max,
            spring_pos,
            spring_rot,
        });
    }

    Ok(joints)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct PmxBuilder {
        buf: Vec<u8>,
        encoding: PmxTextEncoding,
        vertex_index_size: u8,
        texture_index_size: u8,
        material_index_size: u8,
        bone_index_size: u8,
        morph_index_size: u8,
        rigid_body_index_size: u8,
    }

    impl PmxBuilder {
        #[allow(clippy::too_many_arguments)]
        fn new(
            version: f32,
            encoding: PmxTextEncoding,
            additional_vec4_count: u8,
            vertex_index_size: u8,
            texture_index_size: u8,
            material_index_size: u8,
            bone_index_size: u8,
            morph_index_size: u8,
            rigid_body_index_size: u8,
        ) -> Self {
            let mut b = Self {
                buf: Vec::new(),
                encoding,
                vertex_index_size,
                texture_index_size,
                material_index_size,
                bone_index_size,
                morph_index_size,
                rigid_body_index_size,
            };
            b.buf.extend_from_slice(b"PMX ");
            b.push_f32(version);
            b.push_u8(8);
            b.push_u8(match encoding {
                PmxTextEncoding::Utf16Le => 0,
                PmxTextEncoding::Utf8 => 1,
            });
            b.push_u8(additional_vec4_count);
            b.push_u8(vertex_index_size);
            b.push_u8(texture_index_size);
            b.push_u8(material_index_size);
            b.push_u8(bone_index_size);
            b.push_u8(morph_index_size);
            b.push_u8(rigid_body_index_size);
            b
        }

        fn push_u8(&mut self, v: u8) {
            self.buf.push(v);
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
            for x in v {
                self.push_f32(x);
            }
        }

        fn push_vec3(&mut self, v: [f32; 3]) {
            for x in v {
                self.push_f32(x);
            }
        }

        fn push_vec4(&mut self, v: [f32; 4]) {
            for x in v {
                self.push_f32(x);
            }
        }

        fn push_text(&mut self, s: &str) {
            match self.encoding {
                PmxTextEncoding::Utf16Le => {
                    let units: Vec<u16> = s.encode_utf16().collect();
                    self.push_i32((units.len() * 2) as i32);
                    for u in units {
                        self.push_u16(u);
                    }
                }
                PmxTextEncoding::Utf8 => {
                    let bytes = s.as_bytes();
                    self.push_i32(bytes.len() as i32);
                    self.buf.extend_from_slice(bytes);
                }
            }
        }

        fn push_vertex_idx(&mut self, v: u32) {
            match self.vertex_index_size {
                1 => self.push_u8(v as u8),
                2 => self.push_u16(v as u16),
                4 => self.push_i32(v as i32),
                _ => unreachable!(),
            }
        }

        fn push_signed_idx(&mut self, size: u8, v: Option<usize>) {
            let val = match v {
                Some(i) => i as i32,
                None => -1,
            };
            match size {
                1 => self.push_u8((val as i8) as u8),
                2 => self.buf.extend_from_slice(&(val as i16).to_le_bytes()),
                4 => self.push_i32(val),
                _ => unreachable!(),
            }
        }

        fn push_tex_idx(&mut self, v: Option<usize>) {
            self.push_signed_idx(self.texture_index_size, v);
        }

        fn push_mat_idx(&mut self, v: Option<usize>) {
            self.push_signed_idx(self.material_index_size, v);
        }

        fn push_bone_idx(&mut self, v: Option<usize>) {
            self.push_signed_idx(self.bone_index_size, v);
        }

        fn push_morph_idx(&mut self, v: Option<usize>) {
            self.push_signed_idx(self.morph_index_size, v);
        }

        fn push_rb_idx(&mut self, v: Option<usize>) {
            self.push_signed_idx(self.rigid_body_index_size, v);
        }
    }

    #[test]
    fn parse_pmx_20_utf16le_full_document() {
        // 1-byte bone/texture/material/morph/rb indices, 2-byte vertex indices, 1 additional vec4
        let mut b = PmxBuilder::new(2.0, PmxTextEncoding::Utf16Le, 1, 2, 1, 1, 1, 1, 1);

        // Model info
        b.push_text("ミク");
        b.push_text("Miku");
        b.push_text("テストモデル\0");
        b.push_text("Test comment");

        // Vertices (4 vertices covering BDEF1, BDEF2, BDEF4, SDEF)
        b.push_i32(4);
        // v0: BDEF1
        b.push_vec3([0.0, 1.0, 0.0]);
        b.push_vec3([0.0, 0.0, 1.0]);
        b.push_vec2([0.25, 0.75]);
        b.push_vec4([1.0, 2.0, 3.0, 4.0]); // additional vec4
        b.push_u8(0);
        b.push_bone_idx(Some(0));
        b.push_f32(1.0);

        // v1: BDEF2
        b.push_vec3([1.0, 0.0, 0.0]);
        b.push_vec3([0.0, 1.0, 0.0]);
        b.push_vec2([0.5, 0.5]);
        b.push_vec4([0.0; 4]);
        b.push_u8(1);
        b.push_bone_idx(Some(0));
        b.push_bone_idx(Some(1));
        b.push_f32(0.6);
        b.push_f32(0.8);

        // v2: BDEF4
        b.push_vec3([0.0, 0.0, 1.0]);
        b.push_vec3([1.0, 0.0, 0.0]);
        b.push_vec2([0.1, 0.9]);
        b.push_vec4([0.0; 4]);
        b.push_u8(2);
        b.push_bone_idx(Some(0));
        b.push_bone_idx(Some(1));
        b.push_bone_idx(Some(2));
        b.push_bone_idx(None);
        b.push_vec4([0.4, 0.3, 0.3, 0.0]);
        b.push_f32(1.5);

        // v3: SDEF
        b.push_vec3([-1.0, 2.0, 0.5]);
        b.push_vec3([0.0, 0.0, -1.0]);
        b.push_vec2([0.0, 1.0]);
        b.push_vec4([0.0; 4]);
        b.push_u8(3);
        b.push_bone_idx(Some(1));
        b.push_bone_idx(Some(2));
        b.push_f32(0.25);
        b.push_vec3([0.1, 0.2, 0.3]);
        b.push_vec3([0.4, 0.5, 0.6]);
        b.push_vec3([0.7, 0.8, 0.9]);
        b.push_f32(0.0);

        // Indices (6 indices = 2 triangles)
        b.push_i32(6);
        for idx in [0, 1, 2, 0, 2, 3] {
            b.push_vertex_idx(idx);
        }

        // Textures (2)
        b.push_i32(2);
        b.push_text("tex/body.png");
        b.push_text("tex/spa.spa");

        // Materials (2)
        b.push_i32(2);
        // mat 0: Shared toon, Multiply env, double_sided + draw_edge
        b.push_text("顔");
        b.push_text("Face");
        b.push_vec4([1.0, 0.9, 0.8, 1.0]);
        b.push_vec3([0.2, 0.2, 0.2]);
        b.push_f32(5.0);
        b.push_vec3([0.5, 0.5, 0.5]);
        b.push_u8(0x11);
        b.push_vec4([0.0, 0.0, 0.0, 1.0]);
        b.push_f32(1.0);
        b.push_tex_idx(Some(0));
        b.push_tex_idx(Some(1));
        b.push_u8(1); // Multiply
        b.push_u8(1); // Shared toon
        b.push_u8(3);
        b.push_text("face memo");
        b.push_i32(3);

        // mat 1: Texture toon, Additive env, no texture
        b.push_text("髪");
        b.push_text("Hair");
        b.push_vec4([0.1, 0.5, 0.6, 1.0]);
        b.push_vec3([0.4, 0.4, 0.4]);
        b.push_f32(10.0);
        b.push_vec3([0.2, 0.2, 0.2]);
        b.push_u8(0x00);
        b.push_vec4([0.1, 0.1, 0.1, 1.0]);
        b.push_f32(0.5);
        b.push_tex_idx(None);
        b.push_tex_idx(None);
        b.push_u8(2); // Additive
        b.push_u8(0); // Texture toon
        b.push_tex_idx(Some(0));
        b.push_text("");
        b.push_i32(3);

        // Bones (3)
        b.push_i32(3);
        // Bone 0: Upper body, Bone tail, FixedAxis, LocalAxes, ExternalParent
        b.push_text("上半身");
        b.push_text("UpperBody");
        b.push_vec3([0.0, 1.0, 0.0]);
        b.push_bone_idx(None);
        b.push_i32(0);
        b.push_u16(0x0001 | 0x0002 | 0x0008 | 0x0010 | 0x0400 | 0x0800 | 0x2000);
        b.push_bone_idx(Some(1)); // tail bone
        b.push_vec3([0.0, 1.0, 0.0]); // fixed axis
        b.push_vec3([1.0, 0.0, 0.0]); // local x
        b.push_vec3([0.0, 0.0, 1.0]); // local z
        b.push_i32(42); // external parent key

        // Bone 1: LeftArm, Offset tail, Inherit (rotation + local)
        b.push_text("左腕");
        b.push_text("LeftArm");
        b.push_vec3([0.2, 1.3, 0.0]);
        b.push_bone_idx(Some(0));
        b.push_i32(1);
        b.push_u16(0x0002 | 0x0004 | 0x0080 | 0x0100 | 0x1000);
        b.push_vec3([0.3, -0.2, 0.0]); // tail offset
        b.push_bone_idx(Some(0)); // inherit parent
        b.push_f32(0.75); // inherit weight

        // Bone 2: IK bone with 2 links (one with angle limit, one without)
        b.push_text("左足ＩＫ");
        b.push_text("LeftLegIK");
        b.push_vec3([0.1, 0.0, 0.0]);
        b.push_bone_idx(None);
        b.push_i32(2);
        b.push_u16(0x0001 | 0x0020);
        b.push_bone_idx(None); // tail bone none
        b.push_bone_idx(Some(1)); // ik target
        b.push_i32(40); // loop count
        b.push_f32(1.57); // limit radian
        b.push_i32(2); // link count
        b.push_bone_idx(Some(1));
        b.push_u8(1); // has limits
        b.push_vec3([-2.5, 0.0, 0.0]);
        b.push_vec3([-0.1, 0.0, 0.0]);
        b.push_bone_idx(Some(0));
        b.push_u8(0); // no limits

        // Morphs (5 mixed types: Vertex, Group, Bone, Uv, Material)
        b.push_i32(5);
        // Morph 0: Vertex ("あ")
        b.push_text("あ");
        b.push_text("A");
        b.push_u8(3);
        b.push_u8(1); // Vertex
        b.push_i32(2);
        b.push_vertex_idx(1);
        b.push_vec3([0.0, -0.05, 0.01]);
        b.push_vertex_idx(3);
        b.push_vec3([0.0, -0.03, 0.02]);

        // Morph 1: Group ("まばたき")
        b.push_text("まばたき");
        b.push_text("Blink");
        b.push_u8(2);
        b.push_u8(0); // Group
        b.push_i32(1);
        b.push_morph_idx(Some(0));
        b.push_f32(0.5);

        // Morph 2: Bone (2 offsets -> 2 * (1 + 28) = 58 bytes)
        b.push_text("ボーンモーフ");
        b.push_text("BoneMorph");
        b.push_u8(4);
        b.push_u8(2);
        b.push_i32(2);
        for _ in 0..2 {
            b.push_bone_idx(Some(0));
            b.push_vec3([0.1, 0.2, 0.3]);
            b.push_vec4([0.0, 0.0, 0.0, 1.0]);
        }

        // Morph 3: UV channel 1 (type 4) (1 offset -> 1 * (2 + 16) = 18 bytes)
        b.push_text("UV1");
        b.push_text("UV1");
        b.push_u8(4);
        b.push_u8(4);
        b.push_i32(1);
        b.push_vertex_idx(0);
        b.push_vec4([0.5, 0.0, 0.0, 0.0]);

        // Morph 4: Material (1 offset -> 1 * (1 + 1 + 112) = 114 bytes)
        b.push_text("材質モーフ");
        b.push_text("MatMorph");
        b.push_u8(4);
        b.push_u8(8);
        b.push_i32(1);
        b.push_mat_idx(Some(0));
        b.push_u8(1); // calc_mode
        for _ in 0..28 {
            b.push_f32(1.0); // 28 floats = 112 bytes
        }

        // Display Frames (2 frames)
        b.push_i32(2);
        b.push_text("Root");
        b.push_text("Root");
        b.push_u8(1);
        b.push_i32(2);
        b.push_u8(0);
        b.push_bone_idx(Some(0));
        b.push_u8(1);
        b.push_morph_idx(Some(0));

        b.push_text("表情");
        b.push_text("Exp");
        b.push_u8(0);
        b.push_i32(1);
        b.push_u8(1);
        b.push_morph_idx(Some(1));

        // Rigid Bodies (3: Sphere/Static, Box/Dynamic, Capsule/DynamicWithBonePosition)
        b.push_i32(3);
        for (idx, (name, bone, shape, mode)) in [
            ("頭剛体", Some(0), 0u8, 0u8),
            ("髪剛体1", Some(1), 1u8, 1u8),
            ("髪剛体2", None, 2u8, 2u8),
        ]
        .into_iter()
        .enumerate()
        {
            b.push_text(name);
            b.push_text(&format!("RB{idx}"));
            b.push_bone_idx(bone);
            b.push_u8(idx as u8);
            b.push_u16(0xFF00);
            b.push_u8(shape);
            b.push_vec3([0.1, 0.2, 0.3]);
            b.push_vec3([0.0, 1.5, 0.0]);
            b.push_vec3([0.1, 0.0, 0.0]);
            b.push_f32(1.2);
            b.push_f32(0.5);
            b.push_f32(0.6);
            b.push_f32(0.1);
            b.push_f32(0.4);
            b.push_u8(mode);
        }

        // Joints (1)
        b.push_i32(1);
        b.push_text("髪ジョイント");
        b.push_text("HairJoint");
        b.push_u8(0);
        b.push_rb_idx(Some(0));
        b.push_rb_idx(Some(1));
        b.push_vec3([0.0, 1.4, 0.0]);
        b.push_vec3([0.0, 0.0, 0.0]);
        b.push_vec3([-0.1, -0.1, -0.1]);
        b.push_vec3([0.1, 0.1, 0.1]);
        b.push_vec3([-0.5, -0.5, -0.5]);
        b.push_vec3([0.5, 0.5, 0.5]);
        b.push_vec3([10.0, 10.0, 10.0]);
        b.push_vec3([20.0, 20.0, 20.0]);

        let doc = parse_pmx(&b.buf).expect("valid PMX 2.0 should parse");
        assert!((doc.header.version - 2.0).abs() < 1e-4);
        assert_eq!(doc.header.encoding, PmxTextEncoding::Utf16Le);
        assert_eq!(doc.header.additional_vec4_count, 1);
        assert_eq!(doc.info.name_local, "ミク");
        assert_eq!(doc.info.name_universal, "Miku");
        assert_eq!(doc.info.comment_local, "テストモデル");

        assert_eq!(doc.vertices.len(), 4);
        assert_eq!(doc.vertices[0].skin, PmxSkinWeight::Bdef1 { bone: Some(0) });
        assert_eq!(
            doc.vertices[1].skin,
            PmxSkinWeight::Bdef2 {
                bones: [Some(0), Some(1)],
                weight0: 0.6
            }
        );
        assert_eq!(
            doc.vertices[2].skin,
            PmxSkinWeight::Bdef4 {
                bones: [Some(0), Some(1), Some(2), None],
                weights: [0.4, 0.3, 0.3, 0.0]
            }
        );
        assert_eq!(
            doc.vertices[3].skin,
            PmxSkinWeight::Sdef {
                bones: [Some(1), Some(2)],
                weight0: 0.25,
                c: [0.1, 0.2, 0.3],
                r0: [0.4, 0.5, 0.6],
                r1: [0.7, 0.8, 0.9],
            }
        );
        assert_eq!(doc.indices, vec![0, 1, 2, 0, 2, 3]);
        assert_eq!(doc.textures, vec!["tex/body.png", "tex/spa.spa"]);

        assert_eq!(doc.materials.len(), 2);
        assert!(doc.materials[0].flags.double_sided());
        assert!(doc.materials[0].flags.draw_edge());
        assert_eq!(doc.materials[0].env_blend_mode, PmxEnvBlendMode::Multiply);
        assert_eq!(doc.materials[0].toon, PmxToonRef::Shared(3));
        assert_eq!(doc.materials[1].texture_index, None);
        assert_eq!(doc.materials[1].env_blend_mode, PmxEnvBlendMode::Additive);
        assert_eq!(doc.materials[1].toon, PmxToonRef::Texture(Some(0)));

        assert_eq!(doc.bones.len(), 3);
        assert_eq!(doc.bones[0].name_local, "上半身");
        assert_eq!(doc.bones[0].parent_index, None);
        assert_eq!(doc.bones[0].tail, PmxBoneTail::Bone(Some(1)));
        assert_eq!(doc.bones[0].fixed_axis, Some([0.0, 1.0, 0.0]));
        assert_eq!(
            doc.bones[0].local_axes,
            Some(([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]))
        );
        assert_eq!(doc.bones[0].external_parent_key, Some(42));

        assert_eq!(doc.bones[1].name_local, "左腕");
        assert!(doc.bones[1].flags.physics_after_deform());
        assert_eq!(
            doc.bones[1].inherit,
            Some(PmxBoneInherit {
                parent_index: Some(0),
                weight: 0.75,
                inherit_rotation: true,
                inherit_translation: false,
                is_local: true,
            })
        );

        let ik = doc.bones[2].ik.as_ref().expect("IK data");
        assert_eq!(ik.target_index, Some(1));
        assert_eq!(ik.loop_count, 40);
        assert_eq!(ik.links.len(), 2);
        assert_eq!(
            ik.links[0].angle_limit,
            Some(([-2.5, 0.0, 0.0], [-0.1, 0.0, 0.0]))
        );
        assert_eq!(ik.links[1].angle_limit, None);

        assert_eq!(doc.morphs.len(), 5);
        assert_eq!(doc.morphs[0].name_local, "あ");
        assert_eq!(
            doc.morphs[0].kind,
            PmxMorphKind::Vertex(vec![
                PmxVertexMorphOffset {
                    vertex_index: 1,
                    translation: [0.0, -0.05, 0.01]
                },
                PmxVertexMorphOffset {
                    vertex_index: 3,
                    translation: [0.0, -0.03, 0.02]
                },
            ])
        );
        assert_eq!(doc.morphs[1].name_local, "まばたき");
        assert_eq!(
            doc.morphs[1].kind,
            PmxMorphKind::Group(vec![PmxGroupMorphOffset {
                morph_index: Some(0),
                weight: 0.5
            }])
        );
        assert_eq!(doc.morphs[2].kind, PmxMorphKind::Bone { count: 2 });
        assert_eq!(
            doc.morphs[3].kind,
            PmxMorphKind::Uv {
                channel: 1,
                count: 1
            }
        );
        assert_eq!(doc.morphs[4].kind, PmxMorphKind::Material { count: 1 });

        assert_eq!(doc.rigid_bodies.len(), 3);
        assert_eq!(doc.rigid_bodies[0].shape, PmxRigidBodyShape::Sphere);
        assert_eq!(doc.rigid_bodies[0].physics_mode, PmxPhysicsMode::Static);
        assert_eq!(doc.rigid_bodies[1].shape, PmxRigidBodyShape::Box);
        assert_eq!(doc.rigid_bodies[1].physics_mode, PmxPhysicsMode::Dynamic);
        assert_eq!(doc.rigid_bodies[2].bone_index, None);
        assert_eq!(doc.rigid_bodies[2].shape, PmxRigidBodyShape::Capsule);
        assert_eq!(
            doc.rigid_bodies[2].physics_mode,
            PmxPhysicsMode::DynamicWithBonePosition
        );

        assert_eq!(doc.joints.len(), 1);
        assert_eq!(doc.joints[0].name_local, "髪ジョイント");
        assert_eq!(doc.joints[0].rigid_body_a, Some(0));
        assert_eq!(doc.joints[0].rigid_body_b, Some(1));
        assert_eq!(doc.joints[0].spring_rot, [20.0, 20.0, 20.0]);
    }

    #[test]
    fn parse_pmx_21_utf8_qdef_flip_impulse_and_soft_bodies() {
        let mut b = PmxBuilder::new(2.1, PmxTextEncoding::Utf8, 0, 4, 4, 4, 4, 4, 4);

        b.push_text("PMX21Model");
        b.push_text("PMX21ModelEN");
        b.push_text("UTF-8 comment");
        b.push_text("Universal comment");

        // 1 QDEF vertex
        b.push_i32(1);
        b.push_vec3([1.0, 2.0, 3.0]);
        b.push_vec3([0.0, 1.0, 0.0]);
        b.push_vec2([0.5, 0.25]);
        b.push_u8(4); // QDEF
        b.push_bone_idx(Some(0));
        b.push_bone_idx(None);
        b.push_bone_idx(Some(1));
        b.push_bone_idx(None);
        b.push_vec4([0.5, 0.0, 0.5, 0.0]);
        b.push_f32(1.0);

        // 0 indices, 0 textures, 0 materials, 0 bones
        b.push_i32(0);
        b.push_i32(0);
        b.push_i32(0);
        b.push_i32(0);

        // 2 morphs: Flip (type 9) and Impulse (type 10)
        b.push_i32(2);
        b.push_text("FlipMorph");
        b.push_text("FlipMorphEN");
        b.push_u8(1);
        b.push_u8(9);
        b.push_i32(1);
        b.push_morph_idx(None);
        b.push_f32(1.0);

        b.push_text("ImpulseMorph");
        b.push_text("ImpulseMorphEN");
        b.push_u8(4);
        b.push_u8(10);
        b.push_i32(1);
        b.push_rb_idx(None);
        b.push_u8(1); // is_local
        b.push_vec3([1.0, 2.0, 3.0]);
        b.push_vec3([4.0, 5.0, 6.0]);

        // 0 display frames, 0 rigid bodies, 1 joint
        b.push_i32(0);
        b.push_i32(0);
        b.push_i32(1);
        b.push_text("HingeJoint");
        b.push_text("HingeJointEN");
        b.push_u8(5); // Hinge in PMX 2.1
        b.push_rb_idx(None);
        b.push_rb_idx(None);
        for _ in 0..8 {
            b.push_vec3([0.0, 0.0, 0.0]);
        }

        // Trailing PMX 2.1 Soft Bodies section (ignored cleanly)
        b.push_i32(1);
        b.buf.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);

        let doc = parse_pmx(&b.buf).expect("PMX 2.1 should parse");
        assert!((doc.header.version - 2.1).abs() < 1e-4);
        assert_eq!(doc.header.encoding, PmxTextEncoding::Utf8);
        assert_eq!(doc.info.name_local, "PMX21Model");
        assert_eq!(
            doc.vertices[0].skin,
            PmxSkinWeight::Qdef {
                bones: [Some(0), None, Some(1), None],
                weights: [0.5, 0.0, 0.5, 0.0],
            }
        );
        assert_eq!(
            doc.morphs[0].kind,
            PmxMorphKind::Flip(vec![PmxGroupMorphOffset {
                morph_index: None,
                weight: 1.0,
            }])
        );
        assert_eq!(doc.morphs[1].kind, PmxMorphKind::Impulse { count: 1 });
        assert_eq!(doc.joints.len(), 1);
        assert_eq!(doc.joints[0].joint_type, 5);
        assert_eq!(doc.joints[0].rigid_body_a, None);
        assert_eq!(doc.joints[0].rigid_body_b, None);
    }

    #[test]
    fn unsigned_1byte_vertex_indices_and_signed_none_indices() {
        // Test vertex_index_size=1 with indices >= 128 (e.g. 200, 255)
        // and signed indices -1 across sizes 1, 2, 4.
        for signed_size in [1u8, 2u8, 4u8] {
            let mut b = PmxBuilder::new(
                2.0,
                PmxTextEncoding::Utf8,
                0,
                1,
                signed_size,
                signed_size,
                signed_size,
                signed_size,
                signed_size,
            );
            b.push_text("IdxTest");
            b.push_text("IdxTest");
            b.push_text("");
            b.push_text("");

            // 1 vertex referencing bone None (-1)
            b.push_i32(1);
            b.push_vec3([0.0, 0.0, 0.0]);
            b.push_vec3([0.0, 1.0, 0.0]);
            b.push_vec2([0.0, 0.0]);
            b.push_u8(0);
            b.push_bone_idx(None);
            b.push_f32(1.0);

            // 3 indices including >= 128
            b.push_i32(3);
            b.push_vertex_idx(0);
            b.push_vertex_idx(128);
            b.push_vertex_idx(255);

            // 0 textures, 0 materials, 0 bones, 0 morphs
            b.push_i32(0);
            b.push_i32(0);
            b.push_i32(0);
            b.push_i32(0);

            let doc = parse_pmx(&b.buf).expect("unsigned 1-byte indices should parse");
            assert_eq!(doc.vertices[0].skin, PmxSkinWeight::Bdef1 { bone: None });
            assert_eq!(doc.indices, vec![0, 128, 255]);
            assert!(doc.rigid_bodies.is_empty());
            assert!(doc.joints.is_empty());
        }
    }

    #[test]
    fn rejects_malformed_and_hostile_inputs() {
        // Empty buffer
        assert!(parse_pmx(&[]).is_err());

        // Wrong magic
        assert!(parse_pmx(b"PMD \x00\x00\x00\x00").is_err());

        // Unsupported version (1.0 and 3.0)
        for ver in [1.0f32, 3.0f32] {
            let mut buf = b"PMX ".to_vec();
            buf.extend_from_slice(&ver.to_le_bytes());
            buf.extend_from_slice(&[8, 0, 0, 1, 1, 1, 1, 1, 1]);
            assert!(parse_pmx(&buf).is_err());
        }

        // Invalid index size (3)
        let mut bad_idx = b"PMX ".to_vec();
        bad_idx.extend_from_slice(&2.0f32.to_le_bytes());
        bad_idx.extend_from_slice(&[8, 0, 0, 3, 1, 1, 1, 1, 1]);
        assert!(parse_pmx(&bad_idx).is_err());

        // Negative vertex count
        let mut neg_verts = PmxBuilder::new(2.0, PmxTextEncoding::Utf8, 0, 1, 1, 1, 1, 1, 1);
        for _ in 0..4 {
            neg_verts.push_text("");
        }
        neg_verts.push_i32(-1);
        assert!(parse_pmx(&neg_verts.buf).is_err());

        // Oversized count OOM guard (i32::MAX vertices on tiny buffer)
        let mut oom_verts = PmxBuilder::new(2.0, PmxTextEncoding::Utf8, 0, 1, 1, 1, 1, 1, 1);
        for _ in 0..4 {
            oom_verts.push_text("");
        }
        oom_verts.push_i32(i32::MAX);
        assert!(parse_pmx(&oom_verts.buf).is_err());

        // Truncated payload
        let mut truncated = PmxBuilder::new(2.0, PmxTextEncoding::Utf8, 0, 1, 1, 1, 1, 1, 1);
        truncated.push_text("Trunc");
        assert!(parse_pmx(&truncated.buf).is_err());

        // Non-triangle surface index count
        let mut bad_tris = PmxBuilder::new(2.0, PmxTextEncoding::Utf8, 0, 1, 1, 1, 1, 1, 1);
        for _ in 0..4 {
            bad_tris.push_text("");
        }
        bad_tris.push_i32(0); // 0 vertices
        bad_tris.push_i32(4); // 4 indices (not multiple of 3)
        assert!(parse_pmx(&bad_tris.buf).is_err());

        // Odd UTF-16LE byte length
        let mut odd_utf16 = PmxBuilder::new(2.0, PmxTextEncoding::Utf16Le, 0, 1, 1, 1, 1, 1, 1);
        odd_utf16.push_i32(3);
        odd_utf16.buf.extend_from_slice(&[1, 2, 3]);
        assert!(parse_pmx(&odd_utf16.buf).is_err());
    }
}
