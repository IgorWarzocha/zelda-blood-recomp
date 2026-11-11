//! Rebuild captured native variants from their real producer, not old lowering.

use super::error::ServiceError;
use super::input::{StoredInput, read_input};
use super::state::State;
use crate::ampere::provenance;
use crate::types::Stage;

fn native(input: &StoredInput) -> bool {
    input.control.get(0x858..0x860) == Some(b"DKRBANK1")
}

pub(crate) fn index(state: &mut State) -> Result<(), ServiceError> {
    if state.provenance_indexed {
        return Ok(());
    }
    super::migration::run(state)?;
    let root = state.cache_dir.join("native-source");
    for id in super::manifest::known_inputs(&state.cache_dir)? {
        let input = read_input(&state.cache_dir, &id).ok_or_else(|| {
            ServiceError::PreparationFailed(
                "malformed captured source during native provenance indexing".into(),
            )
        })?;
        if !native(&input) {
            continue;
        }
        let portable = provenance::portable_key(&input.control, &input.code);
        if !provenance::has_origin(&root, &portable) {
            return Err(ServiceError::PreparationFailed(format!(
                "current source manifest input {} lost native provenance; restore its retained original, NOT ready",
                crate::identity::hex_encode(id.as_bytes())
            )));
        }
    }
    state.provenance_indexed = true;
    Ok(())
}

pub(crate) fn input(state: &mut State, input: &mut StoredInput) -> Result<(), ServiceError> {
    if !native(input) {
        return Ok(());
    }
    index(state)?;
    let portable = provenance::portable_key(&input.control, &input.code);
    if !state.rebased_sources.contains_key(&portable) {
        let current = provenance::rehydrate(&state.cache_dir.join("native-source"), &portable)
            .map_err(ServiceError::PreparationFailed)?;
        let changed = current.control != input.control || current.code != input.code;
        eprintln!(
            "shader: captured native source portable={} provenance={} changed={changed}",
            crate::identity::hex_encode(&portable),
            env!("ZELDA_AMPERE_ID")
        );
        state.rebased_sources.insert(portable, current);
    }
    let current = &state.rebased_sources[&portable];
    let old_at = crate::request::u32_at(&input.control, 0x700) as usize;
    if input.code.get(old_at..) != Some(input.c1.as_slice()) {
        return Err(ServiceError::PreparationFailed(
            "captured native c1 override lacks original-native constant provenance".into(),
        ));
    }
    let c1_at = crate::request::u32_at(&current.control, 0x700) as usize;
    input.c1 = current
        .code
        .get(c1_at..)
        .ok_or_else(|| ServiceError::PreparationFailed("current native c1 range".into()))?
        .to_vec();
    input.control.clone_from(&current.control);
    input.code.clone_from(&current.code);
    if input.stage == Stage::Compute {
        // These answers are derived by the live NVN compute boundary from the
        // lowered control; texture/format answers remain the captured values.
        for (i, local) in input.answers.local.iter_mut().enumerate() {
            *local = u16::try_from(crate::request::u32_at(&input.control, 0x748 + i * 4)).map_err(
                |_| ServiceError::PreparationFailed("current native workgroup size".into()),
            )?;
        }
        if input.control.get(0x860..0x864) == Some(b"DKC1") {
            input.answers.shared_bytes = crate::request::u32_at(&input.control, 0x868);
        }
    }
    Ok(())
}
