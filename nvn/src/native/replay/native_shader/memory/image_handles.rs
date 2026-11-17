//! Handle discovery reads only exact readonly words, without issuing GPU work.
use super::*;
use std::collections::BTreeMap;

pub(in crate::native::replay::native_shader) fn resolve(
    executor: &mut Executor,
    runtime: &Runtime,
    source: &n::Source,
    analysis: &n::Analysis,
    banks: &mut Banks,
) -> Result<BTreeMap<u32, Option<u32>>, Error> {
    let mut result = BTreeMap::new();
    let Some(inputs) = banks.handle_inputs.clone() else {
        return Ok(result);
    };
    if !inputs.source(executor, runtime, source.identity())? {
        return Ok(result);
    }
    let revision = runtime
        .queued_input_revision()?
        .map(|(ticket, cpu, writes, _)| (ticket, cpu, writes));
    let cached_bounds = std::mem::take(&mut executor.native_scalar_bounds);
    let mut values = values::Words::new(
        executor,
        runtime,
        source,
        analysis.program,
        banks,
        None,
        cached_bounds,
    );
    values.image_inputs(&inputs);
    let outcome = (|| {
        let mut resolved = Vec::<(&n::ImageHandleValue, Option<u32>)>::new();
        for fact in &analysis.image_handle_sources {
            let value =
                if let Some((_, value)) = resolved.iter().find(|(old, _)| *old == &fact.value) {
                    *value
                } else {
                    let value = values.image_handle(&fact.value)?;
                    resolved.push((&fact.value, value));
                    value
                };
            // Source-CFG collection must agree even if a consumer was encountered
            // more than once. Conflicts retain the ordinary opaque directory.
            result
                .entry(fact.instruction)
                .and_modify(|old| {
                    if *old != value {
                        *old = None;
                    }
                })
                .or_insert(value);
        }
        if !inputs.current(executor, runtime)?
            || runtime
                .queued_input_revision()?
                .map(|(ticket, cpu, writes, _)| (ticket, cpu, writes))
                != revision
        {
            result.clear();
        }
        Ok(result)
    })();
    executor.native_scalar_bounds = values.into_bounds();
    outcome
}
