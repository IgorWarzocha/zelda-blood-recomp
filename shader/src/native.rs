//! Direct native Ampere compilation and owned source identity.
//!
//! This boundary does not accept already-lowered Maxwell bytes. The runtime
//! retains the original immutable source, including its paired task producer.

use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};

pub use ampere_spirv::analyze;
pub use ampere_spirv::inspect;
pub use ampere_spirv::{Error, Stage, interface::*};
mod artifact_codec;
mod artifact_store;
mod cache;
mod eligibility;
mod lowering;
mod optimizer;
mod persistence;
mod preparation;
mod prepared;
mod scene;

pub use cache::Compiler;
pub use eligibility::{ArchiveEligibility, ArchiveProgress};
pub use preparation::*;
pub use prepared::ExecutableRequest;
pub use scene::ScenePostprocessStage;

#[derive(Clone, Debug)]
pub struct Source {
    bytes: Arc<ampere_spirv::SourceBytes>,
    task: Option<Arc<Source>>,
    task_identity: Option<u64>,
    identity: OnceLock<[u8; 32]>,
    original_identity: OnceLock<Result<u64, Error>>,
    scene_stage: OnceLock<Result<Option<ScenePostprocessStage>, Error>>,
    decoded: OnceLock<Result<ampere_spirv::DecodedSource, Error>>,
    info: OnceLock<Result<ProgramInfo, Error>>,
}

impl Source {
    pub fn new(control: &[u8], code: &[u8], task: Option<Arc<Source>>) -> Self {
        let normalized = (|| {
            let length = |at| {
                control
                    .get(at..at + 4)
                    .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()) as usize)
            };
            let controls = match length(0x30)? {
                0 => 0xd8,
                count => count,
            };
            let codes = length(0x38)?.max(length(0x44)?);
            Some((control.get(..controls)?, code.get(..codes)?))
        })();
        let (control, code) = normalized.unwrap_or((control, code));
        let task_identity = task
            .as_ref()
            .and_then(|task| crate::ampere::identity(task.control(), task.code()).ok());
        Self {
            bytes: Arc::new(ampere_spirv::SourceBytes::new(control, code)),
            task,
            task_identity,
            identity: OnceLock::new(),
            original_identity: OnceLock::new(),
            scene_stage: OnceLock::new(),
            decoded: OnceLock::new(),
            info: OnceLock::new(),
        }
    }

    pub fn identity(&self) -> [u8; 32] {
        *self.identity.get_or_init(|| {
            let control_len = (self.control().len() as u64).to_le_bytes();
            let code_len = (self.code().len() as u64).to_le_bytes();
            let parts = [
                b"NATIVE-AMPERE-SOURCE-1".as_slice(),
                &control_len,
                self.control(),
                &code_len,
                self.code(),
            ];
            if let Some(task) = &self.task {
                ampere_spirv::sha256_parts(parts.into_iter().chain([
                    task.identity().as_slice(),
                    &self.task_identity.unwrap_or(0).to_le_bytes(),
                ]))
            } else {
                ampere_spirv::sha256_parts(parts)
            }
        })
    }

    pub fn control(&self) -> &[u8] {
        self.bytes.control()
    }
    pub fn code(&self) -> &[u8] {
        self.bytes.code()
    }
    pub fn task(&self) -> Option<&Arc<Source>> {
        self.task.as_ref()
    }

    pub fn info(&self) -> Result<ProgramInfo, Error> {
        *self
            .info
            .get_or_init(|| inspect(self.control(), self.code()))
    }

    pub fn analysis(&self) -> Result<Arc<Analysis>, Error> {
        Ok(self.decoded()?.analysis())
    }

    /// Cached NVN2 origin FNV64 over declared original control/code spans.
    /// Unlike identity(), this excludes paired-task decoration and is not an
    /// artifact/cache key. Missing or invalid original bytes remain an error.
    pub fn original_identity(&self) -> Result<u64, Error> {
        *self.original_identity.get_or_init(|| {
            self.info()?;
            let (control, code) = crate::ampere::source_parts(self.control(), self.code())
                .map_err(|error| match error {
                    crate::ampere::Error::Control => Error::Control,
                    crate::ampere::Error::Code => Error::Code,
                })?;
            if control.len() > 0x10000 {
                return Err(Error::Control);
            }
            let instructions = u32::from_le_bytes(control[0x38..0x3c].try_into().unwrap()) as usize;
            if code.len() > 0x400000 || code.len().saturating_sub(instructions) > 0x10000 {
                return Err(Error::Code);
            }
            crate::ampere::identity(control, code).map_err(|_| Error::Code)
        })
    }

    /// Instruction-only proof for an exact normalised D2 TEX at base LOD zero.
    /// Sampling state, selected handle and image provenance require separate
    /// runtime qualification. Unsupported or mismatched uses return false.
    pub fn normalized_base_sample(&self, usage: &ImageUse) -> Result<bool, Error> {
        Ok(self.decoded()?.normalized_base_sample(usage))
    }

    fn decoded(&self) -> Result<&ampere_spirv::DecodedSource, Error> {
        self.decoded
            .get_or_init(|| self.bytes.decode())
            .as_ref()
            .map_err(|error| *error)
    }

    pub fn load_original(root: &std::path::Path, identity: &[u8; 32]) -> Result<Self, String> {
        let (control, code, task) = crate::ampere::provenance::load_original(root, identity)?;
        let task_identity = task.as_ref().map(|(_, id)| *id);
        let task = task.map(|(control, _)| Arc::new(Self::new(&control, &[], None)));
        let mut source = Self::new(&control, &code, task);
        source.task_identity = task_identity;
        Ok(source)
    }

    /// Complete a mesh original with the Task declaration from the same
    /// archive program. The retained mesh witness contains control and the
    /// declared-byte identity, but not the Task instructions.
    pub fn restore_original_task(mut self, task: Arc<Self>) -> Result<Self, String> {
        let witness = self
            .task
            .as_ref()
            .ok_or("mesh original has no task witness")?;
        if self.info().map_err(|err| err.to_string())?.stage != Stage::Mesh
            || task.info().map_err(|err| err.to_string())?.stage != Stage::Task
            || task.task.is_some()
            || !witness.code().is_empty()
            || witness.control() != task.control()
            || self.task_identity != Some(task.original_identity().map_err(|err| err.to_string())?)
        {
            return Err("archive task does not match the mesh original witness".into());
        }
        self.task = Some(task);
        // Changing the producer must invalidate any derived paired identity.
        self.identity = OnceLock::new();
        self.scene_stage = OnceLock::new();
        Ok(self)
    }
}

#[derive(Clone, Debug)]
pub enum CompileFailure {
    Shader(Error),
    SourcePersistence(String),
    Optimizer(String),
}

impl std::fmt::Display for CompileFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shader(error) => error.fmt(f),
            Self::SourcePersistence(error) => write!(f, "native source persistence: {error}"),
            Self::Optimizer(error) => write!(f, "native SPIRV-Tools optimization: {error}"),
        }
    }
}
impl std::error::Error for CompileFailure {}
impl From<Error> for CompileFailure {
    fn from(error: Error) -> Self {
        Self::Shader(error)
    }
}
