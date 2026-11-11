//! SPIR-V / reflection pairs and `.use` masks.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::state::{Entry, State};
use crate::identity::{self, UseMask};
use crate::reflect::{self, ReflectFlags, ReflectHost};
use crate::types::{CacheKey, InputId, TranslatedShader};

pub(crate) fn read_pair(
    state: &State,
    key: &CacheKey,
    input: InputId,
    flags: ReflectFlags,
) -> Option<Entry> {
    let res = fs::read(pair_path(&state.cache_dir, key, "res.json")).ok()?;
    let spirv = fs::read(pair_path(&state.cache_dir, key, "spv")).ok()?;
    let host = ReflectHost {
        geometry_subgroup: state.geometry_subgroup,
        matrix_max_shared: state.matrix_max_shared.unwrap_or(0),
    };
    let reflection = reflect::parse_shader(&res, &spirv, &host, flags)?;
    Some(Entry {
        use_mask: reflection.use_mask,
        geometry_skip: reflection.geometry_skip,
        geometry_source_passthrough: reflection.geometry_source_passthrough,
        shader: TranslatedShader {
            cache_key: *key,
            input_id: input,
            source_variant: [0; 32],
            stage: reflection.stage,
            spirv: reflection.spirv,
            uniform_buffers: reflection.uniform_buffers,
            storage_buffers: reflection.storage_buffers,
            textures: reflection.textures,
            images: reflection.images,
            inputs: reflection.inputs,
            outputs: reflection.outputs,
            fragment_output_map: reflection.fragment_output_map,
            local_size: reflection.local_size,
            geometry: reflection.geometry,
            mesh: reflection.mesh,
            c0: reflection.c0,
            requires_cooperative_matrix: reflection.requires_cooperative_matrix,
            slot_mask: reflection.use_mask.slots,
        },
    })
}

pub(crate) fn rename_pair(dir: &Path, from: &CacheKey, to: &CacheKey) -> bool {
    let spv = fs::rename(pair_path(dir, from, "spv"), pair_path(dir, to, "spv")).is_ok();
    let res = fs::rename(
        pair_path(dir, from, "res.json"),
        pair_path(dir, to, "res.json"),
    )
    .is_ok();
    spv && res
}

pub(crate) fn pair_path(dir: &Path, key: &CacheKey, ext: &str) -> PathBuf {
    dir.join(format!("{}.{ext}", identity::hex_encode(key.as_bytes())))
}

pub(crate) fn recall_use(state: &mut State, code_hash: &[u8; 32]) -> Option<UseMask> {
    if let Some(mask) = state.uses.get(code_hash) {
        return Some(*mask);
    }
    let path = use_path(&state.cache_dir, &state.identity, code_hash);
    let bytes = fs::read(path).ok()?;
    if bytes.len() < 20 {
        return None;
    }
    let word = |index| read_u32(&bytes, index);
    if word(0) != Some(identity::USE_MAGIC) || word(1) != Some(identity::USE_VERSION) {
        return None;
    }
    let mask = UseMask {
        slots: word(2)?,
        attrs: word(3)?,
        fouts: word(4)?,
    };
    state.uses.insert(*code_hash, mask);
    Some(mask)
}

pub(crate) fn write_use(state: &State, code_hash: &[u8; 32], mask: UseMask) {
    let mut bytes = Vec::with_capacity(20);
    for word in [
        identity::USE_MAGIC,
        identity::USE_VERSION,
        mask.slots,
        mask.attrs,
        mask.fouts,
    ] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    let path = use_path(&state.cache_dir, &state.identity, code_hash);
    let _ = write_atomic(&path, &bytes);
}

pub(crate) fn read_u32(bytes: &[u8], index: usize) -> Option<u32> {
    let start = index * 4;
    let chunk = bytes.get(start..start + 4)?;
    Some(u32::from_le_bytes(chunk.try_into().ok()?))
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> bool {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = PathBuf::from(format!(
        "{}.tmp-{}-{}",
        path.display(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if fs::write(&tmp, bytes).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, path).is_ok() {
        true
    } else {
        let _ = fs::remove_file(&tmp);
        false
    }
}

pub(crate) fn path_text(path: &Path) -> String {
    path.to_str()
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub(crate) fn use_path(dir: &Path, identity_bytes: &[u8; 32], code_hash: &[u8; 32]) -> PathBuf {
    let name = identity::use_name(identity_bytes, code_hash);
    dir.join(format!("{}.use", identity::hex_encode(&name)))
}
