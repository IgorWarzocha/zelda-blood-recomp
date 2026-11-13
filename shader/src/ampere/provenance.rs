//! Durable original native programs and exact portable-output producer links.
//!
//! Compiler namespaces contain outputs, not original inputs. A captured `.in`
//! cannot be rebased merely by translating those historical portable bytes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Cache, Program, disk};
use crate::sha256::sha256;

const ORIGINAL: &[u8; 8] = b"TKNOR001";
const ORIGIN: &[u8; 8] = b"TKNOP001";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) fn portable_key(control: &[u8], code: &[u8]) -> [u8; 32] {
    let mut bytes = Vec::with_capacity(control.len() + code.len() + 16);
    for source in [control, code] {
        bytes.extend_from_slice(&(source.len() as u64).to_le_bytes());
        bytes.extend_from_slice(source);
    }
    sha256(&bytes)
}

pub(crate) fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(path.parent().ok_or("native provenance parent")?)
        .map_err(|e| format!("create {}: {e}", path.display()))?;
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, bytes)
        .and_then(|_| fs::rename(&tmp, path))
        .map_err(|e| format!("persist {}: {e}", path.display()))
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_BYTES {
        return Err(format!(
            "native provenance exceeds ingestion size: {}",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() < 32 || bytes.len() as u64 > MAX_BYTES {
        return Err(format!("native provenance size: {}", path.display()));
    }
    let end = bytes.len() - 32;
    if sha256(&bytes[..end]) != bytes[end..] {
        return Err(format!("native provenance checksum: {}", path.display()));
    }
    bytes.truncate(end);
    Ok(bytes)
}

pub(crate) fn original_path(root: &Path, source: &[u8; 32]) -> std::path::PathBuf {
    root.join("originals")
        .join(format!("{}.source", crate::identity::hex_encode(source)))
}

pub(crate) fn remember_original(
    root: &Path,
    source: &[u8; 32],
    control: &[u8],
    code: &[u8],
    task: Option<(&[u8], u64)>,
) -> Result<(), String> {
    let (control, code) = super::source_parts(control, code)
        .map_err(|error| format!("original native declared spans: {error:?}"))?;
    let task = if super::native_kind(control).is_some() {
        task
    } else {
        None
    };
    if super::source_digest(control, code, task)
        .map_err(|error| format!("original native source identity: {error:?}"))?
        != *source
    {
        return Err("original native producer/source identity mismatch".into());
    }
    let mut data = ORIGINAL.to_vec();
    data.extend_from_slice(source);
    for n in [control.len(), code.len(), task.map_or(0, |(c, _)| c.len())] {
        data.extend_from_slice(&(n as u64).to_le_bytes());
    }
    data.extend_from_slice(&task.map_or(0, |(_, id)| id).to_le_bytes());
    data.extend_from_slice(control);
    data.extend_from_slice(code);
    if let Some((control, _)) = task {
        data.extend_from_slice(control);
    }
    if data.len() as u64 + 32 > MAX_BYTES {
        return Err("original native source too large".into());
    }
    let path = original_path(root, source);
    if read(&path).is_ok_and(|old| old == data) {
        return Ok(());
    }
    let checksum = sha256(&data);
    data.extend_from_slice(&checksum);
    atomic(&path, &data)
}

pub(super) fn associate(root: &Path, source: &[u8; 32], program: &Program) -> Result<(), String> {
    let portable = portable_key(&program.control, &program.code);
    let path = root
        .join("provenance")
        .join(crate::identity::hex_encode(&portable))
        .join(format!("{}.origin", crate::identity::hex_encode(source)));
    let mut data = ORIGIN.to_vec();
    data.extend_from_slice(&portable);
    data.extend_from_slice(source);
    if read(&path).is_ok_and(|old| old == data) {
        return Ok(());
    }
    let checksum = sha256(&data);
    data.extend_from_slice(&checksum);
    atomic(&path, &data)
}

pub(crate) fn has_origin(root: &Path, portable: &[u8; 32]) -> bool {
    fs::read_dir(
        root.join("provenance")
            .join(crate::identity::hex_encode(portable)),
    )
    .is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|entry| entry.path().extension().is_some_and(|s| s == "origin"))
    })
}

/// One-time migration of retained outputs. Links are admitted only after the
/// complete checksummed portable control/code equals a wanted captured source.
/// This cannot recover originals that were never captured; callers must report
/// that boundary, not guess by size, answers, names or instruction similarity.
pub(crate) fn index_legacy(root: &Path, wanted: &HashMap<[u8; 32], usize>) -> Result<(), String> {
    if wanted.is_empty() {
        return Ok(());
    }
    let sizes = wanted.values().copied().collect::<HashSet<_>>();
    let mut scanned = 0usize;
    let mut matched = HashSet::new();
    let namespaces = fs::read_dir(root).map_err(|e| format!("native output namespaces: {e}"))?;
    for namespace in namespaces {
        let namespace = namespace.map_err(|e| e.to_string())?;
        let name = namespace.file_name();
        if name
            .to_str()
            .and_then(crate::identity::parse_hex32)
            .is_none()
            || !namespace.file_type().map_err(|e| e.to_string())?.is_dir()
        {
            continue;
        }
        for entry in fs::read_dir(namespace.path()).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let Some(source) = name
                .to_str()
                .and_then(|s| s.strip_suffix(".native"))
                .and_then(crate::identity::parse_hex32)
            else {
                continue;
            };
            scanned += 1;
            let size = entry.metadata().map_err(|e| e.to_string())?.len();
            if size < 80 || !sizes.contains(&(size as usize - 80)) {
                continue;
            }
            let Some(program) = disk::read(&namespace.path(), &source) else {
                continue;
            };
            let portable = portable_key(&program.control, &program.code);
            if wanted.contains_key(&portable) {
                associate(root, &source, &program)?;
                matched.insert(portable);
            }
        }
    }
    eprintln!(
        "shader: native provenance migration scanned_outputs={scanned} exact_captured_sources={} unresolved={}",
        matched.len(),
        wanted.len() - matched.len()
    );
    Ok(())
}

fn current_source(root: &Path, source: &[u8; 32], cache: &mut Cache) -> Result<Program, String> {
    let data = read(&original_path(root, source)).map_err(|e| {
        format!(
            "original native {} required by current compiler: {e}; recapture required, NOT ready",
            crate::identity::hex_encode(source)
        )
    })?;
    let original = original_data(&data, source)?;
    if let Some(program) = disk::read(&disk::directory(root), source) {
        return Ok(program);
    }
    cache
        .lower(original.0, original.1, original.2)
        .map_err(|e| format!("current native lowering: {e:?}"))
}

type Original<'a> = (&'a [u8], &'a [u8], Option<(&'a [u8], u64)>);

pub(crate) fn load_original(
    root: &Path,
    source: &[u8; 32],
) -> Result<(Vec<u8>, Vec<u8>, Option<(Vec<u8>, u64)>), String> {
    let path = original_path(root, source);
    let data = read(&path)?;
    let (control, code, task) =
        original_data(&data, source).map_err(|error| format!("{error}: {}", path.display()))?;
    Ok((
        control.to_vec(),
        code.to_vec(),
        task.map(|(c, id)| (c.to_vec(), id)),
    ))
}

fn original_data<'a>(data: &'a [u8], source: &[u8; 32]) -> Result<Original<'a>, String> {
    if data.len() < 72 || &data[..8] != ORIGINAL || data[8..40] != *source {
        return Err("original native header/source identity".into());
    }
    let word = |at| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
    let control_len = usize::try_from(word(40)).map_err(|_| "native control length")?;
    let code_len = usize::try_from(word(48)).map_err(|_| "native code length")?;
    let task_len = usize::try_from(word(56)).map_err(|_| "native task length")?;
    let task_id = word(64);
    if control_len < 0xb7
        || code_len < 16
        || (task_len != 0 && task_len < 0x5e)
        || control_len
            .checked_add(code_len)
            .and_then(|n| n.checked_add(task_len))
            != Some(data.len() - 72)
        || (task_len == 0) != (task_id == 0)
    {
        return Err("original native spans/task".into());
    }
    let control = &data[72..72 + control_len];
    let code = &data[72 + control_len..72 + control_len + code_len];
    let task = (task_len != 0).then_some((&data[72 + control_len + code_len..], task_id));
    // TKNOR001 historically retained complete archive slices while its key
    // already used declared extents. The file checksum authenticates every
    // retained byte; validate the key against the producer's exact boundary.
    // This accepts those records without trusting padding as source identity.
    if super::source_digest(control, code, task)
        .map_err(|error| format!("original native declared source: {error:?}"))?
        != *source
    {
        return Err("original native source checksum identity".into());
    }
    let (control, code) = super::source_parts(control, code)
        .map_err(|error| format!("original native declared spans: {error:?}"))?;
    Ok((control, code, task))
}

/// Schema migration only: retire derived legacy producer links whose original
/// was never retained. Present-but-corrupt originals are errors, never pruned.
/// Return whether any durable, validated original producer remains.
pub(crate) fn prune_unbacked_links(
    root: &Path,
    portable: &[u8; 32],
) -> Result<(bool, usize), String> {
    let directory = root
        .join("provenance")
        .join(crate::identity::hex_encode(portable));
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((false, 0)),
        Err(e) => return Err(e.to_string()),
    };
    let mut backed = false;
    let mut removed = 0;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_none_or(|s| s != "origin") {
            continue;
        }
        let data = read(&path)?;
        if data.len() != 72 || &data[..8] != ORIGIN || data[8..40] != *portable {
            return Err("legacy native producer identity/checksum".into());
        }
        let source = data[40..72].try_into().unwrap();
        let original = original_path(root, &source);
        match fs::metadata(&original) {
            Ok(_) => {
                original_data(&read(&original)?, &source)?;
                backed = true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::remove_file(&path)
                    .map_err(|e| format!("invalidate {}: {e}", path.display()))?;
                removed += 1;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    if removed != 0 {
        fs::File::open(&directory)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
    }
    Ok((backed, removed))
}

pub(crate) fn rehydrate(root: &Path, portable: &[u8; 32]) -> Result<Program, String> {
    let directory = root
        .join("provenance")
        .join(crate::identity::hex_encode(portable));
    let entries = fs::read_dir(&directory).map_err(|e| format!(
        "no original native provenance for captured portable {}: {e}; original-source recapture required, NOT ready",
        crate::identity::hex_encode(portable)))?;
    let mut cache = Cache::default();
    cache.set_directory(root);
    let mut result: Option<Program> = None;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.path().extension().is_none_or(|s| s != "origin") {
            continue;
        }
        let data = read(&entry.path())?;
        if data.len() != 72 || &data[..8] != ORIGIN || data[8..40] != *portable {
            return Err("native portable producer identity".into());
        }
        let source = data[40..72].try_into().unwrap();
        let current = current_source(root, &source, &mut cache)?;
        if result
            .as_ref()
            .is_some_and(|old| old.control != current.control || old.code != current.code)
        {
            return Err("historically identical native producers diverge under current compiler; exact original recapture required".into());
        }
        result = Some(current);
    }
    result.ok_or_else(|| "captured native source has no producer; NOT ready".into())
}
