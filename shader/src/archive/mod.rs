//! Static game-program discovery, separate from live shader specializations.
//!
//! Formats: Nintendo SARC/SFAT/SFNT, dictionary-backed zstd, embedded BNSH
//! (`grsc` variations), agl BAHS native-code records, and NDSR neural-rendering
//! programs. Extracted ranges are checked and retained as original Ampere
//! inputs for the direct compiler.

mod bahs;
mod bnsh;
mod container;
mod inventory;
mod ndsr;
mod ndve;
mod receipt;
pub(crate) mod store;
pub mod vertex_profiles;
pub use inventory::{SourceInventory, SourceProgram, SourceStage};
pub use store::FILE as ORIGINAL_STORE;
pub use vertex_profiles::bfsha::{
    ModelShadowAssignment, ModelShadowVariation, model_shadow_variations,
};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::ampere;

#[derive(Clone, Debug)]
pub struct Error(pub String);

#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub archives: usize,
    pub programs: usize,
    pub unique_stages: usize,
    pub compute_stages: usize,
    pub graphics_stages: usize,
}

/// Source-only preparation cannot infer these live Answers fields or graphics
/// state. Native readiness must additionally replay real captured recipes.
pub const RUNTIME_SPECIALIZATION: &str = "texture shape/sample type; storage-image type/format; vertex attribute and fragment output scalar types; depth convention; geometry input topology; native render/vertex/target state";

/// Exact archive-parser contract used to key discovery receipts, not shader emission.
pub fn discovery_identity() -> &'static str {
    env!("ZELDA_ARCHIVE_DISCOVERY_ID")
}

pub struct Discovery {
    dictionaries: HashMap<u32, Vec<u8>>,
    seen: HashSet<[u8; 32]>,
    progress: Progress,
    started: Instant,
    root: PathBuf,
    inventory: SourceInventory,
    archive_cache: receipt::Cache,
    store: Option<std::rc::Rc<rusqlite::Connection>>,
}

impl Discovery {
    /// Discover and retain original source with its declared task/mesh ownership.
    pub fn new_native(native_source_directory: &Path) -> Self {
        Self {
            dictionaries: HashMap::new(),
            seen: HashSet::new(),
            progress: Progress::default(),
            started: Instant::now(),
            root: native_source_directory.to_path_buf(),
            inventory: SourceInventory::default(),
            archive_cache: receipt::Cache::default(),
            store: None,
        }
    }

    /// `Pack/ZsDic.pack.zs`: a plain-zstd SARC containing real `.zsdic` data.
    pub fn dictionaries(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let data = container::decode(bytes, &self.dictionaries)?;
        for (_, bytes) in container::sarc(&data)? {
            if bytes.get(..4) == Some(&[0x37, 0xa4, 0x30, 0xec]) {
                let id = container::u32(bytes, 4)?;
                self.dictionaries.insert(id, bytes.to_vec());
            }
        }
        eprintln!("shader: discovery dictionaries={}", self.dictionaries.len());
        self.archive_cache.dictionary(bytes);
        Ok(())
    }

    pub fn ingest(&mut self, name: &str, bytes: &[u8]) -> Result<(), Error> {
        self.ingest_with_progress(name, bytes, &mut || Ok(()))
    }

    /// Pulse the real loading UI while discovering a large archive. Progress
    /// totals remain archive-owned; a pulse never invents completed work.
    pub fn ingest_with_progress(
        &mut self,
        name: &str,
        bytes: &[u8],
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let result = self.ingest_archive(name, bytes, pulse);
        if let Err(err) = result {
            return Err(Error(format!("{name}: {}", err.0)));
        }
        self.progress.archives += 1;
        eprintln!(
            "shader: discovering archive={name} archives={} programs={} unique_stages={} elapsed_ms={}",
            self.progress.archives,
            self.progress.programs,
            self.progress.unique_stages,
            self.started.elapsed().as_millis()
        );
        Ok(())
    }

    pub fn progress(&self) -> Progress {
        self.progress
    }

    pub fn finish(self) -> Result<Progress, Error> {
        self.finish_with_progress(&mut || Ok(()))
    }

    pub fn finish_with_progress(
        self,
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<Progress, Error> {
        pulse()?;
        self.inventory.save_native(&self.root)?;
        self.archive_cache.report();
        eprintln!(
            "shader: static sources prepared archives={} programs={} unique_stages={} compute={} graphics={} elapsed_ms={}; runtime specialization still requires {RUNTIME_SPECIALIZATION}",
            self.progress.archives,
            self.progress.programs,
            self.progress.unique_stages,
            self.progress.compute_stages,
            self.progress.graphics_stages,
            self.started.elapsed().as_millis()
        );
        Ok(self.progress)
    }

    fn scan(
        &mut self,
        name: &str,
        bytes: &[u8],
        depth: usize,
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        if depth > 16 {
            return Err(Error("archive nesting exceeds format safety limit".into()));
        }
        let decoded = container::decode(bytes, &self.dictionaries)?;
        if decoded.get(..4) == Some(b"SARC") {
            for (member, bytes) in container::sarc(&decoded)? {
                self.scan(&format!("{name}/{member}"), bytes, depth + 1, pulse)?;
            }
            return Ok(());
        }
        if decoded.get(..4) == Some(b"BAHS") {
            return bnsh::bahs(self, name, &decoded, pulse);
        }
        if decoded.get(..4) == Some(b"NDSR") {
            return ndsr::agl(self, name, &decoded, pulse);
        }
        if decoded.get(..4) == Some(b"NDVE") {
            return ndve::movie(self, name, &decoded, pulse);
        }
        let mut shadow = HashMap::<usize, HashSet<usize>>::new();
        if name.starts_with("Shader/Model.Product.") && decoded.get(..4) == Some(b"FSHA") {
            for row in model_shadow_variations(&decoded)? {
                shadow
                    .entry(row.bnsh_offset)
                    .or_default()
                    .insert(row.variation);
            }
        }
        let mut at = 0;
        let mut found = 0;
        while let Some(next) = decoded[at..].windows(8).position(|w| w == b"BNSH\0\0\0\0") {
            let base = at + next;
            if decoded.get(base + 0x60..base + 0x64) == Some(b"grsc") {
                let length = container::u32(&decoded, base + 0x1c)? as usize;
                if length < 0x88 {
                    return Err(Error("BNSH length excludes its variation header".into()));
                }
                let shader = container::span(&decoded, base, length)?;
                let mut assignments = shadow.remove(&base).unwrap_or_default();
                bnsh::bnsh(
                    self,
                    &format!("{name} BNSH@{base:#x}"),
                    shader,
                    &mut assignments,
                    pulse,
                )?;
                if !assignments.is_empty() {
                    return Err(Error(
                        "declared Model shadow program missing native stages".into(),
                    ));
                }
                found += 1;
                at = base + length;
            } else {
                at = base + 8;
            }
        }
        if decoded.get(..4) == Some(b"FSHA") && found == 0 {
            return Err(Error(
                "FSHA shader archive contains no supported BNSH program blocks".into(),
            ));
        }
        if !shadow.is_empty() {
            return Err(Error(
                "declared Model shadow BNSH block not discovered".into(),
            ));
        }
        Ok(())
    }

    fn program(
        &mut self,
        label: &str,
        stages: &[bnsh::Stage<'_>],
        model_shadow: bool,
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.progress.programs += 1;
        if self.progress.programs % 128 == 0 {
            pulse()?;
        }
        let task = stages
            .iter()
            .find(|s| s.stage == crate::Stage::Task)
            .map(|s| {
                // Live ingestion retains the declared task bytes, not the
                // full archive descriptor slice with its alignment padding.
                let (control, code) = ampere::source_parts(s.control, s.code)?;
                let id = ampere::identity(control, code)?;
                Ok::<_, ampere::Error>((control, id))
            })
            .transpose()
            .map_err(|err| Error(format!("{label}: task identity: {err:?}")))?;
        let mut program_stages = Vec::new();
        for stage in stages {
            if !ampere::is_native(stage.control) {
                // Portable NVN source already requires no native lowering.
                continue;
            }
            let pairing = if stage.stage == crate::Stage::Mesh {
                task
            } else {
                None
            };
            let digest = ampere::source_digest(stage.control, stage.code, pairing)
                .map_err(|err| Error(format!("{label}: source identity: {err:?}")))?;
            program_stages.push(SourceStage {
                stage: stage.stage,
                source: digest,
            });
            if !self.seen.insert(digest) {
                continue;
            }
            let result = (|| {
                let payload = ampere::provenance::encode_original(
                    &digest,
                    stage.control,
                    stage.code,
                    pairing,
                )?;
                store::retain(
                    self.store.as_deref().expect("active archive source writer"),
                    &self.root,
                    &digest,
                    &payload,
                )
            })();
            result.map_err(|error: String| {
                Error(format!("{label}: retain native original: {error}"))
            })?;
            self.progress.unique_stages += 1;
            if stage.stage == crate::Stage::Compute {
                self.progress.compute_stages += 1;
            } else {
                self.progress.graphics_stages += 1;
            }
        }
        if !program_stages.is_empty() {
            self.inventory.programs.push(SourceProgram {
                name: label.to_owned(),
                stages: program_stages,
                model_shadow,
            });
        } else if model_shadow {
            return Err(Error(format!("{label}: no native Model shadow stages")));
        }
        Ok(())
    }
}
