//! Forked compilers share immutable products while real consumers own them.
use super::{Artifact, CompileFailure, Compiler, Source, artifact_store, optimizer};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

type Key = [u8; 32];
type Product = Result<Option<Arc<Artifact>>, CompileFailure>;
type Flight = OnceLock<Product>;

#[derive(Default)]
struct Index {
    artifacts: HashMap<Key, Weak<Artifact>>,
    loads: HashMap<Key, Weak<Flight>>,
    insertions: usize,
}

impl Index {
    fn prune(&mut self) {
        self.insertions += 1;
        let indexed = self.artifacts.len() + self.loads.len();
        if self.insertions >= 128.max(indexed / 4) {
            self.artifacts.retain(|_, value| value.strong_count() != 0);
            self.loads.retain(|_, value| value.strong_count() != 0);
            self.insertions = 0;
        }
    }
}

#[derive(Default)]
pub(in crate::native) struct Shared {
    index: Mutex<Index>,
}

fn poisoned() -> CompileFailure {
    CompileFailure::SourcePersistence("shared native artifact index poisoned".into())
}

impl Shared {
    pub(super) fn get(&self, key: &Key) -> Result<Option<Arc<Artifact>>, CompileFailure> {
        let mut index = self.index.lock().map_err(|_| poisoned())?;
        let artifact = index.artifacts.get(key).and_then(Weak::upgrade);
        if artifact.is_none() {
            index.artifacts.remove(key);
        }
        Ok(artifact)
    }

    fn publish(&self, key: Key, artifact: Arc<Artifact>) -> Result<Arc<Artifact>, CompileFailure> {
        let mut index = self.index.lock().map_err(|_| poisoned())?;
        if let Some(existing) = index.artifacts.get(&key).and_then(Weak::upgrade) {
            drop(index);
            if !Arc::ptr_eq(&existing, &artifact) && *existing != *artifact {
                return Err(CompileFailure::SourcePersistence(
                    "same native artifact key produced different complete products".into(),
                ));
            }
            return Ok(existing);
        }
        index.prune();
        index.artifacts.insert(key, Arc::downgrade(&artifact));
        Ok(artifact)
    }

    fn load(&self, key: Key, load: impl FnOnce() -> Product) -> Product {
        let flight = {
            let mut index = self.index.lock().map_err(|_| poisoned())?;
            if let Some(artifact) = index.artifacts.get(&key).and_then(Weak::upgrade) {
                return Ok(Some(artifact));
            }
            if let Some(flight) = index.loads.get(&key).and_then(Weak::upgrade) {
                flight
            } else {
                let flight = Arc::new(Flight::new());
                index.prune();
                index.loads.insert(key, Arc::downgrade(&flight));
                flight
            }
        };
        // Only same-key ingestion waits here. No index mutex spans file I/O,
        // decompression, typed decoding or complete artifact validation.
        // Missing files and errors live only through concurrent callers, so a
        // later remote publication can be observed by the next lookup.
        flight
            .get_or_init(|| {
                load()?
                    .map(|artifact| self.publish(key, artifact))
                    .transpose()
            })
            .clone()
    }

    pub(in crate::native) fn extend(&self, other: &Self) -> Result<(), CompileFailure> {
        let products: Vec<_> = other
            .index
            .lock()
            .map_err(|_| poisoned())?
            .artifacts
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect();
        for (key, artifact) in products {
            if let Some(artifact) = artifact.upgrade() {
                self.publish(key, artifact)?;
            }
        }
        Ok(())
    }
}

impl Compiler {
    pub(in crate::native) fn cached_artifact(&mut self, key: &Key) -> Product {
        if let Some(artifact) = self.artifacts.get(key) {
            return Ok(Some(artifact));
        }
        let artifact = self.shared.get(key)?;
        if let Some(artifact) = &artifact {
            self.artifacts.insert(*key, Arc::clone(artifact));
        }
        Ok(artifact)
    }

    pub(in crate::native) fn stored_artifact(
        &mut self,
        key: &Key,
        source: &Source,
        reject_large: bool,
    ) -> Product {
        let Some(root) = &self.directory else {
            return Ok(None);
        };
        let artifact = self.shared.load(*key, || {
            let artifact = artifact_store::load(root, key, source)
                .map_err(CompileFailure::SourcePersistence)?;
            if let Some(artifact) = &artifact
                && platform::frame_trace::event_enabled("native_shader_store_load")
            {
                platform::frame_trace::event(
                    "native_shader_store_load",
                    format_args!(
                        "key={} words={}",
                        crate::identity::hex_encode(key),
                        artifact.spirv.len(),
                    ),
                );
            }
            Ok(artifact
                .filter(|artifact| !reject_large || !optimizer::policy::large_cfg(artifact))
                .map(Arc::new))
        })?;
        if let Some(artifact) = &artifact {
            self.artifacts.insert(*key, Arc::clone(artifact));
        }
        Ok(artifact)
    }

    pub(in crate::native) fn publish_artifact(
        &mut self,
        key: Key,
        artifact: Arc<Artifact>,
    ) -> Result<Arc<Artifact>, CompileFailure> {
        let artifact = self.shared.publish(key, artifact)?;
        self.artifacts.insert(key, Arc::clone(&artifact));
        Ok(artifact)
    }
}
