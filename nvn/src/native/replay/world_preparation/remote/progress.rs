//! Immutable chunk ownership, exact global coverage and real per-node progress.
use super::*;
use crate::native::replay::preparation::{HybridProgress, SourceProgress};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Node {
    Local,
    Server,
}

#[derive(Default)]
pub(super) struct Counts {
    pub events: usize,
    pub artifacts: usize,
    pub typed: usize,
    pub unavailable: usize,
}

pub(super) enum Kind {
    Compute,
    Typed,
    Unavailable,
}

pub(super) struct Work<'a> {
    pub digests: &'a [[u8; 32]],
    pub recipes: &'a [native_shader::recipes::Recipe],
    pub local: Counts,
    pub remote: Counts,
    pub local_active: usize,
    pub local_jobs: Option<std::sync::Arc<crate::native::replay::preparation::jobs::Jobs>>,
    directory: PathBuf,
    chunks: Vec<claims::Chunk>,
    last_refresh: Instant,
    seen: Vec<bool>,
    local_source_done: usize,
    local_recipe_done: usize,
    local_source_total: usize,
    local_recipe_total: usize,
    remote_total: usize,
}

impl<'a> Work<'a> {
    pub fn new(
        digests: &'a [[u8; 32]],
        recipes: &'a [native_shader::recipes::Recipe],
        directory: PathBuf,
    ) -> Result<Self, Error> {
        let total = digests
            .len()
            .checked_add(recipes.len())
            .ok_or(Error::Argument)?;
        let mut work = Self {
            digests,
            recipes,
            directory,
            chunks: Vec::new(),
            last_refresh: Instant::now(),
            local: Counts::default(),
            remote: Counts::default(),
            local_active: 0,
            local_jobs: None,
            seen: vec![false; total],
            local_source_done: 0,
            local_recipe_done: 0,
            local_source_total: 0,
            local_recipe_total: 0,
            remote_total: 0,
        };
        work.refresh(true)?;
        Ok(work)
    }

    pub fn refresh(&mut self, force: bool) -> Result<(), Error> {
        if !force && self.last_refresh.elapsed() < Duration::from_millis(250) {
            return Ok(());
        }
        let current = claims::ledger(&self.directory, self.seen.len())?;
        if !current.starts_with(&self.chunks) {
            return Err(failure("published chunk ownership changed or disappeared"));
        }
        for chunk in &current[self.chunks.len()..] {
            let count = chunk.end - chunk.start;
            match chunk.owner {
                Node::Local => {
                    let recipes = chunk
                        .end
                        .min(self.recipes.len())
                        .saturating_sub(chunk.start);
                    self.local_recipe_total += recipes;
                    self.local_source_total += count - recipes;
                }
                Node::Server => self.remote_total += count,
            }
        }
        self.chunks = current;
        self.last_refresh = Instant::now();
        Ok(())
    }

    pub fn expected(&mut self, index: usize, node: Node) -> Result<[u8; 32], Error> {
        if index >= self.seen.len() || self.seen[index] {
            return Err(failure("duplicate or out-of-range global job index"));
        }
        let chunk = index / sources::CHUNK_SIZE;
        // The event may arrive after our last UI refresh. Its ownership must
        // already be published, so refresh only that newly encountered chunk.
        if chunk >= self.chunks.len() {
            self.refresh(true)?;
        }
        if self
            .chunks
            .get(chunk)
            .is_none_or(|claim| claim.owner != node)
        {
            return Err(failure(
                "job arrived without a matching immutable chunk claim",
            ));
        }
        Ok(self.recipes.get(index).map_or_else(
            || self.digests[index - self.recipes.len()],
            |recipe| recipe.identity,
        ))
    }

    pub fn record(&mut self, index: usize, node: Node, kind: Kind) {
        self.seen[index] = true;
        if node == Node::Local {
            if index < self.recipes.len() {
                self.local_recipe_done += 1;
            } else {
                self.local_source_done += 1;
            }
        }
        let count = match node {
            Node::Local => &mut self.local,
            Node::Server => &mut self.remote,
        };
        count.events += 1;
        match kind {
            Kind::Compute => count.artifacts += 1,
            Kind::Typed => count.typed += 1,
            Kind::Unavailable => count.unavailable += 1,
        }
    }

    pub fn snapshot(&self) -> HybridProgress {
        HybridProgress {
            local: SourceProgress {
                examined: self.local_source_done,
                total: self.local_source_total,
                typed_done: self.local_recipe_done,
                typed_total: self.local_recipe_total,
                active: self.local_active,
                jobs: self.local_jobs.clone(),
            },
            remote_done: self.remote.events,
            remote_total: self.remote_total,
        }
    }

    pub fn check_local(&mut self, sources: &sources::Sources) -> Result<(), Error> {
        self.refresh(true)?;
        self.check_claims_complete()?;
        if self.local.events != self.local_source_total + self.local_recipe_total
            || self.local.typed != sources.typed
            || self.local.unavailable != sources.unavailable
        {
            return Err(failure(
                "local workers joined without their exact claimed outcomes",
            ));
        }
        Ok(())
    }

    pub fn check_remote(&mut self, done: &Header) -> Result<(), Error> {
        self.refresh(true)?;
        self.check_claims_complete()?;
        if self.remote.events != self.remote_total
            || number(done, "events")? != self.remote.events
            || number(done, "artifacts")? != self.remote.artifacts
            || number(done, "typed")? != self.remote.typed
            || number(done, "unavailable")? != self.remote.unavailable
        {
            return Err(failure(
                "server terminal counts differ from its exact claims",
            ));
        }
        Ok(())
    }

    pub fn check_complete(&mut self) -> Result<(), Error> {
        self.refresh(true)?;
        self.check_claims_complete()?;
        if self.seen.iter().any(|seen| !seen) {
            return Err(failure(
                "node outcome union does not cover the full work list",
            ));
        }
        Ok(())
    }

    fn check_claims_complete(&self) -> Result<(), Error> {
        if self.chunks.len() != self.seen.len().div_ceil(sources::CHUNK_SIZE) {
            return Err(failure(
                "node ended before the global work list was fully claimed",
            ));
        }
        Ok(())
    }
}
