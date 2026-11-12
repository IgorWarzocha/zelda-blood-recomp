//! Immutable snapshots merge at the canonical publication boundary.
use super::{Error, Runtime, Shadow};

impl Shadow {
    /// Called only behind a real Completed proof for the host-release barrier.
    /// The GPU already wrote canonical RAM. Advance metadata, not bytes.
    pub(in crate::native::replay::pools) fn apply_canonical(
        &self,
        runtime: &Runtime,
        writer: u64,
    ) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let result = (|| {
            if !self.canonical {
                return Err(Error::Argument);
            }
            let range = state
                .publications
                .get(&writer)
                .filter(|p| p.submitted)
                .ok_or(Error::Argument)?
                .range
                .clone();
            let super::BackingLease::Guest { memory, base, .. } = &self.backing else {
                return Err(Error::Argument);
            };
            memory
                .lock()
                .map_err(|_| Error::Argument)?
                .note_external_write(
                    ::memory::GuestAddr::new(
                        base.checked_add(range.start as u64)
                            .ok_or(Error::Argument)?,
                    ),
                    range.len() as u64,
                )
                .map_err(|_| Error::Argument)?;
            runtime.note_gpu_write_ranges(
                self.span.serial,
                &[(range.start as u64, range.len() as u64)],
            )?;
            state.writers.retain(|w| w.publication != Some(writer));
            state.publications.remove(&writer);
            Ok(())
        })();
        if result.is_err() {
            state.faulted = true;
            self.faulted
                .store(true, std::sync::atomic::Ordering::Release);
        }
        result
    }
}
