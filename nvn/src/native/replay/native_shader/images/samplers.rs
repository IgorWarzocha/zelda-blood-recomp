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
                let ids: Vec<_> = if dynamic_sampler {
                    self.native_directories
                        .resolve(runtime, pool)?
                        .iter()
                        .filter_map(|&(id, value)| matches!(value, Value::Sampler(_)).then_some(id))
                        .collect()
                } else {
                    sampler_ids.into_iter().collect()
                };
                for id in ids {
                    if id >= pool.count {
                        continue;
                    }
                    let key = runtime.descriptor_key(pool, id)?;
                    match runtime
                        .descriptors
                        .get(&key)
                        .map(|registration| registration.value)
                    {
                        Some(crate::native::descriptor_slot::Value::Sampler(parameters)) => {
                            plan.sampler_entries.push((id, Some(parameters)))
                        }
                        _ if dynamic_sampler => (),
                        _ => (),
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
