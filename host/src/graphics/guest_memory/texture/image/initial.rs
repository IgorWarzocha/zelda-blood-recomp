//! A CPU texture seed owns the same packed bytes the eager path would read.
//! Captured input is neither raw-pool authority nor a descriptor/view owner.
use super::*;
use memory::{CpuSourceStamp, GuestAddr};
use std::sync::Mutex;

pub(in crate::graphics::guest_memory::texture) struct CpuSeed {
    key: Option<sharing::Key>,
    pub(in crate::graphics::guest_memory::texture) stamp: Option<CpuSourceStamp>,
    state: Mutex<SeedState>,
}

enum SeedState {
    Packed(Vec<u8>),
    Image(nvn::Surface),
}

pub(super) enum SeedResidency {
    Packed(u64),
    Image(u64),
}

impl CpuSeed {
    /// An installed product already owns its upload and registry publication.
    /// Lending it consumes this seed's original cut, never fresh CPU authority.
    pub(super) fn installed_surface(&self) -> Result<Option<nvn::Surface>, BootFault> {
        Ok(match &*self.state.lock().map_err(fault)? {
            SeedState::Image(surface) => Some(surface.clone()),
            SeedState::Packed(_) => None,
        })
    }

    pub(super) fn residency(&self) -> Result<SeedResidency, BootFault> {
        Ok(match &*self.state.lock().map_err(fault)? {
            SeedState::Packed(bytes) => SeedResidency::Packed(bytes.len() as u64),
            SeedState::Image(surface) => SeedResidency::Image(surface.identity()),
        })
    }

    pub(super) fn realize(
        self: &Arc<Self>,
        owner: &TextureBinding,
        create: impl FnOnce(&[u8]) -> Result<nvn::Surface, BootFault>,
    ) -> Result<nvn::Surface, BootFault> {
        let mut state = self.state.lock().map_err(fault)?;
        let bytes = match &*state {
            SeedState::Packed(bytes) => bytes,
            SeedState::Image(surface) => return Ok(surface.clone()),
        };
        let surface = create(bytes)?;
        *state = SeedState::Image(surface.clone());
        drop(state);
        if let Some(key) = self.key {
            owner
                .owner
                .shared
                .lock()
                .map_err(fault)?
                .publish_cpu(key, self, &surface);
        }
        Ok(surface)
    }
}

impl TextureBinding {
    /// Capture before accepting the logical sampled view. A guarded range
    /// still needs the original import into the accepted alias plane.
    pub(super) fn capture_cpu(
        &self,
        device: &nvn::Device,
        state: &mut State,
    ) -> Result<bool, BootFault> {
        if state.captured.is_some() || state.surface.is_some() {
            return Ok(true);
        }
        let Some(source) = self.owner.pool.source else {
            return Err(fault("NVN CPU image capture without CPU storage"));
        };
        let base = add(source, self.storage - self.owner.pool.address)?;
        let size = self.layout.size;
        let mut memory = self
            .owner
            .space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        if memory.cpu_guard().is_some_and(|g| g.overlaps(base, size)) {
            return Ok(false);
        }
        let key = self.share_key(device)?;
        if let Some(key) = key
            && let Some(found) = self
                .owner
                .shared
                .lock()
                .map_err(fault)?
                .reuse(key, Some(&mut memory))?
        {
            match found {
                sharing::Shared::Surface(image) => state.surface = Some(image),
                sharing::Shared::Packed(seed) => state.captured = Some(seed),
            }
            return Ok(true);
        }
        let addr = GuestAddr::new(base);
        let stamp = if key.is_some() {
            memory
                .cpu_source_stamp(addr, size)
                .map_err(|detail| BootFault::Memory { detail })?
        } else {
            None
        };
        let mut bytes = vec![0; length(size)?];
        memory
            .read(addr, &mut bytes)
            .map_err(|detail| BootFault::Memory { detail })?;
        let seed = Arc::new(CpuSeed {
            key,
            stamp,
            state: Mutex::new(SeedState::Packed(bytes)),
        });
        if let Some(key) = key
            && seed.stamp.is_some()
        {
            self.owner
                .shared
                .lock()
                .map_err(fault)?
                .enroll_cpu(key, &seed);
        }
        state.captured = Some(seed);
        Ok(true)
    }
}
