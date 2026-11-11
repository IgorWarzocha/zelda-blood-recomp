//! Failures and counters of the shader service.

use std::path::PathBuf;

use crate::types::TranslatedShader;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ServiceError {
    /// `set_host` has not run. Host setters precede translation requests.
    HostUnset,
    /// Control was not the `0x880`-byte NVN section.
    BadControl,
    /// A host answer is invalid, or it changed after a shader was cached.
    HostContract,
    /// The control block is NVN 2 Ampere. `nvn2_lower` adapts it before this service sees it.
    AmpereNotLowered,
    /// Stage, sizes, or geometry/mesh metadata do not form a translator request.
    BadProgram(&'static str),
    /// No cache directory is configured, so nothing can be stored or translated.
    NoCache,
    /// The translator process could not be started, or its pipe broke.
    TranslatorUnavailable,
    /// The translator rejected the program, or this key already failed.
    TranslationFailed(String),
    /// Valid archive source whose translation needs actual binding/material facts.
    RuntimeSpecializationRequired(String),
    /// Translator output or a cached pair did not match the request.
    MalformedOutput,
    /// A cached shader's stage or geometry contract does not match this request.
    CacheConflict,
    /// A known source dependency is missing/corrupt, or could not be persisted.
    /// Preparation must not report ready after this error.
    PreparationFailed(String),
}

/// Background get. A failed translation is [`ServiceError::TranslationFailed`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AsyncLookup {
    Ready(TranslatedShader),
    Pending,
}

/// Counts corresponding to the C service counters.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ServiceCounts {
    pub keys: u64,
    pub translated: u64,
    pub async_done: u64,
    pub failures: u64,
}

/// Where the service finds `totk_xlate` and writes `<key>.spv` / `<key>.res.json`.
#[derive(Clone, Debug)]
pub struct ServicePaths {
    pub translator: PathBuf,
    pub cache_dir: PathBuf,
    /// `TOTK_XLATE_ID`: 64 hex digits, or any other text, which is hashed.
    /// `None` reads `<translator>.id`, then the SHA-256 of the executable.
    pub identity: Option<String>,
}
