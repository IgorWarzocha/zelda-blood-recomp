//! Bounded compile hypotheses from a retained broad interface and source facts.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub const IMAGE_PREPARATION_FAMILY_LIMIT: usize = 6;

/// A canonical work identity, not a compiled artifact or a resource grant.
pub struct ImagePreparationCandidate {
    pub identity: [u8; 32],
    pub specialization: Specialization,
}

pub struct ImagePreparationFamily {
    pub uniform_origins: usize,
    pub candidates: Vec<ImagePreparationCandidate>,
}

#[derive(Debug)]
pub enum ImagePreparationRejection {
    Source(String),
    UnsupportedStage,
    MutableSource,
    ImageUses,
    IncompleteOrigins,
    UnboundedOrigins,
    TypedGroups,
    SamplerPolicy,
    RuntimeArrayUnavailable,
    CanonicalIdentity(String),
}

/// Narrow a previously observed broad interface without reading guest state.
/// Ordinary canonical-key/ABI validation remains the only product-use boundary.
/// The six-entry family deliberately omits singleton-image and mixed singleton
/// partitions; it never changes the live plan to fit a prepared hypothesis.
pub fn image_preparation_family(
    source: &Source,
    prior: &Specialization,
) -> Result<ImagePreparationFamily, ImagePreparationRejection> {
    use ImagePreparationRejection::*;
    let analysis = source
        .analysis()
        .map_err(|error| Source(error.to_string()))?;
    let stage = analysis.program.stage;
    if !matches!(stage, Stage::Vertex | Stage::Fragment) || source.task().is_some() {
        return Err(UnsupportedStage);
    }
    if prior.fault_capture
        || analysis.global_access & ACCESS_WRITE != 0
        || analysis
            .images
            .iter()
            .any(|usage| usage.access != ACCESS_READ)
    {
        return Err(MutableSource);
    }
    if !prior.runtime_sampled_images {
        return Err(RuntimeArrayUnavailable);
    }
    if analysis.images.is_empty()
        || analysis.images.iter().any(|usage| {
            usage.kind != ImageKind::Sampled
                || usage.dimension_hint() != Some(5)
                || usage.comparison
                || !matches!(
                    usage.opcode,
                    0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb6c | 0xf6c
                )
                || !matches!(usage.handle, ImageHandle::Register { uniform: true, .. })
        })
    {
        return Err(ImageUses);
    }
    let origins = uniform_origins(source, &analysis)?;
    let mut instructions: Vec<_> = analysis
        .images
        .iter()
        .map(|usage| usage.instruction)
        .collect();
    instructions.sort_unstable();
    if instructions.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(ImageUses);
    }
    let base = stage.native_index() as u32 * IMAGE_BINDING_STRIDE;
    if prior.images.len() != 2
        || prior.images[0].depth == prior.images[1].depth
        || prior.images.iter().enumerate().any(|(index, image)| {
            let mut sites = image.instructions.clone();
            sites.sort_unstable();
            image.binding != base + index as u32
                || image.kind != ImageKind::Sampled
                || image.shape != ImageShape::D2
                || image.component != Scalar::Float
                || !image.arrayed
                || image.multisampled
                || image.count <= 1
                || image.access != ACCESS_READ
                || image.texel_swizzle != [2, 3, 4, 5]
                || sites != instructions
                || analysis
                    .images
                    .iter()
                    .any(|usage| !usage.accepts_binding(image))
        })
    {
        return Err(TypedGroups);
    }
    let [sampler] = prior.samplers.as_slice() else {
        return Err(SamplerPolicy);
    };
    if sampler.binding != base + 255
        || sampler.count as usize <= origins
        || sampler.address_modes.len() != sampler.count as usize
        || sampler
            .address_modes
            .iter()
            .flatten()
            .any(|mode| !matches!(mode, 1 | 3 | 5 | 6 | 7))
    {
        return Err(SamplerPolicy);
    }
    let mut candidates = Vec::with_capacity(IMAGE_PREPARATION_FAMILY_LIMIT);
    let mut identities = BTreeSet::new();
    for subset in 1u8..4 {
        for count in 1..=origins {
            let mut specialization = prior.clone();
            specialization.images = prior
                .images
                .iter()
                .enumerate()
                .filter(|(index, _)| subset & (1u8 << *index) != 0)
                .map(|(_, image)| image.clone())
                .collect();
            for (index, image) in specialization.images.iter_mut().enumerate() {
                image.binding = base + index as u32;
            }
            specialization.samplers = vec![SamplerBinding {
                binding: sampler.binding,
                count: count as u32,
                address_modes: vec![[7; 3]; count],
            }];
            let identity = compilation_identity(source, &specialization)
                .map_err(|error| CanonicalIdentity(error.to_string()))?;
            if identities.insert(identity) {
                candidates.push(ImagePreparationCandidate {
                    identity,
                    specialization,
                });
            }
        }
    }
    Ok(ImagePreparationFamily {
        uniform_origins: origins,
        candidates,
    })
}

fn uniform_origins(
    source: &Source,
    analysis: &Analysis,
) -> Result<usize, ImagePreparationRejection> {
    use ImagePreparationRejection::*;
    let mut by_site = BTreeMap::new();
    for fact in &analysis.image_handle_sources {
        if by_site.insert(fact.instruction, &fact.value).is_some() {
            return Err(IncompleteOrigins);
        }
    }
    if by_site.len() != analysis.images.len() || reads_group_id(source) {
        return Err(IncompleteOrigins);
    }
    let mut origins = Vec::new();
    for usage in &analysis.images {
        let value = *by_site.get(&usage.instruction).ok_or(IncompleteOrigins)?;
        let bounded = match value {
            ImageHandleValue::Scalar(value) => value.invocation_invariant(),
            ImageHandleValue::Loaded(root) => {
                root.access == ACCESS_READ
                    && root.path.depth == 0
                    && root.extent.bytes == 4
                    && root.extent.displacement.as_ref().is_some_and(|offset| {
                        offset.terms.iter().all(ScalarExpr::invocation_invariant)
                    })
            }
        };
        if !bounded {
            return Err(UnboundedOrigins);
        }
        if !origins.contains(&value) {
            if origins.len() == 2 {
                return Err(UnboundedOrigins);
            }
            origins.push(value);
        }
    }
    if origins.is_empty() {
        return Err(IncompleteOrigins);
    }
    Ok(origins.len())
}

fn reads_group_id(source: &Source) -> bool {
    // ScalarExpr::invocation_invariant admits Group coordinates. This family
    // requires one value per draw, so conservatively reject either producer
    // anywhere in the validated source. Mirrors decode/control::special;
    // unrelated group reads merely exclude an optional preparation candidate.
    let Some(length) = source.control().get(0x38..0x3c) else {
        return true;
    };
    let length = u32::from_le_bytes(length.try_into().unwrap()) as usize;
    let Some(code) = source.code().get(0x80..length) else {
        return true;
    };
    code.chunks_exact(16).any(|bytes| {
        let word = u128::from_le_bytes(bytes.try_into().unwrap());
        matches!(word & 0xfff, 0x919 | 0x9c3) && (37..=39).contains(&((word >> 72) & 255))
    })
}
