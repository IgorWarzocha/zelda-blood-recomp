//! An accepted publication retains its reservation independently of its consumer.
use super::super::{Coordinator, Error, ReplayEpoch, Writers};
use std::sync::Arc;

pub(super) struct PublicationLease {
    coordinator: Arc<Coordinator>,
    id: u64,
}

impl PublicationLease {
    pub(super) fn acquire(
        coordinator: &Arc<Coordinator>,
        writers: &mut Writers,
        epoch: ReplayEpoch,
        id: u64,
    ) -> Result<Arc<Self>, Error> {
        if writers.active != Some(epoch) {
            return Err(Error::Argument);
        }
        let access = writers.accesses.get_mut(&id).ok_or(Error::Argument)?;
        if !access.consumer_alive {
            return Err(Error::Argument);
        }
        let retained = access
            .publication_retentions
            .checked_add(1)
            .ok_or(Error::Argument)?;
        // Validate and allocate before changing the count. Descriptor probes
        // retain nothing; completion clones share this single accepted lease.
        let lease = Arc::new(Self {
            coordinator: coordinator.clone(),
            id,
        });
        access.publication_retentions = retained;
        Ok(lease)
    }
}

impl Drop for PublicationLease {
    fn drop(&mut self) {
        if let Ok(mut writers) = self.coordinator.state.lock() {
            let retire = writers
                .accesses
                .get_mut(&self.id)
                .ok_or(Error::Argument)
                .and_then(|access| {
                    access.publication_retentions = access
                        .publication_retentions
                        .checked_sub(1)
                        .ok_or(Error::Argument)?;
                    Ok(!access.consumer_alive && access.publication_retentions == 0)
                });
            match retire {
                Ok(true) => {
                    writers.accesses.remove(&self.id);
                }
                Ok(false) => {}
                Err(error) => {
                    let _ = writers.failure.set(error);
                }
            }
        }
        // Poison remains observable; dropping a lease never grants CPU access,
        // releases a PTE, or advances a guest/fault completion frontier.
        self.coordinator.released.notify_all();
    }
}
