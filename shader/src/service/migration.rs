//! Owning version invalidation of derived source manifests, never game data.
//! Schema 2 requires retained originals and exact full-answer source recipes.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use super::error::ServiceError;
use super::input::{StoredInput, read_input};
use super::state::State;
use crate::ampere::provenance;

const VERSION: &[u8] = b"2\n";
const FILE: &str = "source-manifest.version";

struct Candidate {
    path: PathBuf,
    native: Option<([u8; 32], usize)>,
    malformed: bool,
    c1_valid: bool,
    variant: bool,
}

fn candidate(path: PathBuf, input: Option<StoredInput>, variant: bool) -> Candidate {
    let Some(input) = input else {
        return Candidate {
            path,
            native: None,
            malformed: true,
            c1_valid: false,
            variant,
        };
    };
    let native = (input.control.get(0x858..0x860) == Some(b"DKRBANK1")).then(|| {
        (
            provenance::portable_key(&input.control, &input.code),
            input.control.len() + input.code.len(),
        )
    });
    let at = crate::request::u32_at(&input.control, 0x700) as usize;
    let c1_valid = native.is_none() || input.code.get(at..) == Some(input.c1.as_slice());
    Candidate {
        path,
        native,
        malformed: false,
        c1_valid,
        variant,
    }
}

pub(crate) fn run(state: &mut State) -> Result<(), ServiceError> {
    if state.source_manifest_current {
        return Ok(());
    }
    if state.cache_dir.as_os_str().is_empty() {
        return Err(ServiceError::NoCache);
    }
    let fail = |why| ServiceError::PreparationFailed(why);
    let path = state.cache_dir.join(FILE);
    match fs::read(&path) {
        Ok(version) if version == VERSION => {
            state.source_manifest_current = true;
            eprintln!(
                "shader: source manifest schema=2 coverage=current source-backed captures; retired historical cache coverage remains unknown"
            );
            return Ok(());
        }
        Ok(version) if version == b"1\n" => (),
        Ok(_) => {
            return Err(fail(
                "unsupported source manifest version; no cache files removed".into(),
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(fail(format!("read source manifest version: {e}"))),
    }

    // The native recipe owner supplies these tokens, without exposing its codec.
    // A missing/corrupt CURRENT exact dependency is an error, never an old-cache
    // invalidation candidate. V2 payloads are self-contained, not `.in` aliases.
    let mut protected = Vec::new();
    for token in &state.required_variants {
        let input = super::variants::read(&state.cache_dir, token)?;
        let item = candidate(PathBuf::new(), Some(input), true);
        if !item.c1_valid {
            return Err(fail(
                "current exact source has unproven native c1 override".into(),
            ));
        }
        protected.push((*token, item.native));
    }

    let mut candidates = Vec::new();
    for id in super::manifest::known_inputs(&state.cache_dir)? {
        candidates.push(candidate(
            super::input::input_path(&state.cache_dir, &id),
            read_input(&state.cache_dir, &id),
            false,
        ));
    }
    for token in super::variants::known(&state.cache_dir)? {
        if state.required_variants.contains(&token) {
            continue;
        }
        let path = state
            .cache_dir
            .join("variants")
            .join(format!("{}.variant", crate::identity::hex_encode(&token)));
        candidates.push(candidate(
            path,
            super::variants::read(&state.cache_dir, &token).ok(),
            true,
        ));
    }
    let root = state.cache_dir.join("native-source");
    let mut all = candidates
        .iter()
        .filter_map(|c| c.native)
        .collect::<HashMap<_, _>>();
    all.extend(protected.iter().filter_map(|(_, source)| *source));
    let wanted = all
        .iter()
        .filter(|(key, _)| !provenance::has_origin(&root, key))
        .map(|(key, size)| (*key, *size))
        .collect::<HashMap<_, _>>();
    if root.try_exists().map_err(|e| fail(e.to_string()))? {
        provenance::index_legacy(&root, &wanted).map_err(fail)?;
    }
    let mut backed = HashMap::new();
    let mut retired_links = 0;
    for key in all.keys() {
        let (available, removed) = provenance::prune_unbacked_links(&root, key).map_err(fail)?;
        backed.insert(*key, available);
        retired_links += removed;
    }
    for (token, source) in &protected {
        if source.is_some_and(|(key, _)| !backed[&key]) {
            return Err(fail(format!(
                "current exact variant {} has no retained original native producer; protected source preserved, NOT ready",
                crate::identity::hex_encode(token)
            )));
        }
    }

    let mut retired_inputs = 0;
    let mut retired_variants = 0;
    let mut retained = protected.len();
    for item in candidates {
        let obsolete =
            item.malformed || !item.c1_valid || item.native.is_some_and(|(key, _)| !backed[&key]);
        if obsolete {
            fs::remove_file(&item.path).map_err(|e| {
                fail(format!(
                    "invalidate obsolete derived source {}: {e}",
                    item.path.display()
                ))
            })?;
            if item.variant {
                retired_variants += 1;
            } else {
                retired_inputs += 1;
            }
        } else {
            retained += 1;
        }
    }
    for directory in [state.cache_dir.join("in"), state.cache_dir.join("variants")] {
        if directory.try_exists().map_err(|e| fail(e.to_string()))? {
            fs::File::open(directory)
                .and_then(|f| f.sync_all())
                .map_err(|e| fail(e.to_string()))?;
        }
    }
    fs::create_dir_all(&state.cache_dir).map_err(|e| fail(e.to_string()))?;
    if !super::pair::write_atomic(&path, VERSION) {
        return Err(fail("persist current source manifest version".into()));
    }
    fs::File::open(&state.cache_dir)
        .and_then(|f| f.sync_all())
        .map_err(|e| fail(e.to_string()))?;
    state.source_manifest_current = true;
    state.stored_inputs.clear();
    state.stored_variants.clear();
    state.provenance_indexed = false;
    state.rebased_sources.clear();
    eprintln!(
        "shader: source manifest schema=1->2 legacy coverage RESET/UNKNOWN retired_inputs={retired_inputs} retired_variants={retired_variants} retired_unbacked_links={retired_links} retained_sources={retained} protected_exact_variants={}; originals/current exact captures preserved; no historical mapping or coverage completeness claimed",
        protected.len()
    );
    Ok(())
}
