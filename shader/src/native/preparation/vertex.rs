//! Complete asset-typed vertex candidates, not observed draws or selected variants.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
pub struct VertexDevice {
    pub subgroup_size: u32,
    pub dynamic_texture_offsets: bool,
    pub cooperative_matrix: bool,
    pub preserved_float16: bool,
    pub shader_fma: FmaFeatures,
    pub denorm_flush_32: bool,
}

/// A location joined through the actual material/reflection/mesh declarations.
/// Missing or unresolved locations must be omitted, never filled with Float.
#[derive(Clone, Copy, Debug)]
pub struct AssetVertexInput {
    pub location: u32,
    pub components: u8,
    pub scalar: crate::ScalarType,
}

#[derive(Debug)]
pub enum VertexCandidateError {
    NotVertex,
    Images,
    NoStaticInputs,
    InvalidSubgroup(u32),
    InvalidInput { location: u32, components: u8 },
    DuplicateLocation(u32),
    MissingLocation { location: u32, component: u8 },
    UnsupportedAddressing { instruction: u32, opcode: u32 },
    UnsupportedAttribute { instruction: u32, address: u32 },
    Source(Error),
    Canonical(CompileFailure),
}

impl std::fmt::Display for VertexCandidateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Ordinary compiler inputs and canonical deduplication key. The caller retains
/// asset/model/declared-variant provenance separately in its coverage ledger.
pub struct AssetVertexCandidate {
    pub source: [u8; 32],
    pub identity: [u8; 32],
    pub specialization: Specialization,
    pub required_inputs: Vec<(u32, u8)>,
}

pub fn asset_vertex_candidate(
    source: &Source,
    inputs: &[AssetVertexInput],
    device: VertexDevice,
) -> Result<AssetVertexCandidate, VertexCandidateError> {
    AssetVertexSource::new(source)?.candidate(inputs, device)
}

/// Prepare once per original source, then reuse its static footprint across
/// matching material profiles. No profile or queued resource facts live here.
pub struct AssetVertexSource<'a> {
    source: &'a Source,
    required_inputs: Vec<(u32, u8)>,
    constant_policy: (u32, bool),
    canonical_images: Option<CanonicalSampledLayout>,
}

impl<'a> AssetVertexSource<'a> {
    pub fn new(source: &'a Source) -> Result<Self, VertexCandidateError> {
        use VertexCandidateError::*;
        if source.info().map_err(Source)?.stage != Stage::Vertex {
            return Err(NotVertex);
        }
        let analysis = source.analysis().map_err(Source)?;
        let canonical_images = if analysis.images.is_empty() {
            None
        } else {
            let Some(layout) = CanonicalSampledLayout::for_analysis(&analysis) else {
                return Err(Images);
            };
            Some(layout)
        };
        let constant_policy = static_constant_policy(&analysis);
        let required_inputs = required_inputs(source)?;
        if required_inputs.is_empty() {
            return Err(NoStaticInputs);
        }
        Ok(Self {
            source,
            required_inputs,
            constant_policy,
            canonical_images,
        })
    }

    pub fn candidate(
        &self,
        inputs: &[AssetVertexInput],
        device: VertexDevice,
    ) -> Result<AssetVertexCandidate, VertexCandidateError> {
        use VertexCandidateError::*;
        let source = self.source;
        if !matches!(device.subgroup_size, 32 | 64 | 128) {
            return Err(InvalidSubgroup(device.subgroup_size));
        }
        let mut types = BTreeMap::new();
        for input in inputs {
            if input.location >= 32 || !(1..=4).contains(&input.components) {
                return Err(InvalidInput {
                    location: input.location,
                    components: input.components,
                });
            }
            let scalar = match input.scalar {
                crate::ScalarType::Float => Scalar::Float,
                crate::ScalarType::Sint => Scalar::Sint,
                crate::ScalarType::Uint => Scalar::Uint,
            };
            if types.insert(input.location, scalar).is_some() {
                return Err(DuplicateLocation(input.location));
            }
        }
        for &(location, component) in &self.required_inputs {
            if !types.contains_key(&location) {
                return Err(MissingLocation {
                    location,
                    component,
                });
            }
        }
        let (readonly_constant_banks, qualified_constant_domain) = self.constant_policy;
        let mut specialization = Specialization {
            subgroup_size: device.subgroup_size,
            dynamic_texture_offsets: device.dynamic_texture_offsets,
            cooperative_matrix: device.cooperative_matrix,
            preserved_float16: device.preserved_float16,
            shader_fma: device.shader_fma,
            denorm_flush_32: device.denorm_flush_32,
            readonly_constant_banks,
            qualified_constant_domain,
            // A real vertex format determines the scalar class of all four Vulkan
            // input components, including its specified zero/one padding. This does
            // not infer a type for an absent attribute location.
            inputs: types
                .into_iter()
                .flat_map(|(location, scalar)| {
                    (0..4).map(move |component| Io {
                        location,
                        component,
                        scalar,
                        flat: false,
                        per_primitive: false,
                    })
                })
                .collect(),
            // No fragment attachment, geometry or patch state affects Vertex code;
            // these retain the ordinary compiler's unused-field representation.
            ..Specialization::default()
        };
        if let Some(layout) = &self.canonical_images {
            layout.apply(&mut specialization);
        }
        let identity = compilation_identity(source, &specialization).map_err(Canonical)?;
        Ok(AssetVertexCandidate {
            source: source.identity(),
            identity,
            specialization,
            required_inputs: self.required_inputs.clone(),
        })
    }
}

pub(in crate::native) fn required_inputs(source: &Source) -> Result<Vec<(u32, u8)>, VertexCandidateError> {
    use VertexCandidateError::*;
    // Source::analysis above already checked the complete instruction decoder.
    // This is only a conservative static operand footprint, not another IR.
    // Mirror decode/images::attr_load and emit/state's native direct-attribute
    // qualification; indirect/per-patch/physical inputs remain unresolved.
    let length = u32::from_le_bytes(source.control()[0x38..0x3c].try_into().unwrap()) as usize;
    let mut required = BTreeSet::new();
    for (index, bytes) in source.code()[0x80..length].chunks_exact(16).enumerate() {
        let word = u128::from_le_bytes(bytes.try_into().unwrap());
        let bits = |at: u32, width: u32| ((word >> at) & ((1u128 << width) - 1)) as u32;
        let opcode = bits(0, 12);
        let instruction = index as u32 * 16;
        if opcode == 0x326 {
            return Err(UnsupportedAddressing {
                instruction,
                opcode,
            });
        }
        if !matches!(opcode, 0x321 | 0x322) {
            continue;
        }
        let load = opcode == 0x321;
        if bits(76, 1) != 0 || bits(79, 1) != 0 || bits(if load { 32 } else { 64 }, 8) != 255 {
            return Err(UnsupportedAddressing {
                instruction,
                opcode,
            });
        }
        if !load {
            continue;
        }
        for lane in 0..bits(74, 2) + 1 {
            let address = bits(40, 10) + lane * 4;
            if (0x80..0x280).contains(&address) && address.is_multiple_of(4) {
                required.insert(((address - 0x80) / 16, (((address - 0x80) % 16) / 4) as u8));
            } else if !matches!(address, 0x2f8 | 0x2fc) {
                return Err(UnsupportedAttribute {
                    instruction,
                    address,
                });
            }
        }
    }
    Ok(required.into_iter().collect())
}
