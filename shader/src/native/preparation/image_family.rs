//! Bounded compile hypotheses from a retained broad interface and source facts.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub const IMAGE_PREPARATION_FAMILY_LIMIT: usize = 6;
const MAX_PROJECTION_GROUPS: usize = 32;
const MAX_PROJECTION_SITES: usize = 4096;

/// A canonical work identity, not a compiled artifact or a resource grant.
pub struct ImagePreparationCandidate {
    pub identity: [u8; 32],
    pub specialization: Specialization,
}

pub struct ImagePreparationFamily {
    pub uniform_origins: usize,
    pub candidates: Vec<ImagePreparationCandidate>,
}

/// One optional interface and its indexes in the authenticated prior request.
pub struct ImagePreparationProjection {
    pub retained_groups: Vec<usize>,
    pub candidate: ImagePreparationCandidate,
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
        || prior.fault_reporting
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

/// Derive at most one interface from the prior request's own typed groups.
/// Reverse-order removal preserves complete source instruction/type coverage.
/// Only an ordinary exact request match can authorize use of the candidate;
/// this coverage does not establish future handles or live resource membership.
pub fn image_preparation_projection(
    source: &Source,
    prior: &Specialization,
) -> Result<Option<ImagePreparationProjection>, ImagePreparationRejection> {
    use ImagePreparationRejection::*;
    if prior.fault_capture || prior.fault_reporting {
        return Err(MutableSource);
    }
    if !(2..=MAX_PROJECTION_GROUPS).contains(&prior.images.len()) {
        return Err(TypedGroups);
    }
    let directory = prior.runtime_image_directory();
    if !directory {
        return Err(RuntimeArrayUnavailable);
    }
    let analysis = source
        .analysis()
        .map_err(|error| Source(error.to_string()))?;
    let stage = analysis.program.stage;
    if !matches!(stage, Stage::Vertex | Stage::Fragment) || source.task().is_some() {
        return Err(UnsupportedStage);
    }
    if analysis.images.is_empty()
        || analysis.images.len() > MAX_PROJECTION_SITES
        || analysis
            .images
            .iter()
            .any(|usage| usage.kind != ImageKind::Sampled || usage.access != ACCESS_READ)
    {
        return Err(ImageUses);
    }
    let uses: BTreeMap<_, _> = analysis
        .images
        .iter()
        .map(|usage| (usage.instruction, usage))
        .collect();
    if uses.len() != analysis.images.len() {
        return Err(ImageUses);
    }
    let base = stage.native_index() as u32 * IMAGE_BINDING_STRIDE;
    let [sampler] = prior.samplers.as_slice() else {
        return Err(SamplerPolicy);
    };
    if sampler.binding != base + 255 || !sampler.runtime_array(directory) {
        return Err(SamplerPolicy);
    }
    let mut coverage = BTreeMap::<u32, usize>::new();
    for (index, image) in prior.images.iter().enumerate() {
        if image.binding != base + index as u32
            || image.kind != ImageKind::Sampled
            || image.shape == ImageShape::Buffer
            || image.count == 0
            || image.access != ACCESS_READ
            || image.instructions.is_empty()
            || image.instructions.len() > MAX_PROJECTION_SITES
        {
            return Err(TypedGroups);
        }
        let sites: BTreeSet<_> = image.instructions.iter().copied().collect();
        if sites.len() != image.instructions.len()
            || sites.iter().any(|site| {
                !uses
                    .get(site)
                    .is_some_and(|usage| usage.accepts_binding(image))
            })
        {
            return Err(TypedGroups);
        }
        for site in sites {
            *coverage.entry(site).or_default() += 1;
        }
    }
    if coverage.len() != uses.len() {
        return Err(ImageUses);
    }
    let mut retained = vec![true; prior.images.len()];
    for (index, image) in prior.images.iter().enumerate().rev() {
        if image.instructions.iter().all(|site| coverage[site] > 1) {
            retained[index] = false;
            for site in &image.instructions {
                *coverage.get_mut(site).unwrap() -= 1;
            }
        }
    }
    let retained_groups: Vec<_> = retained
        .iter()
        .enumerate()
        .filter_map(|(index, &keep)| keep.then_some(index))
        .collect();
    if retained_groups.len() == prior.images.len() {
        return Ok(None);
    }
    let mut specialization = prior.clone();
    specialization.images = retained_groups
        .iter()
        .map(|&index| prior.images[index].clone())
        .collect();
    for (index, image) in specialization.images.iter_mut().enumerate() {
        image.binding = base + index as u32;
    }
    if !specialization.runtime_image_directory() {
        return Err(RuntimeArrayUnavailable);
    }
    let identity = compilation_identity(source, &specialization)
        .map_err(|error| CanonicalIdentity(error.to_string()))?;
    Ok(Some(ImagePreparationProjection {
        retained_groups,
        candidate: ImagePreparationCandidate {
            identity,
            specialization,
        },
    }))
}

fn uniform_origins(
    source: &Source,
    analysis: &Analysis,
) -> Result<usize, ImagePreparationRejection> {
    use ImagePreparationRejection::*;
    let mut by_site = BTreeMap::new();
    for fact in &analysis.image_handle_sources {
        if by_site.insert(fact.instruction, fact).is_some() {
            return Err(IncompleteOrigins);
        }
    }
    if by_site.len() != analysis.images.len() || reads_group_id(source) {
        return Err(IncompleteOrigins);
    }
    let mut origins = Vec::new();
    for usage in &analysis.images {
        let fact = *by_site.get(&usage.instruction).ok_or(IncompleteOrigins)?;
        let value = &fact.value;
        let bounded = match value {
            ImageHandleValue::Scalar(value) => value.invocation_invariant(),
            ImageHandleValue::Loaded(loads) => match loads.as_ref() {
                [load] => {
                    load.root.access == ACCESS_READ
                        && load.root.path.depth == 0
                        && load.word_offset + 4 <= load.root.extent.bytes
                        && load
                            .root
                            .extent
                            .displacement
                            .as_ref()
                            .is_some_and(|offset| {
                                offset.terms.iter().all(ScalarExpr::invocation_invariant)
                            })
                }
                _ => false,
            },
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
