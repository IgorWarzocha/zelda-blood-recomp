//! Service memory: host answers, the shader cache, and the translator child.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::thread::JoinHandle;

use super::error::ServiceError;
use crate::identity::UseMask;
use crate::lowerer::Lowerer;
use crate::request::Prepared;
use crate::types::{Answers, CacheKey, HostCaps, TranslatedShader};

pub(crate) struct Entry {
    pub shader: TranslatedShader,
    pub use_mask: UseMask,
    pub geometry_skip: [u32; 8],
    pub geometry_source_passthrough: bool,
}

pub(crate) struct Wait {
    pub failed: bool,
}

pub(crate) struct Job {
    pub control: Vec<u8>,
    pub code: Vec<u8>,
    pub c1: Vec<u8>,
    pub answers: Answers,
    pub prepared: Prepared,
}

pub(crate) struct State {
    pub host: Option<HostCaps>,
    pub host_applied: bool,
    pub geometry_subgroup: Option<u32>,
    pub matrix_max_shared: Option<u32>,
    pub identity: [u8; 32],
    pub cache_dir: PathBuf,
    pub activity: bool,
    pub host_fault: Option<ServiceError>,
    pub cache: HashMap<CacheKey, Entry>,
    pub uses: HashMap<[u8; 32], UseMask>,
    pub failed: HashSet<CacheKey>,
    pub lowerer: Lowerer,
    pub translated: u64,
    pub failures: u64,
    pub async_done: u64,
    pub queue: VecDeque<Job>,
    pub waits: HashMap<CacheKey, Wait>,
    pub worker: Option<JoinHandle<()>>,
    pub shutdown: bool,
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    pub work: Condvar,
    pub done: Condvar,
}

pub(crate) fn lock(shared: &Shared) -> std::sync::MutexGuard<'_, State> {
    shared.state.lock().unwrap_or_else(|err| err.into_inner())
}
