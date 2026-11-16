//! Predict one compiler input from observed stage/image schemas. Predictions
//! are not observed requests, resource facts or executable readiness receipts.
use super::*;
use crate::native::artifact_codec::Codec;
use std::collections::{BTreeMap, HashSet};

struct Template {
    specialization: Specialization,
    observations: usize,
}

/// A source registration has immutable code before its first draw has bindings.
/// This index proposes one previously observed specialization shape. Ordinary
/// compilation keys still qualify every actual consumer, so a wrong prediction
/// can waste preparation work but cannot substitute guessed runtime state.
#[derive(Default)]
pub struct ObservedTemplates {
    sources: HashSet<[u8; 32]>,
    schemas: BTreeMap<Vec<u8>, BTreeMap<Vec<u8>, Template>>,
}

impl ObservedTemplates {
    pub fn sources(&self) -> usize {
        self.sources.len()
    }

    pub fn schemas(&self) -> usize {
        self.schemas.len()
    }

    /// Learn only actual complete requests. Speculative candidates must not
    /// train this catalogue or enter the observed-request persistence inventory.
    pub fn observe(
        &mut self,
        source: &Source,
        specialization: &Specialization,
    ) -> Result<bool, CompileFailure> {
        if specialization.fault_capture {
            return Ok(false);
        }
        let Some((schema, instructions)) = schema(source)? else {
            return Ok(false);
        };
        let mut specialization =
            artifact_store::specialization(source, specialization)?.into_owned();
        for binding in &mut specialization.images {
            for instruction in &mut binding.instructions {
                let Ok(index) = instructions.binary_search(instruction) else {
                    // A retained request can describe a broader, unused binding.
                    // It remains valid for ordinary compilation, not this donor.
                    return Ok(false);
                };
                *instruction = index as u32;
            }
        }
        let mut key = Vec::new();
        specialization.put(&mut key);
        let template = self
            .schemas
            .entry(schema)
            .or_default()
            .entry(key)
            .or_insert(Template {
                specialization,
                observations: 0,
            });
        template.observations = template.observations.saturating_add(1);
        self.sources.insert(source.identity());
        Ok(true)
    }

    /// Return at most one candidate for an unobserved immutable source. The
    /// caller replaces execution-device facts and uses normal checked products.
    pub fn predict(&self, source: &Source) -> Result<Option<Specialization>, CompileFailure> {
        if self.sources.contains(&source.identity()) {
            return Ok(None);
        }
        let Some((schema, instructions)) = schema(source)? else {
            return Ok(None);
        };
        let Some(templates) = self.schemas.get(&schema) else {
            return Ok(None);
        };
        let Some((_, template)) =
            templates
                .iter()
                .max_by(|(left_key, left), (right_key, right)| {
                    left.observations
                        .cmp(&right.observations)
                        .then_with(|| right_key.cmp(left_key))
                })
        else {
            return Ok(None);
        };
        let mut spec = template.specialization.clone();
        for binding in &mut spec.images {
            for instruction in &mut binding.instructions {
                let Some(&offset) = instructions.get(*instruction as usize) else {
                    return Ok(None);
                };
                *instruction = offset;
            }
        }
        Ok(Some(spec))
    }
}

fn schema(source: &Source) -> Result<Option<(Vec<u8>, Vec<u32>)>, CompileFailure> {
    let info = source.info()?;
    // Geometry, tessellation and task/mesh have additional linkage/patch facts.
    // Their exact requests retain the existing preparation path.
    if !matches!(info.stage, Stage::Vertex | Stage::Fragment) {
        return Ok(None);
    }
    let analysis = source.analysis()?;
    let mut uses = analysis.images.clone();
    uses.sort_by_key(|usage| usage.instruction);
    if uses
        .windows(2)
        .any(|pair| pair[0].instruction == pair[1].instruction)
    {
        return Ok(None);
    }
    let mut key = vec![info.stage.native_index() as u8];
    let mut instructions = Vec::with_capacity(uses.len());
    for mut usage in uses {
        instructions.push(usage.instruction);
        usage.instruction = 0;
        // These operands select live descriptors. They do not change a donor's
        // type shape. Keep the operand class and uniformity, never its address.
        usage.handle = match usage.handle {
            ImageHandle::Constant { .. } => ImageHandle::Constant { bank: 0, byte: 0 },
            ImageHandle::Register { uniform, .. } => ImageHandle::Register { index: 0, uniform },
        };
        usage.put(&mut key);
    }
    Ok(Some((key, instructions)))
}
