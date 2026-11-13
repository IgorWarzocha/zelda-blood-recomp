//! Preparation lends artifacts to its bounded pipeline instead of pinning the
//! entire archive. Live compilation keeps its ordinary strong memoization.
use super::Artifact;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

enum Entry {
    Live(Arc<Artifact>),
    Lent(Weak<Artifact>),
}

impl Entry {
    fn get(&self) -> Option<Arc<Artifact>> {
        match self {
            Self::Live(artifact) => Some(Arc::clone(artifact)),
            Self::Lent(artifact) => artifact.upgrade(),
        }
    }
}

pub(super) struct Artifacts {
    entries: HashMap<[u8; 32], Entry>,
    transient: bool,
}

impl Default for Artifacts {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            transient: false,
        }
    }
}

impl Artifacts {
    pub fn preparation() -> Self {
        Self {
            transient: true,
            ..Self::default()
        }
    }

    pub fn transient(&self) -> bool {
        self.transient
    }

    pub fn get(&self, key: &[u8; 32]) -> Option<Arc<Artifact>> {
        self.entries.get(key)?.get()
    }

    pub fn insert(&mut self, key: [u8; 32], artifact: Arc<Artifact>) {
        let entry = if self.transient {
            Entry::Lent(Arc::downgrade(&artifact))
        } else {
            Entry::Live(artifact)
        };
        self.entries.insert(key, entry);
    }

    pub fn extend(&mut self, worker: Self) {
        for (key, entry) in worker.entries {
            if let Some(artifact) = entry.get() {
                self.insert(key, artifact);
            }
        }
    }
}
