//! Exact native-source links without invoking the retired lowering boundary.
use super::Source;
use std::{fs, path::Path};

const MAGIC: &[u8; 8] = b"TKNDIR02";

pub(super) fn remember(root: &Path, source: &Source) -> Result<(), String> {
    let task_source = source.task.as_ref().filter(|task| !task.code().is_empty());
    if let Some(task) = task_source {
        remember(root, task)?;
    }
    let task = source
        .task
        .as_ref()
        .map(|task| {
            source
                .task_identity
                .map(|id| (task.control(), id))
                .ok_or_else(|| "paired task source has no native identity".to_owned())
        })
        .transpose()?;
    let identity = crate::ampere::source_digest(source.control(), source.code(), task)
        .map_err(|error| format!("original source identity: {error:?}"))?;
    let control_bytes = match u32::from_le_bytes(source.control()[0x30..0x34].try_into().unwrap()) {
        0 => 0xd8,
        count => count as usize,
    };
    let code_bytes = [0x38, 0x44]
        .into_iter()
        .map(|at| u32::from_le_bytes(source.control()[at..at + 4].try_into().unwrap()) as usize)
        .max()
        .unwrap();
    crate::ampere::provenance::remember_original(
        root,
        &identity,
        &source.control()[..control_bytes],
        &source.code()[..code_bytes],
        task,
    )?;
    let directory = root.join("native-direct");
    fs::create_dir_all(&directory)
        .map_err(|error| format!("create {}: {error}", directory.display()))?;
    let path = directory.join(format!(
        "{}.origin",
        crate::identity::hex_encode(&source.identity())
    ));
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&source.identity());
    bytes.extend_from_slice(&identity);
    bytes.extend_from_slice(&task_source.map_or([0; 32], |task| task.identity()));
    bytes.extend_from_slice(&crate::sha256::sha256(&bytes));
    if path.exists() {
        if fs::read(&path).map_err(|e| e.to_string())? == bytes {
            return Ok(());
        }
        return Err(format!(
            "native source identity conflict {}",
            path.display()
        ));
    }
    crate::ampere::provenance::atomic(&path, &bytes)
}

impl Source {
    /// Share exact immutable inputs and scalar validation cells, with private
    /// decoded analyses. A bounded input owner must not grow when its borrowers
    /// compile or inspect a paired task's complete instruction graph.
    pub fn fork_inputs(&self) -> Self {
        Self {
            control: std::sync::Arc::clone(&self.control),
            code: std::sync::Arc::clone(&self.code),
            task: self
                .task
                .as_ref()
                .map(|task| std::sync::Arc::new(task.fork_inputs())),
            task_identity: self.task_identity,
            identity: self.identity.clone(),
            original_identity: self.original_identity.clone(),
            scene_stage: self.scene_stage.clone(),
            decoded: std::sync::OnceLock::new(),
            info: self.info.clone(),
        }
    }

    pub fn load_native(root: &Path, identity: &[u8; 32]) -> Result<Self, String> {
        let (original, task_identity) = read_link(root, identity)?;
        let mut source = Self::load_original(root, &original)?;
        if task_identity != [0; 32] {
            source.task = Some(std::sync::Arc::new(Self::load_native(
                root,
                &task_identity,
            )?));
        }
        if source.identity() != *identity {
            return Err("native source rehydration identity mismatch".into());
        }
        Ok(source)
    }

    /// Exact immutable inputs needed to rehydrate this source on another CPU.
    pub fn native_files(
        root: &Path,
        identity: &[u8; 32],
    ) -> Result<Vec<std::path::PathBuf>, String> {
        Self::load_native(root, identity)?;
        let mut files = Vec::new();
        let mut pending = vec![*identity];
        while let Some(identity) = pending.pop() {
            let (original, task) = read_link(root, &identity)?;
            files.push(
                std::path::PathBuf::from("native-direct")
                    .join(format!("{}.origin", crate::identity::hex_encode(&identity))),
            );
            files.push(
                std::path::PathBuf::from("originals")
                    .join(format!("{}.source", crate::identity::hex_encode(&original))),
            );
            if task != [0; 32] {
                pending.push(task);
            }
        }
        files.sort();
        files.dedup();
        Ok(files)
    }
}

fn read_link(root: &Path, identity: &[u8; 32]) -> Result<([u8; 32], [u8; 32]), String> {
    let path = root
        .join("native-direct")
        .join(format!("{}.origin", crate::identity::hex_encode(identity)));
    let bytes = fs::read(&path).map_err(|error| format!("read {}: {error}", path.display()))?;
    if bytes.len() != 136
        || &bytes[..8] != MAGIC
        || bytes[8..40] != *identity
        || crate::sha256::sha256(&bytes[..104]) != bytes[104..]
    {
        return Err(format!(
            "native source link identity/checksum {}",
            path.display()
        ));
    }
    Ok((
        bytes[40..72].try_into().unwrap(),
        bytes[72..104].try_into().unwrap(),
    ))
}
