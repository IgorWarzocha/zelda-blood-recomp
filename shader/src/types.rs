//! Request, identity, and reflection types for the shader service.
//!
//! Discriminants match `runtime/gfx.h`. Packed answer bytes stay the cache
//! contract: texture slots use [`TextureAnswer`], and this module does not
//! lower Ampere programs or speak to the translator.

use std::fmt;

/// NVN control section size (`CONTROL_SIZE` in `runtime/gfx_shader.c`).
pub const CONTROL_BYTES: usize = 0x880;

pub const TEX_SLOTS: usize = 32;
pub const FRAG_OUT_SLOTS: usize = 8;
pub const LOCATION_SLOTS: usize = 32;

/// Low nibble of a packed texture-answer byte.
pub const TEX_SHAPE_MASK: u8 = 15;
/// Sample class stored above [`TEX_SHAPE_MASK`]. `0` in those bits is float.
pub const TEX_SAMPLE_SINT: u8 = 16;
pub const TEX_SAMPLE_UINT: u8 = 32;

pub const GEOMETRY_VERSION: u32 = 1;
pub const GEOMETRY_PASSTHROUGH_VERSION: u32 = 2;

pub const STORAGE_CANDIDATES_VERSION: u32 = 3;
pub const SSBO_WRITTEN: u8 = 1;
pub const SSBO_GUARDED: u8 = 0x80;
pub const STORAGE_POINTER_DEPTH: usize = 8;
pub const STORAGE_CANDIDATES_MAX: usize = 48;

pub const C0_ROOT_TABLES: usize = 8;
/// Declared words in one NVN 2 c0 root table.
pub const C0_ROOT_WORDS: u8 = 64;

/// `GFX_STAGE_*`. Task and mesh stay in the stage set so that contract is named
/// here even though this crate does not lower those programs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Stage {
    Vertex = 0,
    TessControl = 1,
    TessEval = 2,
    Geometry = 3,
    Fragment = 4,
    Compute = 5,
    Task = 6,
    Mesh = 7,
}

/// `GFX_TYPE_*`. Zero is float, which is a real answer, not "absent".
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ScalarType {
    #[default]
    Float = 0,
    Sint = 1,
    Uint = 2,
}

/// `GFX_TEX_*`. Zero in an answer byte means the slot was not asked, so it is
/// [`Option`] on [`TextureAnswer`] rather than a variant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TextureShape {
    Tex1d = 1,
    Tex1dArray = 2,
    Buffer = 3,
    Tex2d = 4,
    Tex2dArray = 5,
    Tex2dMs = 6,
    Tex2dMsArray = 7,
    Tex3d = 8,
    Cube = 9,
    CubeArray = 10,
}

/// Sample class packed above the shape nibble. Absent slots do not carry one.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SampleClass {
    #[default]
    Float,
    Sint,
    Uint,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnswerError {
    /// Shape nibble was not a `GFX_TEX_*` value.
    TextureShape(u8),
    /// Bits above [`TEX_SHAPE_MASK`] were not float, sint, or uint.
    SampleClass(u8),
}

/// One combined-texture answer. `shape: None` is the packed byte `0`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TextureAnswer {
    pub shape: Option<TextureShape>,
    pub sample: SampleClass,
}

impl TextureAnswer {
    pub fn to_byte(self) -> u8 {
        match self.shape {
            None => 0,
            Some(shape) => (shape as u8) | self.sample.bits(),
        }
    }
}

impl SampleClass {
    fn bits(self) -> u8 {
        match self {
            Self::Float => 0,
            Self::Sint => TEX_SAMPLE_SINT,
            Self::Uint => TEX_SAMPLE_UINT,
        }
    }
}

impl TryFrom<u8> for TextureAnswer {
    type Error = AnswerError;

    fn try_from(byte: u8) -> Result<Self, Self::Error> {
        if byte == 0 {
            return Ok(Self {
                shape: None,
                sample: SampleClass::Float,
            });
        }
        let sample = match byte & !TEX_SHAPE_MASK {
            0 => SampleClass::Float,
            TEX_SAMPLE_SINT => SampleClass::Sint,
            TEX_SAMPLE_UINT => SampleClass::Uint,
            other => return Err(AnswerError::SampleClass(other)),
        };
        Ok(Self {
            shape: Some(TextureShape::from_nibble(byte & TEX_SHAPE_MASK)?),
            sample,
        })
    }
}

impl TextureShape {
    fn from_nibble(nibble: u8) -> Result<Self, AnswerError> {
        Ok(match nibble {
            1 => Self::Tex1d,
            2 => Self::Tex1dArray,
            3 => Self::Buffer,
            4 => Self::Tex2d,
            5 => Self::Tex2dArray,
            6 => Self::Tex2dMs,
            7 => Self::Tex2dMsArray,
            8 => Self::Tex3d,
            9 => Self::Cube,
            10 => Self::CubeArray,
            other => return Err(AnswerError::TextureShape(other)),
        })
    }
}

/// `GFX_GEOMETRY_*` input topology. Required for geometry shaders; zero otherwise.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum GeometryInput {
    #[default]
    None = 0,
    Points = 1,
    Lines = 2,
    LinesAdjacency = 3,
    Triangles = 4,
    TrianglesAdjacency = 5,
}

/// `GFX_GEOMETRY_OUTPUT_*`. These values start at 1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum GeometryOutput {
    Points = 1,
    LineStrip = 2,
    TriangleStrip = 3,
}

/// Translator answers that select a translation (`GfxShaderAnswers`).
///
/// `img_format` is a Ryujinx texture-format code. `img_type` stays a raw byte:
/// only `tex` has the documented shape-and-sample packing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Answers {
    pub tex: [TextureAnswer; TEX_SLOTS],
    pub img_type: [u8; TEX_SLOTS],
    pub img_format: [u8; TEX_SLOTS],
    pub attr_type: [ScalarType; TEX_SLOTS],
    pub frag_out_type: [ScalarType; FRAG_OUT_SLOTS],
    pub local: [u16; 3],
    pub shared_bytes: u32,
    /// `0` or `1` in the C answer. Other values are preserved, not coerced.
    pub depth_minus_w: u8,
    pub geometry_input: GeometryInput,
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            tex: [TextureAnswer::default(); TEX_SLOTS],
            img_type: [0; TEX_SLOTS],
            img_format: [0; TEX_SLOTS],
            attr_type: [ScalarType::Float; TEX_SLOTS],
            frag_out_type: [ScalarType::Float; FRAG_OUT_SLOTS],
            local: [0; 3],
            shared_bytes: 0,
            depth_minus_w: 0,
            geometry_input: GeometryInput::None,
        }
    }
}

/// One shader request. `control` is the `0x880`-byte NVN control section.
/// `c1` is empty when those constants live inside `code`, as with the async get.
#[derive(Clone, Copy, Debug)]
pub struct ShaderRequest<'a> {
    pub stage: Stage,
    pub control: &'a [u8],
    pub code: &'a [u8],
    pub c1: &'a [u8],
    pub answers: &'a Answers,
}

/// Subgroup sizes for vertex, fragment, and compute. Geometry is set separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SubgroupSizes {
    pub vertex: u32,
    pub fragment: u32,
    pub compute: u32,
}

/// Device facts the service must see before a translation request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostCaps {
    pub float64: bool,
    pub storage_align: u32,
    pub subgroup: SubgroupSizes,
    pub gather_bits: u32,
}

/// 32-byte input id. Stable across translators.
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub struct InputId([u8; 32]);

/// 32-byte cache key. Stable only while the translator identity is unchanged.
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub struct CacheKey([u8; 32]);

macro_rules! digest_id {
    ($name:ident) => {
        impl $name {
            pub const BYTES: usize = 32;

            pub fn as_bytes(&self) -> &[u8; 32] {
                &self.0
            }
        }

        impl From<[u8; 32]> for $name {
            fn from(bytes: [u8; 32]) -> Self {
                Self(bytes)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                for byte in &self.0 {
                    write!(f, "{byte:02x}")?;
                }
                Ok(())
            }
        }
    };
}

digest_id!(InputId);
digest_id!(CacheKey);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ResourceKind {
    Uniform = 0,
    Storage = 1,
    Texture = 2,
    Image = 3,
}

/// One reflected descriptor (`GfxShaderRes`).
///
/// `native_word_code` is the postfix address program. This crate stores it and
/// does not evaluate it. `pointer_offsets` is capped at [`STORAGE_POINTER_DEPTH`]
/// by the C layout; the length replaces `pointer_count`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Resource {
    pub set: u16,
    pub binding: u16,
    pub slot: i16,
    /// Ryujinx sampler type for texture and image resources. `0` for other kinds.
    pub sampler_type: u16,
    pub format: u8,
    pub flags: u8,
    pub cbuf_slot: i8,
    pub handle: u16,
    pub count: u16,
    pub separate: bool,
    /// `1` dense typed texture array, `2` sorted source-word keys, `0` neither.
    pub native_table: u8,
    pub native_word_code: Vec<u32>,
    pub native_byte_mask: u32,
    pub native_byte_residue: u32,
    pub pointer_offsets: Vec<u32>,
}

/// Opcodes of `native_word_code`. Values match `GFX_WORD_*` and are not executed here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WordOp {
    Const = 0,
    Cbuf = 1,
    Add = 2,
    Sub = 3,
    Mul = 4,
    Shl = 5,
    Shr = 6,
    And = 7,
    Or = 8,
    Xor = 9,
    Not = 10,
    Eq = 11,
    Ne = 12,
    Select = 13,
    End = 14,
    Unknown = 15,
    Load = 16,
    Loop = 17,
    Min = 18,
    Max = 19,
    List = 20,
}

/// One interface location (`GfxShaderIo`). `scalar_bits == 0` means the width is unknown.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IoSlot {
    pub scalar: ScalarType,
    pub comps: u8,
    pub packed: u8,
    pub scalar_bits: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Locations {
    pub mask: u32,
    pub slots: [IoSlot; LOCATION_SLOTS],
}

impl Default for Locations {
    fn default() -> Self {
        Self {
            mask: 0,
            slots: [IoSlot::default(); LOCATION_SLOTS],
        }
    }
}

/// Ordinary geometry-shader contract. Absent for every other stage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GeometryContract {
    pub version: u32,
    pub input: GeometryInput,
    pub input_vertices: u32,
    pub output: GeometryOutput,
    pub invocations: u32,
    pub max_output_vertices: u32,
    pub passthrough: u32,
}

/// Task or mesh reflection (`GfxShaderMeshInfo`).
///
/// `topology` is the raw value. Legal values in the C service are `0`, `1`, and `4`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MeshInfo {
    pub threads: u32,
    pub payload_words: u32,
    pub topology: u32,
    pub max_vertices: u32,
    pub max_primitives: u32,
    pub shared_bytes: u32,
    pub task_threads: u32,
    pub vertex_components: u32,
    pub primitive_components: u32,
}

/// NVN 2 compute parameter-block declaration. Packing the bank is replay work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct C0Layout {
    pub images: u8,
    pub ubos: u8,
    pub ssbos: u8,
    pub textures: u8,
    pub roots: [u8; C0_ROOT_TABLES],
}

/// Snapshot a caller can read after a translation.
///
/// The C cache owns the canonical object. This record is the data that crosses
/// the service boundary: identities, SPIR-V words, and reflection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranslatedShader {
    pub cache_key: CacheKey,
    pub input_id: InputId,
    pub stage: Stage,
    pub spirv: Vec<u32>,
    pub uniform_buffers: Vec<Resource>,
    pub storage_buffers: Vec<Resource>,
    pub textures: Vec<Resource>,
    pub images: Vec<Resource>,
    pub inputs: Locations,
    pub outputs: Locations,
    pub fragment_output_map: u32,
    pub local_size: [u32; 3],
    pub geometry: Option<GeometryContract>,
    pub mesh: Option<MeshInfo>,
    pub c0: Option<C0Layout>,
    pub requires_cooperative_matrix: bool,
    pub slot_mask: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_and_geometry_values_match_gfx_h() {
        assert_eq!(Stage::Vertex as u8, 0);
        assert_eq!(Stage::TessControl as u8, 1);
        assert_eq!(Stage::TessEval as u8, 2);
        assert_eq!(Stage::Geometry as u8, 3);
        assert_eq!(Stage::Fragment as u8, 4);
        assert_eq!(Stage::Compute as u8, 5);
        assert_eq!(Stage::Task as u8, 6);
        assert_eq!(Stage::Mesh as u8, 7);
        assert_eq!(GeometryInput::Triangles as u8, 4);
        assert_eq!(GeometryOutput::Points as u8, 1);
        assert_eq!(GeometryOutput::TriangleStrip as u8, 3);
        assert_eq!(ScalarType::Uint as u8, 2);
        assert_eq!(WordOp::List as u8, 20);
        assert_eq!(ResourceKind::Image as u8, 3);
    }

    #[test]
    fn texture_answer_bytes_round_trip() {
        assert_eq!(TextureAnswer::default().to_byte(), 0);
        assert_eq!(
            TextureAnswer::try_from(0).unwrap(),
            TextureAnswer::default()
        );

        let sampled = TextureAnswer {
            shape: Some(TextureShape::Tex2d),
            sample: SampleClass::Sint,
        };
        assert_eq!(sampled.to_byte(), 4 | TEX_SAMPLE_SINT);
        assert_eq!(TextureAnswer::try_from(sampled.to_byte()).unwrap(), sampled);

        let unsigned = TextureAnswer {
            shape: Some(TextureShape::CubeArray),
            sample: SampleClass::Uint,
        };
        assert_eq!(unsigned.to_byte(), 10 | TEX_SAMPLE_UINT);
        assert_eq!(
            TextureAnswer::try_from(unsigned.to_byte()).unwrap(),
            unsigned
        );

        assert_eq!(
            TextureAnswer::try_from(15),
            Err(AnswerError::TextureShape(15))
        );
        assert_eq!(
            TextureAnswer::try_from(4 | 48),
            Err(AnswerError::SampleClass(48))
        );
    }

    #[test]
    fn unset_texture_answer_drops_sample_class() {
        let dropped = TextureAnswer {
            shape: None,
            sample: SampleClass::Uint,
        };
        assert_eq!(dropped.to_byte(), 0);
    }

    #[test]
    fn digest_ids_keep_all_32_bytes() {
        let mut bytes = [0u8; 32];
        bytes[31] = 0xab;
        let id = InputId::from(bytes);
        assert_eq!(id.as_bytes()[31], 0xab);
        assert_eq!(CacheKey::from(bytes).as_bytes(), &bytes);
        let expected: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(format!("{id:?}"), expected);
    }
}
