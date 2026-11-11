//! Portable static program grouping. This is not a native pipeline recipe:
//! texture/attribute answers and render state are intentionally absent.

use std::fs;
use std::path::Path;

use super::{Error, container};
use crate::{Stage, ampere};

const MAGIC: &[u8; 8] = b"TKASI001";
const FILE: &str = "static-programs.inventory";

#[derive(Clone, Debug)]
pub struct SourceStage {
    pub stage: Stage,
    pub source: [u8; 32],
}

#[derive(Clone, Debug)]
pub struct SourceProgram {
    pub name: String,
    pub stages: Vec<SourceStage>,
}

#[derive(Default)]
pub struct SourceInventory {
    pub programs: Vec<SourceProgram>,
}

impl SourceInventory {
    pub fn load(native_source_root: &Path) -> Result<Self, Error> {
        let path = ampere::source_directory(native_source_root).join(FILE);
        Self::load_path(&path)
    }

    pub fn load_native(native_source_root: &Path) -> Result<Self, Error> {
        Self::load_path(&native_source_root.join("native-programs.inventory"))
    }

    fn load_path(path: &Path) -> Result<Self, Error> {
        let data =
            fs::read(&path).map_err(|err| Error(format!("read {}: {err}", path.display())))?;
        if data.len() < 44 || data.get(..8) != Some(MAGIC) {
            return Err(Error("static inventory header".into()));
        }
        let end = data.len() - 32;
        if crate::sha256::sha256(&data[..end]) != data[end..] {
            return Err(Error("static inventory checksum".into()));
        }
        let count = container::u32(&data, 8)? as usize;
        let mut at = 12;
        let mut programs = Vec::new();
        for _ in 0..count {
            let length = container::u32(&data[..end], at)? as usize;
            at += 4;
            let name = String::from_utf8(container::span(&data[..end], at, length)?.to_vec())
                .map_err(|_| Error("static program name encoding".into()))?;
            at += length;
            let count = container::u32(&data[..end], at)? as usize;
            at += 4;
            if count > 8 {
                return Err(Error("static program stage count".into()));
            }
            let mut stages = Vec::new();
            for _ in 0..count {
                let value = container::u32(&data[..end], at)?;
                at += 4;
                let stage = match value {
                    0 => Stage::Vertex,
                    1 => Stage::TessControl,
                    2 => Stage::TessEval,
                    3 => Stage::Geometry,
                    4 => Stage::Fragment,
                    5 => Stage::Compute,
                    6 => Stage::Task,
                    7 => Stage::Mesh,
                    _ => return Err(Error("static inventory stage".into())),
                };
                let source = container::span(&data[..end], at, 32)?.try_into().unwrap();
                at += 32;
                stages.push(SourceStage { stage, source });
            }
            programs.push(SourceProgram { name, stages });
        }
        if at != end {
            return Err(Error("static inventory trailing data".into()));
        }
        Ok(Self { programs })
    }

    /// Get reusable portable source with this build's actual lowering identity.
    /// Missing/corrupt lowered code is an error, not a ready specialization.
    pub fn stage(
        native_source_root: &Path,
        source: &SourceStage,
    ) -> Result<ampere::Program, Error> {
        ampere::prepared_source(native_source_root, &source.source).ok_or_else(|| {
            Error(format!(
                "missing/malformed prepared source {}",
                crate::identity::hex_encode(&source.source)
            ))
        })
    }

    pub(super) fn save(&self, native_source_root: &Path) -> Result<(), Error> {
        let directory = ampere::source_directory(native_source_root);
        self.save_path(&directory.join(FILE))
    }

    pub(super) fn save_native(&self, native_source_root: &Path) -> Result<(), Error> {
        self.save_path(&native_source_root.join("native-programs.inventory"))
    }

    fn save_path(&self, path: &Path) -> Result<(), Error> {
        let directory = path
            .parent()
            .ok_or_else(|| Error("inventory parent".into()))?;
        fs::create_dir_all(&directory)
            .map_err(|err| Error(format!("create static inventory: {err}")))?;
        let mut data = MAGIC.to_vec();
        data.extend_from_slice(&(self.programs.len() as u32).to_le_bytes());
        for program in &self.programs {
            data.extend_from_slice(&(program.name.len() as u32).to_le_bytes());
            data.extend_from_slice(program.name.as_bytes());
            data.extend_from_slice(&(program.stages.len() as u32).to_le_bytes());
            for stage in &program.stages {
                data.extend_from_slice(&(stage.stage as u32).to_le_bytes());
                data.extend_from_slice(&stage.source);
            }
        }
        let checksum = crate::sha256::sha256(&data);
        data.extend_from_slice(&checksum);
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        fs::write(&tmp, data)
            .and_then(|_| fs::rename(&tmp, &path))
            .map_err(|err| Error(format!("persist {}: {err}", path.display())))
    }
}
