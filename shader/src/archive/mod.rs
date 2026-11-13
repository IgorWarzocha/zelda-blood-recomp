//! Static game-program discovery, separate from live shader specializations.
//!
//! Formats: Nintendo SARC/SFAT/SFNT, dictionary-backed zstd, embedded BNSH
//! (`grsc` variations), and agl BAHS native-code records. Layouts are documented
//! by nxnative's `dm/gfx/tools/shader_split.py`; all extracted ranges are checked
//! here and lowered by this crate, never by a reference runtime/tool.

mod bahs;
mod bnsh;
mod container;
mod inventory;
mod lowering;
mod receipt;
pub use inventory::{SourceInventory, SourceProgram, SourceStage};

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

pub struct Discovery {
    dictionaries: HashMap<u32, Vec<u8>>,
    lowering: Option<lowering::Pool>,
    seen: HashSet<[u8; 32]>,
    progress: Progress,
    started: Instant,
    root: PathBuf,
    inventory: SourceInventory,
    archive_cache: Option<receipt::Cache>,
}

impl Discovery {
    pub fn new(native_source_directory: &Path) -> Self {
        let lowering = lowering::Pool::new(native_source_directory);
        Self {
            dictionaries: HashMap::new(),
            lowering: Some(lowering),
            seen: HashSet::new(),
            progress: Progress::default(),
            started: Instant::now(),
            root: native_source_directory.to_path_buf(),
            inventory: SourceInventory::default(),
            archive_cache: None,
        }
    }

    /// Discover and retain native originals without constructing Maxwell or
    /// starting the legacy translator. Specialization consumes these sources.
    pub fn new_native(native_source_directory: &Path) -> Self {
        Self {
            dictionaries: HashMap::new(),
            lowering: None,
            seen: HashSet::new(),
            progress: Progress::default(),
            started: Instant::now(),
            root: native_source_directory.to_path_buf(),
            inventory: SourceInventory::default(),
            archive_cache: Some(receipt::Cache::default()),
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
        if let Some(cache) = &mut self.archive_cache {
            cache.dictionary(bytes);
        }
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
        if let Some(lowering) = &mut self.lowering {
            lowering.poll(&mut self.progress)?;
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
        mut self,
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<Progress, Error> {
        if let Some(lowering) = &mut self.lowering {
            lowering.finish(&mut self.progress, pulse)?;
            self.inventory.save(&self.root)?;
        } else {
            self.inventory.save_native(&self.root)?;
        }
        if let Some(cache) = &self.archive_cache {
            cache.report();
        }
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
                bnsh::bnsh(self, &format!("{name} BNSH@{base:#x}"), shader, pulse)?;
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
        Ok(())
    }

    fn program(
        &mut self,
        label: &str,
        stages: &[bnsh::Stage<'_>],
        pulse: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.progress.programs += 1;
        if self.progress.programs % 128 == 0 {
            if let Some(lowering) = &mut self.lowering {
                lowering.poll(&mut self.progress)?;
            }
            pulse()?;
        }
        let task = stages
            .iter()
            .find(|s| s.stage == crate::Stage::Task)
            .map(|s| ampere::identity(s.control, s.code).map(|id| (s.control, id)))
            .transpose()
            .map_err(|err| Error(format!("{label}: task identity: {err:?}")))?;
        let mut program_stages = Vec::new();
        for stage in stages {
            if !ampere::is_native(stage.control) {
                // Portable NVN source already requires no native lowering.
                continue;
            }
            let pairing = if ampere::native_kind(stage.control).is_some() {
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
            if let Some(lowering) = &mut self.lowering {
                lowering.submit(
                    lowering::Job {
                        label: label.to_owned(),
                        stage: stage.stage,
                        control: stage.control.to_vec(),
                        code: stage.code.to_vec(),
                        task: pairing.map(|(control, id)| (control.to_vec(), id)),
                    },
                    &mut self.progress,
                    pulse,
                )?;
            } else {
                ampere::provenance::remember_original(
                    &self.root,
                    &digest,
                    stage.control,
                    stage.code,
                    pairing,
                )
                .map_err(|error| Error(format!("{label}: retain native original: {error}")))?;
                self.progress.unique_stages += 1;
                if stage.stage == crate::Stage::Compute {
                    self.progress.compute_stages += 1;
                } else {
                    self.progress.graphics_stages += 1;
                }
            }
        }
        if !program_stages.is_empty() {
            self.inventory.programs.push(SourceProgram {
                name: label.to_owned(),
                stages: program_stages,
            });
        }
        Ok(())
    }
}
