//! Complete preparation of real captured requests through the live worker pool.

use std::collections::HashSet;
use std::sync::Arc;

use super::error::ServiceError;
use super::preparation::{self, Dependency};
use super::state::{Shared, lock};
use crate::types::{InputId, TranslatedShader};

pub(crate) fn prepare_input(
    shared: &Arc<Shared>,
    id: InputId,
) -> Result<TranslatedShader, ServiceError> {
    prepare_inputs(shared, &[id])?
        .pop()
        .ok_or_else(|| ServiceError::PreparationFailed("missing prepared input".into()))
}

pub(crate) fn prepare_inputs(
    shared: &Arc<Shared>,
    ids: &[InputId],
) -> Result<Vec<TranslatedShader>, ServiceError> {
    preparation::run(
        shared,
        ids.iter().copied().map(Dependency::Input).collect(),
        true,
        &mut |_, _| Ok(()),
    )
}

pub(crate) fn prepare_variants(
    shared: &Arc<Shared>,
    variants: &[[u8; 32]],
) -> Result<Vec<TranslatedShader>, ServiceError> {
    preparation::run(
        shared,
        variants.iter().copied().map(Dependency::Variant).collect(),
        true,
        &mut |_, _| Ok(()),
    )
}

pub(crate) fn run(shared: &Arc<Shared>) -> Result<Vec<TranslatedShader>, ServiceError> {
    run_with_progress(shared, &mut |_, _| Ok(()))
}

pub(crate) fn run_with_progress(
    shared: &Arc<Shared>,
    progress: &mut dyn FnMut(usize, usize) -> Result<(), ServiceError>,
) -> Result<Vec<TranslatedShader>, ServiceError> {
    let (ids, variants) = {
        let mut state = lock(shared);
        super::migration::run(&mut state)?;
        (
            super::manifest::known_inputs(&state.cache_dir)?,
            super::variants::known(&state.cache_dir)?,
        )
    };
    eprintln!(
        "shader: source manifest known_requests={} full_answer_variants={} scope=all-current-captured-stages; unseen states are not enumerated",
        ids.len(),
        variants.len()
    );
    let mut dependencies = ids.into_iter().map(Dependency::Input).collect::<Vec<_>>();
    dependencies.extend(variants.into_iter().map(Dependency::Variant));
    let mut seen = HashSet::new();
    let prepared = preparation::run(shared, dependencies, true, progress)?;
    // Do not retain six compiler GC heaps while the next phase fans out native
    // driver jobs. Its exact source dependencies are already cached above.
    super::translate::stop_workers(shared, false, false);
    Ok(prepared
        .into_iter()
        .filter(|shader| seen.insert(shader.cache_key))
        .collect())
}
