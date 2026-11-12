//! Sampler directories remain independent of typed texture cardinality.
use super::*;
use std::collections::BTreeSet;

impl Executor {
    pub(super) fn native_sampler_plan(
        &mut self,
        runtime: &Runtime,
        stage: n::Stage,
        plan: &mut Plan,
        sampler_ids: BTreeSet<u32>,
        dynamic_sampler: bool,
        null_sampler: bool,
    ) -> Result<(), Error> {
        if dynamic_sampler || !sampler_ids.is_empty() {
            if let Some(pool) = self.images.sampler_pool {
                let candidates: Vec<_> = if dynamic_sampler {
                    self.native_directories
                        .resolve(runtime, pool)?
                        .iter()
                        .filter_map(|&(id, value)| match value {
                            Value::Sampler(parameters) => Some((id, Some(parameters))),
                            _ => None,
                        })
                        .collect()
                } else {
                    sampler_ids.into_iter().map(|id| (id, None)).collect()
                };
                for (id, registered) in candidates {
                    if id >= pool.count {
                        continue;
                    }
                    let parameters = if let Some(parameters) = registered {
                        Some(parameters)
                    } else {
                        let key = runtime.descriptor_key(pool, id)?;
                        runtime.descriptors.get(&key).and_then(|registration| {
                            match registration.value {
                                Value::Sampler(parameters) => Some(parameters),
                                _ => None,
                            }
                        })
                    };
                    if let Some(parameters) = parameters {
                        plan.sampler_entries.push((id, Some(parameters)));
                    }
                }
            }
            if null_sampler && !plan.sampler_entries.iter().any(|entry| entry.0 == 0) {
                // An explicit null sampled image cannot observe sampler state.
                // Supply the real sampler Vulkan requires, not a dummy image
                // or a substitute for any missing nonzero guest descriptor.
                plan.sampler_entries.push((0, None));
            }
            if !plan.sampler_entries.is_empty() {
                plan.samplers.push(n::SamplerBinding {
                    binding: stage.native_index() as u32 * n::IMAGE_BINDING_STRIDE + 255,
                    count: u32::try_from(plan.sampler_entries.len())
                        .map_err(|_| Error::Argument)?,
                    address_modes: plan
                        .sampler_entries
                        .iter()
                        .map(|(_, parameters)| {
                            parameters.as_ref().map_or([7; 3], |parameters| {
                                [parameters[2], parameters[3], parameters[4]]
                            })
                        })
                        .collect(),
                });
            }
        }
        Ok(())
    }
}
