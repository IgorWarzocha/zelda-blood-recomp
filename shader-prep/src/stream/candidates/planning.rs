//! Provider-qualified input groups bound planning by distinct declarations and
//! input shapes, rather than the material × source Cartesian expansion.
use super::*;
use shader::archive::vertex_profiles::{Inventory, VertexProfile};
use std::sync::Arc;

pub(super) struct InputGroup {
    pub representative: usize,
    pub members: Vec<usize>,
    pub sources: Arc<Vec<[u8; 32]>>,
    pub inputs: Vec<n::AssetVertexInput>,
    pub signature: Vec<u8>,
}

pub(super) fn input_groups(profiles: &[VertexProfile]) -> (Vec<InputGroup>, Vec<usize>) {
    let mut groups: Vec<InputGroup> = Vec::new();
    let mut ids = BTreeMap::new();
    let mut memberships = Vec::with_capacity(profiles.len());
    for (index, profile) in profiles.iter().enumerate() {
        let inputs: Vec<_> = profile
            .inputs
            .iter()
            .map(|input| n::AssetVertexInput {
                location: input.location,
                components: input.components,
                scalar: input.scalar,
            })
            .collect();
        // The compile signature excludes diagnostic attribute names. The group
        // key retains them and both issue classes, plus exact provider ownership.
        let signature = inputs
            .iter()
            .flat_map(|i| {
                let mut bytes = i.location.to_le_bytes().to_vec();
                bytes.extend_from_slice(&[i.components, i.scalar as u8]);
                bytes
            })
            .collect::<Vec<_>>();
        let key = (
            profile.declaration,
            Arc::as_ptr(&profile.sources) as usize,
            format!("{:?}", profile.inputs),
            profile.issues.clone(),
            profile.slot_issues.clone(),
        );
        let group = *ids.entry(key).or_insert_with(|| {
            let id = groups.len();
            groups.push(InputGroup {
                representative: index,
                members: Vec::new(),
                sources: Arc::clone(&profile.sources),
                inputs,
                signature,
            });
            id
        });
        groups[group].members.push(index);
        memberships.push(group);
    }
    (groups, memberships)
}

impl Candidates {
    /// Add at most one independently addressable mixed sampled artifact per
    /// source nominated by the same archive stage pass. These jobs borrow
    /// the ordinary candidate compiler and never imply live row membership.
    pub fn append_mixed_sampled(
        &mut self,
        root: &Path,
        originals: &[[u8; 32]],
        target: CpuPreparationTarget,
        progress: impl FnMut(usize, usize) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.append_originals(
            root,
            originals,
            target,
            OriginalVariant::MixedSampled,
            progress,
        )
    }

    pub fn append_guarded_constants(
        &mut self,
        root: &Path,
        originals: &[[u8; 32]],
        target: CpuPreparationTarget,
        progress: impl FnMut(usize, usize) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.append_originals(
            root,
            originals,
            target,
            OriginalVariant::GuardedConstants,
            progress,
        )
    }

    fn append_originals(
        &mut self,
        root: &Path,
        originals: &[[u8; 32]],
        target: CpuPreparationTarget,
        kind: OriginalVariant,
        mut progress: impl FnMut(usize, usize) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for (index, &original) in originals.iter().enumerate() {
            if index % 32 == 0 {
                progress(index, originals.len())?;
            }
            let source = n::Source::load_original(root, &original)?;
            let spec = match kind {
                OriginalVariant::MixedSampled => Some(
                    target
                        .original_domain(&source, n::CanonicalSampledDomain::FloatAndUint2D)?
                        .ok_or("nominated archive stage has no mixed sampled domain")?,
                ),
                OriginalVariant::GuardedConstants => target.original_guarded_constants(&source)?,
            };
            let Some(spec) = spec else { continue };
            if !spec.images.is_empty() && !spec.runtime_sampled_images {
                continue;
            }
            let identity = n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?;
            self.jobs.push(Job {
                identity,
                variants: vec![Variant {
                    original,
                    spec,
                    profiles: Vec::new(),
                }],
                original_variant: Some(kind),
            });
        }
        progress(originals.len(), originals.len())
    }

    pub fn new(
        root: &Path,
        inventory: Option<Inventory>,
        target: CpuPreparationTarget,
        device: Option<graphics::Device>,
        mut progress: impl FnMut(usize, usize) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let Some(inventory) = inventory else {
            return Ok(Self::default());
        };
        let (input_groups, memberships) = input_groups(&inventory.profiles);
        let mut result = Self {
            identity: Some(inventory.identity),
            metadata: metadata::Metadata::new(&inventory, &input_groups, &memberships),
            ..Self::default()
        };
        let mut sources: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
        for (id, group) in input_groups.iter().enumerate() {
            let profile = &inventory.profiles[group.representative];
            if !profile.issues.is_empty() || group.sources.is_empty() {
                result.metadata.skip(
                    None,
                    &[id],
                    "profile",
                    "missing or invalid source-linked asset profile",
                );
                continue;
            }
            for original in group.sources.iter() {
                sources.entry(*original).or_default().push(id);
            }
        }
        let total = sources.len();
        result.metadata.counts.unique_sources = total;
        result.metadata.counts.source_group_pairs = sources.values().map(Vec::len).sum();
        let mut jobs: BTreeMap<[u8; 32], Job> = BTreeMap::new();
        for (index, (original, groups)) in sources.into_iter().enumerate() {
            if index % 32 == 0 {
                progress(index, total)?;
            }
            result.metadata.counts.source_loads += 1;
            let source = match n::Source::load_original(root, &original) {
                Ok(source) => source,
                Err(error) => {
                    result
                        .metadata
                        .skip(Some(original), &groups, "source-load", &error);
                    continue;
                }
            };
            result.metadata.counts.source_analyses += 1;
            let prepared = match n::AssetVertexSource::new(&source) {
                Ok(prepared) => prepared,
                Err(error) => {
                    result.metadata.skip(
                        Some(original),
                        &groups,
                        "source-analysis",
                        &error.to_string(),
                    );
                    continue;
                }
            };
            let mut signatures: BTreeMap<&[u8], Vec<usize>> = BTreeMap::new();
            for id in groups {
                signatures
                    .entry(&input_groups[id].signature)
                    .or_default()
                    .push(id);
            }
            let mut variants: BTreeMap<[u8; 32], Variant> = BTreeMap::new();
            let mut rejections: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            let mut common = None;
            let mut common_groups = Vec::new();
            let project = |types| -> Result<_, String> {
                let (widths, sampled_limit) =
                    device.ok_or("missing execution-device vertex subgroup")?;
                let subgroup_size = widths[0];
                let spec = prepared
                    .specialization(
                        types,
                        n::VertexDevice {
                            subgroup_size,
                            dynamic_texture_offsets: target.dynamic_texture_offsets,
                            cooperative_matrix: target.cooperative_matrix,
                            preserved_float16: target.preserved_float16,
                            shader_fma: target.shader_fma,
                            denorm_flush_32: target.denorm_flush_32,
                        },
                    )
                    .map_err(|e| e.to_string())?;
                if !spec.images.is_empty() && sampled_limit == 0 {
                    return Err(
                        "image-using vertex candidate requires runtime sampled descriptor arrays"
                            .into(),
                    );
                }
                let spec = target.project_native(&source, spec, subgroup_size, sampled_limit)?;
                let key = n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?;
                Ok((spec, key))
            };
            for (signature, groups) in signatures.into_values().enumerate() {
                if signature != 0 && signature % 128 == 0 {
                    progress(index, total)?;
                }
                let inputs = &input_groups[groups[0]].inputs;
                result.metadata.counts.input_analyses += 1;
                let candidate = (|| -> Result<_, String> {
                    let types = prepared.check_inputs(inputs).map_err(|e| e.to_string())?;
                    if target.canonical_vertex_inputs {
                        // The execution device removes all typed input rows.
                        // Every admitted profile shares this exact source key;
                        // its asset coverage still requires the check above.
                        common
                            .get_or_insert_with(|| project([None; 32]))
                            .as_ref()
                            .map_err(Clone::clone)?;
                        Ok(None)
                    } else {
                        project(types).map(Some)
                    }
                })();
                match candidate {
                    Ok(Some((spec, key))) => {
                        result.metadata.admit(&groups);
                        variants
                            .entry(key)
                            .or_insert_with(|| Variant {
                                original,
                                spec,
                                profiles: Vec::new(),
                            })
                            .profiles
                            .extend(groups);
                    }
                    Ok(None) => {
                        result.metadata.admit(&groups);
                        common_groups.extend(groups);
                    }
                    Err(detail) => {
                        result.metadata.counts.rejected_input_signatures += 1;
                        rejections.entry(detail).or_default().extend(groups);
                    }
                }
            }
            if let Some(Ok((spec, key))) = common {
                variants.insert(
                    key,
                    Variant {
                        original,
                        spec,
                        profiles: common_groups,
                    },
                );
            }
            for (detail, groups) in rejections {
                result
                    .metadata
                    .skip(Some(original), &groups, "input-analysis", &detail);
            }
            for (identity, variant) in variants {
                jobs.entry(identity)
                    .or_insert_with(|| Job {
                        identity,
                        variants: Vec::new(),
                        original_variant: None,
                    })
                    .variants
                    .push(variant);
            }
        }
        progress(total, total)?;
        result.jobs = jobs.into_values().collect();
        result.metadata.counts.canonical_candidates = result.jobs.len();
        eprintln!(
            "nvn: asset vertex inventory profiles={} input_groups={} source_group_pairs={} source_analyses={} input_analyses={} canonical_candidates={} shared_rejections={}; declared candidates, not selected draws",
            inventory.profiles.len(),
            input_groups.len(),
            result.metadata.counts.source_group_pairs,
            result.metadata.counts.source_analyses,
            result.metadata.counts.input_analyses,
            result.jobs.len(),
            result.metadata.rejections.len()
        );
        Ok(result)
    }
}
