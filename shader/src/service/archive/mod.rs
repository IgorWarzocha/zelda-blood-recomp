//! Whole-inventory source preparation through the ordinary translator workers.
//! Unknown binding facts are a deferred classification, never guessed answers.

mod certificate;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::api::ShaderService;
use super::error::ServiceError;
use super::state::{Job, Wait, lock};
use crate::archive::{SourceInventory, SourceStage};
use crate::identity::{self, UseMask};
use crate::request::{self, HostState, Prepared};
use crate::{Answers, CacheKey, InputId, ShaderRequest, Stage, TranslatedShader};

const BATCH: usize = 12;

#[derive(Clone, Debug)]
pub(crate) enum ArchiveResult {
    Ready { key: CacheKey, input: InputId },
    Deferred(String),
    Unsupported(String),
    Failed(ServiceError),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ArchivePreparationStats {
    pub total: usize,
    pub completed: usize,
    /// Source admissions, not native pipeline objects or graphics recipes.
    pub prepared: usize,
    pub deferred: usize,
    pub unsupported: usize,
}

/// Exact source identity for joining admitted modules back to shipped groups.
/// This small record retains no SPIR-V or fabricated full pipeline recipe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArchiveSourceArtifact {
    pub source: [u8; 32],
    pub stage: Stage,
    pub cache_key: CacheKey,
    pub input_id: InputId,
}

pub struct ArchivePreparation {
    root: PathBuf,
    admissions: PathBuf,
    identity: [u8; 32],
    host: HostState,
    stages: Vec<SourceStage>,
    cursor: usize,
    stats: ArchivePreparationStats,
    protected: HashSet<CacheKey>,
    release: Vec<CacheKey>,
    emitted: HashSet<CacheKey>,
    artifacts: Vec<ArchiveSourceArtifact>,
    started: Instant,
}

impl ArchivePreparation {
    pub fn stats(&self) -> ArchivePreparationStats {
        self.stats
    }

    /// Join by native source digest and stage, never label guesses or masked IDs.
    /// Records appear only after successful strict admission/reflection checks.
    pub fn source_artifacts(&self) -> &[ArchiveSourceArtifact] {
        &self.artifacts
    }

    fn ticket(&self, source: &SourceStage) -> CacheKey {
        admission_ticket(&self.identity, source)
    }

    fn classified(
        &mut self,
        source: &SourceStage,
        result: &ArchiveResult,
    ) -> Result<(), ServiceError> {
        if let ArchiveResult::Failed(error) = result {
            return Err(error.clone());
        }
        self.stats.completed += 1;
        match result {
            ArchiveResult::Ready { key, input } => {
                self.stats.prepared += 1;
                self.artifacts.push(ArchiveSourceArtifact {
                    source: source.source,
                    stage: source.stage,
                    cache_key: *key,
                    input_id: *input,
                });
            }
            ArchiveResult::Deferred(_) => self.stats.deferred += 1,
            ArchiveResult::Unsupported(reason) => {
                self.stats.unsupported += 1;
                if self.stats.unsupported <= 16 {
                    eprintln!(
                        "shader: archive source unsupported stage={:?} source={} reason={reason}; runtime encounter still fails, NOT prepared",
                        source.stage,
                        identity::hex_encode(&source.source)
                    );
                }
            }
            ArchiveResult::Failed(_) => unreachable!(),
        }
        if self.stats.completed % 128 == 0 || self.stats.completed == self.stats.total {
            eprintln!(
                "shader: archive source progress classified={} total={} prepared={} binding_deferred={} unsupported={} elapsed_ms={}; native pipeline readiness is separate",
                self.stats.completed,
                self.stats.total,
                self.stats.prepared,
                self.stats.deferred,
                self.stats.unsupported,
                self.started.elapsed().as_millis()
            );
        }
        Ok(())
    }
}

struct Pending {
    source: SourceStage,
    ticket: CacheKey,
    prepared: Prepared,
    input: InputId,
    key: CacheKey,
}

fn admission_ticket(identity: &[u8; 32], source: &SourceStage) -> CacheKey {
    let mut bytes = b"ZELDA_ARCHIVE_STATIC_1".to_vec();
    bytes.extend_from_slice(identity);
    bytes.extend_from_slice(env!("ZELDA_AMPERE_ID").as_bytes());
    bytes.extend_from_slice(&(source.stage as u32).to_le_bytes());
    bytes.extend_from_slice(&source.source);
    CacheKey::from(crate::sha256::sha256(&bytes))
}

impl ShaderService {
    /// Rehydrate one admitted module for a bounded native shader-part group.
    /// No full-binding input is invented and no CPU cache entry is retained.
    pub fn cached_archive_shader(
        &self,
        artifact: &ArchiveSourceArtifact,
    ) -> Result<TranslatedShader, ServiceError> {
        let state = lock(&self.shared);
        super::resolve::host_of(&state)?;
        if identity::cache_key(&state.identity, &artifact.input_id) != artifact.cache_key {
            return Err(ServiceError::HostContract);
        }
        let ticket = admission_ticket(
            &state.identity,
            &SourceStage {
                stage: artifact.stage,
                source: artifact.source,
            },
        );
        let admission = certificate::read(&state.cache_dir.join("archive-preparation"), &ticket)?;
        if !matches!(admission, Some(ArchiveResult::Ready { key, input })
            if key == artifact.cache_key && input == artifact.input_id)
        {
            return Err(ServiceError::PreparationFailed(
                "native shader-part source has no current exact archive admission".into(),
            ));
        }
        let entry = super::pair::read_pair(
            &state,
            &artifact.cache_key,
            artifact.input_id,
            crate::reflect::ReflectFlags {
                require_c0: false,
                lowered_body: true,
            },
        )
        .ok_or(ServiceError::MalformedOutput)?;
        if entry.shader.stage != artifact.stage
            || entry.use_mask.slots != 0
            || entry.use_mask.attrs != 0
            || entry.use_mask.fouts != 0
        {
            return Err(ServiceError::CacheConflict);
        }
        Ok(entry.shader)
    }

    /// Read every deduplicated shipped source, not just encountered requests.
    /// The normal source-discovery owner must have completed this inventory.
    pub fn archive_preparation(
        &mut self,
        native_source_root: &Path,
    ) -> Result<ArchivePreparation, ServiceError> {
        let (identity, host, cache, protected) = {
            let state = lock(&self.shared);
            (
                state.identity,
                super::resolve::host_of(&state)?,
                state.cache_dir.clone(),
                state.cache.keys().copied().collect(),
            )
        };
        let inventory = SourceInventory::load(native_source_root)
            .map_err(|e| ServiceError::PreparationFailed(e.0))?;
        let programs = inventory.programs.len();
        let mut seen = HashSet::new();
        let mut stages: Vec<_> = inventory
            .programs
            .into_iter()
            .flat_map(|p| p.stages)
            .filter(|s| seen.insert((s.stage as u32, s.source)))
            .collect();
        // Unseen compute/native programs can become physical pipelines without
        // inventing a render pass. Every other stage is still classified too.
        stages.sort_by_key(|s| {
            (
                match s.stage {
                    Stage::Compute => 0,
                    Stage::Task => 1,
                    Stage::Mesh => 2,
                    Stage::Vertex => 3,
                    Stage::Fragment => 4,
                    _ => 5,
                },
                s.source,
            )
        });
        let total = stages.len();
        eprintln!(
            "shader: archive-driven preparation programs={programs} unique_sources={total} inflight_limit={BATCH}; binding facts unknown until demanded; captured recipes remain complementary"
        );
        Ok(ArchivePreparation {
            root: native_source_root.into(),
            admissions: cache.join("archive-preparation"),
            identity,
            host,
            stages,
            cursor: 0,
            stats: ArchivePreparationStats {
                total,
                ..Default::default()
            },
            protected,
            release: Vec::new(),
            emitted: HashSet::new(),
            artifacts: Vec::new(),
            started: Instant::now(),
        })
    }

    /// A pull boundary keeps both compiler and native-pipeline jobs bounded.
    /// Consume/drop the returned batch before requesting another. Call
    /// finish_preparation before native driver workers to release compiler heaps.
    pub fn prepare_archive_batch(
        &mut self,
        plan: &mut ArchivePreparation,
        mut progress: impl FnMut(usize, usize) -> Result<(), ServiceError>,
    ) -> Result<Option<Vec<TranslatedShader>>, ServiceError> {
        let result = self.archive_batch(plan, &mut progress);
        if result.is_err() {
            super::translate::stop_workers(&self.shared, true, false);
        }
        result
    }

    fn archive_batch(
        &mut self,
        plan: &mut ArchivePreparation,
        progress: &mut dyn FnMut(usize, usize) -> Result<(), ServiceError>,
    ) -> Result<Option<Vec<TranslatedShader>>, ServiceError> {
        {
            let mut state = lock(&self.shared);
            if state.identity != plan.identity {
                return Err(ServiceError::HostContract);
            }
            for key in plan.release.drain(..) {
                state.cache.remove(&key);
            }
            state.preparing = true;
        }
        if plan.cursor == plan.stages.len() {
            return Ok(None);
        }
        progress(plan.stats.completed, plan.stats.total)?;
        let end = (plan.cursor + BATCH).min(plan.stages.len());
        let mut pending = Vec::new();
        let mut output = Vec::new();
        while plan.cursor < end {
            let source = plan.stages[plan.cursor].clone();
            plan.cursor += 1;
            let ticket = plan.ticket(&source);
            let cached = certificate::read(&plan.admissions, &ticket)?;
            if let Some(result @ (ArchiveResult::Deferred(_) | ArchiveResult::Unsupported(_))) =
                cached.as_ref()
            {
                plan.classified(&source, result)?;
                progress(plan.stats.completed, plan.stats.total)?;
                continue;
            }
            if matches!(
                source.stage,
                Stage::Geometry | Stage::TessControl | Stage::TessEval
            ) {
                let result = ArchiveResult::Deferred("geometry/tessellation input/pass contract requires actual material/draw metadata".into());
                certificate::write(&plan.admissions, &ticket, &result)?;
                plan.classified(&source, &result)?;
                continue;
            }
            let program = SourceInventory::stage(&plan.root, &source)
                .map_err(|e| ServiceError::PreparationFailed(e.0))?;
            let mut answers = Answers::default();
            if source.stage == Stage::Compute {
                for (i, local) in answers.local.iter_mut().enumerate() {
                    *local = u16::try_from(request::u32_at(&program.control, 0x748 + i * 4))
                        .map_err(|_| ServiceError::BadProgram("archive compute local size"))?;
                }
                if program.control.get(0x860..0x864) == Some(b"DKC1") {
                    answers.shared_bytes = request::u32_at(&program.control, 0x868);
                }
            }
            // Other answer fields are UNKNOWN, not float/2D assumptions. The
            // strict compiler job refuses their first actual semantic query.
            let request = ShaderRequest {
                stage: source.stage,
                control: &program.control,
                code: &program.code,
                c1: &[],
                answers: &answers,
            };
            let (mut prepared, c1) =
                super::resolve::prepare_map(&request, &plan.host, &plan.identity, None)
                    .map_err(super::fail::map_prepare)?;
            prepared.source_only = true;
            prepared.key = ticket;
            let input = identity::input_id(
                &prepared.code_hash,
                &identity::mask_answers(&answers, &UseMask::default()),
            );
            let key = identity::cache_key(&plan.identity, &input);
            let item = Pending {
                source,
                ticket,
                prepared,
                input,
                key,
            };
            if let Some(result @ ArchiveResult::Ready { .. }) = cached.as_ref() {
                if let Some(shader) = self.archive_ready(plan, &item, result)? {
                    plan.classified(&item.source, result)?;
                    if plan.emitted.insert(shader.cache_key) {
                        output.push(shader);
                    }
                    progress(plan.stats.completed, plan.stats.total)?;
                    continue;
                }
                eprintln!(
                    "shader: archive admission {} has missing/invalid output; recompiling exact source",
                    identity::hex_encode(ticket.as_bytes())
                );
            }
            {
                let mut state = lock(&self.shared);
                if !super::translate::ensure_worker(&self.shared, &mut state) {
                    return Err(ServiceError::TranslatorUnavailable);
                }
                state.activity = true;
                state.waits.insert(ticket, Wait { failed: false });
                state.queue.push_back(Job {
                    ticket,
                    control: program.control,
                    code: program.code,
                    c1,
                    answers,
                    prepared,
                });
                self.shared.work.notify_all();
            }
            pending.push(item);
        }
        let mut pulse = Instant::now();
        while !pending.is_empty() {
            let mut advanced = false;
            for i in (0..pending.len()).rev() {
                let result = lock(&self.shared)
                    .archive_results
                    .remove(&pending[i].ticket);
                let Some(result) = result else { continue };
                let item = pending.swap_remove(i);
                let shader = self.archive_ready(plan, &item, &result)?;
                if matches!(result, ArchiveResult::Ready { .. }) && shader.is_none() {
                    return Err(ServiceError::MalformedOutput);
                }
                if let Some(shader) = shader {
                    if plan.emitted.insert(shader.cache_key) {
                        output.push(shader);
                    }
                }
                certificate::write(&plan.admissions, &item.ticket, &result)?;
                plan.classified(&item.source, &result)?;
                advanced = true;
                progress(plan.stats.completed, plan.stats.total)?;
            }
            if pulse.elapsed() >= Duration::from_millis(100) {
                progress(plan.stats.completed, plan.stats.total)?;
                pulse = Instant::now();
            }
            if !advanced && !pending.is_empty() {
                let state = lock(&self.shared);
                drop(
                    self.shared
                        .done
                        .wait_timeout(state, Duration::from_millis(25))
                        .unwrap_or_else(|e| e.into_inner()),
                );
            }
        }
        Ok(Some(output))
    }

    fn archive_ready(
        &mut self,
        plan: &mut ArchivePreparation,
        item: &Pending,
        result: &ArchiveResult,
    ) -> Result<Option<TranslatedShader>, ServiceError> {
        let ArchiveResult::Ready { key, input } = result else {
            return Ok(None);
        };
        if *key != item.key || *input != item.input {
            return Err(ServiceError::PreparationFailed(
                "archive admission identity differs from exact source/host facts".into(),
            ));
        }
        let mut state = lock(&self.shared);
        let shader = if let Some(entry) = state.cache.get(key) {
            if !super::resolve::entry_matches(entry, &item.prepared)
                || entry.use_mask.slots != 0
                || entry.use_mask.attrs != 0
                || entry.use_mask.fouts != 0
            {
                return Ok(None);
            }
            entry.shader.clone()
        } else {
            let Some(entry) = super::pair::read_pair(
                &state,
                key,
                *input,
                super::resolve::reflect_flags(&item.prepared),
            ) else {
                return Ok(None);
            };
            if !super::resolve::entry_matches(&entry, &item.prepared)
                || entry.use_mask.slots != 0
                || entry.use_mask.attrs != 0
                || entry.use_mask.fouts != 0
            {
                return Ok(None);
            }
            super::resolve::insert(&mut state, entry)
        };
        if !plan.protected.contains(key) {
            plan.release.push(*key);
        }
        Ok(Some(shader))
    }
}
