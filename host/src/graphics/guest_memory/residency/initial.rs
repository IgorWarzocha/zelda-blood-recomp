//! A guard is page-wide, not a claim that the entire texture was GPU-written.
//! Import unowned backing once; existing producers reach the image via the
//! ordinary ordered alias transfers at the consuming command.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

struct Source {
    life: Weak<dyn Send + Sync>,
    pool: Arc<Pool>,
    storage: u64,
    size: u64,
}

#[derive(Default)]
pub(super) struct Pending {
    any: AtomicBool,
    sources: Mutex<HashMap<u64, Source>>,
}

impl Pending {
    pub(super) fn retire(&self, serial: u64) -> Result<(), BootFault> {
        if self.any.load(Ordering::Acquire) {
            let mut pending = self.sources.lock().map_err(fault)?;
            pending.retain(|_, source| source.pool.serial != serial);
            self.any.store(!pending.is_empty(), Ordering::Release);
        }
        Ok(())
    }

    pub(super) fn register(
        &self,
        id: u64,
        life: Weak<dyn Send + Sync>,
        pool: &Arc<Pool>,
        storage: u64,
        size: u64,
    ) -> Result<(), BootFault> {
        pool.cpu_slice(storage, size)?;
        let mut pending = self.sources.lock().map_err(fault)?;
        pending.retain(|_, source| source.life.strong_count() != 0);
        pending.insert(
            id,
            Source {
                life,
                pool: pool.clone(),
                storage,
                size,
            },
        );
        self.any.store(true, Ordering::Release);
        Ok(())
    }
}

impl Resources {
    pub(in crate::graphics::guest_memory) fn has_pending_image_import(
        &self,
        program: &nvn::Program,
    ) -> bool {
        let pending = &self.images.1;
        pending.any.load(Ordering::Acquire)
            && pending.sources.lock().map_or(true, |sources| {
                program
                    .texture_import_candidates()
                    .any(|image| sources.contains_key(&image.identity()))
            })
    }

    pub(in crate::graphics::guest_memory) fn import_guarded_images<'a>(
        &mut self,
        device: &mut nvn::Device,
        surfaces: impl Iterator<Item = &'a nvn::Surface>,
    ) -> Result<(), BootFault> {
        let pending = &self.images.1;
        if !pending.any.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut sources = pending.sources.lock().map_err(fault)?;
        for surface in surfaces {
            let id = surface.identity();
            let Some(source) = sources.get(&id) else {
                continue;
            };
            if !source.pool.is_live() {
                return Err(fault("guarded NVN texture pool retired"));
            }
            self.coherence.import_image(
                &mut self.aliases,
                device,
                self.space
                    .as_ref()
                    .ok_or_else(|| fault("NVN image import without an address space"))?,
                &source.pool,
                source.storage,
                source.size,
            )?;
            sources.remove(&id);
            if sources.is_empty() {
                pending.any.store(false, Ordering::Release);
                break;
            }
        }
        Ok(())
    }
}
