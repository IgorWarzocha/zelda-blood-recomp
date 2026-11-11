//! Service memory and scheduling; compiler workers own isolated translator children.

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
    pub ticket: CacheKey,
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
    pub stored_inputs: HashSet<crate::types::InputId>,
    pub stored_variants: HashSet<[u8; 32]>,
    pub provenance_indexed: bool,
    pub source_manifest_current: bool,
    pub required_variants: HashSet<[u8; 32]>,
    pub rebased_sources: HashMap<[u8; 32], crate::ampere::Program>,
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
    pub workers: Vec<JoinHandle<()>>,
    pub worker_cancels: Vec<crate::lowerer::Cancel>,
    pub worker_epoch: u64,
    pub busy_codes: HashMap<[u8; 32], usize>,
    pub learning_codes: HashSet<[u8; 32]>,
    pub active_jobs: HashSet<CacheKey>,
    pub archive_results: HashMap<CacheKey, super::archive::ArchiveResult>,
    pub preparing: bool,
    pub shutdown: bool,
}

impl State {
    pub(crate) fn new(identity: [u8; 32], cache_dir: PathBuf, lowerer: Lowerer) -> Self {
        Self {
            host: None,
            host_applied: false,
            geometry_subgroup: None,
            matrix_max_shared: None,
            identity,
            cache_dir,
            stored_inputs: HashSet::new(),
            stored_variants: HashSet::new(),
            provenance_indexed: false,
            source_manifest_current: false,
            required_variants: HashSet::new(),
            rebased_sources: HashMap::new(),
            activity: false,
            host_fault: None,
            cache: HashMap::new(),
            uses: HashMap::new(),
            failed: HashSet::new(),
            lowerer,
            translated: 0,
            failures: 0,
            async_done: 0,
            queue: VecDeque::new(),
            waits: HashMap::new(),
            workers: Vec::new(),
            worker_cancels: Vec::new(),
            worker_epoch: 0,
            busy_codes: HashMap::new(),
            learning_codes: HashSet::new(),
            active_jobs: HashSet::new(),
            archive_results: HashMap::new(),
            preparing: false,
            shutdown: false,
        }
    }

    pub(crate) fn compiler(&self) -> Self {
        let mut worker = Self::new(self.identity, self.cache_dir.clone(), self.lowerer.fork());
        worker.host = self.host;
        worker.host_applied = self.host_applied;
        worker.geometry_subgroup = self.geometry_subgroup;
        worker.matrix_max_shared = self.matrix_max_shared;
        worker.host_fault = self.host_fault.clone();
        worker.source_manifest_current = true;
        worker.provenance_indexed = true;
        worker.uses.clone_from(&self.uses);
        worker
    }

    pub(crate) fn merge_compiler(&mut self, worker: &mut Self) {
        self.cache.extend(worker.cache.drain());
        self.uses.extend(worker.uses.drain());
        self.failed.extend(worker.failed.drain());
        self.stored_inputs.extend(worker.stored_inputs.drain());
        self.stored_variants.extend(worker.stored_variants.drain());
        self.translated += std::mem::take(&mut worker.translated);
        self.failures += std::mem::take(&mut worker.failures);
    }
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    pub work: Condvar,
    pub done: Condvar,
}

pub(crate) fn lock(shared: &Shared) -> std::sync::MutexGuard<'_, State> {
    shared.state.lock().unwrap_or_else(|err| err.into_inner())
}
