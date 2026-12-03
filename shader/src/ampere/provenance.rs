//! Checked original guest programs, shared by archive discovery and direct compilation.

use crate::sha256::sha256;
use std::{
    fs,
    io::Read,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

const ORIGINAL: &[u8; 8] = b"TKNOR001";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub const ARCHIVE_STAGE_PASS: &str = "archive-stage-pass.receipt";

pub(crate) fn invalidate_stage_pass(root: &Path) -> Result<(), String> {
    match fs::remove_file(root.join(ARCHIVE_STAGE_PASS)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("invalidate archive stage pass: {error}")),
    }
}

/// Publishing an immutable new key is additive; replacing a retained key can
/// revoke a completed archive stage pass. Invalidate before the replacement so
/// interruption cannot resurrect the old witness. The profile owner excludes
/// pruning and pass publication while worker writes are in flight.
pub(crate) fn publish_stage_product(root: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(_) => invalidate_stage_pass(root)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(format!("stat {}: {error}", path.display())),
    }
    atomic(path, bytes)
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
    let data = encode_original(source, control, code, task)?;
    if let Some(stored) = crate::archive::store::read_original(root, source)? {
        if stored != data {
            return Err("original native archive and live source bytes conflict".into());
        }
        return Ok(());
    }
    let path = original_path(root, source);
    if read(&path).is_ok_and(|old| old == data) {
        return Ok(());
    }
    publish_stage_product(root, &path, &data)
}

/// Serialize the digest already computed by the producer over these same
/// declared spans. The checked consumer independently validates persisted bytes.
pub(crate) fn encode_original(
    source: &[u8; 32],
    control: &[u8],
    code: &[u8],
    task: Option<(&[u8], u64)>,
) -> Result<Vec<u8>, String> {
    let (control, code) = super::source_parts(control, code)
        .map_err(|error| format!("original native declared spans: {error:?}"))?;
    let task = if super::native_kind(control).is_some() {
        task
    } else {
        None
    };
    let extent = 104 + control.len() + code.len() + task.map_or(0, |(c, _)| c.len());
    if extent as u64 > MAX_BYTES {
        return Err("original native source too large".into());
    }
    let mut data = Vec::with_capacity(extent);
    data.extend_from_slice(ORIGINAL);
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
    let checksum = sha256(&data);
    data.extend_from_slice(&checksum);
    Ok(data)
}

type Original<'a> = (&'a [u8], &'a [u8], Option<(&'a [u8], u64)>);

pub(crate) fn load_original(
    root: &Path,
    source: &[u8; 32],
) -> Result<(Vec<u8>, Vec<u8>, Option<(Vec<u8>, u64)>), String> {
    let data = match crate::archive::store::read_original(root, source)? {
        Some(data) => data,
        None => read(&original_path(root, source))?,
    };
    let (control, code, task) = checked_original(&data, source).map_err(|error| {
        format!(
            "original native source {}: {error}",
            crate::identity::hex_encode(source)
        )
    })?;
    Ok((
        control.to_vec(),
        code.to_vec(),
        task.map(|(c, id)| (c.to_vec(), id)),
    ))
}

fn checked_original<'a>(data: &'a [u8], source: &[u8; 32]) -> Result<Original<'a>, String> {
    if data.len() < 32 || data.len() as u64 > MAX_BYTES {
        return Err("original native provenance size".into());
    }
    let end = data.len() - 32;
    if sha256(&data[..end]) != data[end..] {
        return Err("original native provenance checksum".into());
    }
    original_data(&data[..end], source)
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
