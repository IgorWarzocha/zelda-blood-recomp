//! Exact disjoint work ownership and independently counted node outcomes.
use super::*;
use crate::native::replay::preparation::{HybridProgress, SourceProgress};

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
    pub local_indices: Vec<usize>,
    pub remote_indices: Vec<usize>,
    pub local: Counts,
    pub remote: Counts,
    pub local_active: usize,
    seen: Vec<bool>,
    local_source_done: usize,
    local_recipe_done: usize,
    local_source_total: usize,
    local_recipe_total: usize,
}

impl<'a> Work<'a> {
    pub fn new(
        digests: &'a [[u8; 32]],
        recipes: &'a [native_shader::recipes::Recipe],
        share: u8,
    ) -> Result<Self, Error> {
        let total = digests
            .len()
            .checked_add(recipes.len())
            .ok_or(Error::Argument)?;
        let local_indices = sources::assigned_indices(total, share, false);
        let remote_indices = sources::assigned_indices(total, share, true);
        if local_indices.len() + remote_indices.len() != total {
            return Err(failure("work partition does not cover all jobs"));
        }
        let local_recipe_total = local_indices
            .iter()
            .filter(|&&index| index < recipes.len())
            .count();
        let local_source_total = local_indices.len() - local_recipe_total;
        Ok(Self {
            digests,
            recipes,
            local_indices,
            remote_indices,
            local: Counts::default(),
            remote: Counts::default(),
            local_active: 0,
            seen: vec![false; total],
            local_source_done: 0,
            local_recipe_done: 0,
            local_source_total,
            local_recipe_total,
        })
    }

    pub fn expected(&self, index: usize, node: Node) -> Result<[u8; 32], Error> {
        if index >= self.seen.len() || self.seen[index] {
            return Err(failure("duplicate or out-of-range global job index"));
        }
        let assigned = match node {
            Node::Local => &self.local_indices,
            Node::Server => &self.remote_indices,
        };
        if assigned.binary_search(&index).is_err() {
            return Err(failure("job arrived from the wrong preparation node"));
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
            },
            remote_done: self.remote.events,
            remote_total: self.remote_indices.len(),
        }
    }

    pub fn check_local(&self, sources: &sources::Sources) -> Result<(), Error> {
        if self.local.events != self.local_indices.len()
            || self.local.typed != sources.typed
            || self.local.unavailable != sources.unavailable
        {
            return Err(failure(
                "local workers joined without their exact assigned outcomes",
            ));
        }
        Ok(())
    }

    pub fn check_remote(&self, done: &Header) -> Result<(), Error> {
        if self.remote.events != self.remote_indices.len()
            || number(done, "events")? != self.remote.events
            || number(done, "artifacts")? != self.remote.artifacts
            || number(done, "typed")? != self.remote.typed
            || number(done, "unavailable")? != self.remote.unavailable
        {
            return Err(failure(
                "server terminal counts differ from its exact partition",
            ));
        }
        Ok(())
    }

    pub fn check_complete(&self) -> Result<(), Error> {
        if self.seen.iter().any(|seen| !seen) {
            return Err(failure(
                "local/server outcome union does not cover the full work list",
            ));
        }
        Ok(())
    }
}
