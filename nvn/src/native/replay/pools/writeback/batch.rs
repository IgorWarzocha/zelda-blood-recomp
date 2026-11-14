//! Borrow only already completed prefix tickets; preserve every ordered boundary.
use super::*;

impl BufferWriteback {
    pub(in crate::native) fn apply_completed_prefix(
        writes: &[&Self],
        runtime: &Runtime,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
        let mut at = 0;
        while at < writes.len() {
            if let SubmittedTicket::Canonical(submitted) = writes[at].ticket {
                if !completed.covers(submitted) {
                    return Err(Error::Renderer(vk::Error::Phase));
                }
                for destination in &writes[at].destinations {
                    destination
                        .shadow
                        .apply_canonical(runtime, destination.writer)?;
                }
                at += 1;
                continue;
            }
            let begin = at;
            let mut tickets = Vec::new();
            let mut bytes = 0u64;
            while at < writes.len() && tickets.len() < vk::BufferReadbackTicket::MAX_BATCH_TICKETS {
                let SubmittedTicket::Snapshot(ticket) = &writes[at].ticket else {
                    break;
                };
                if !tickets.is_empty() && bytes.saturating_add(writes[at].bytes) > 32 * 1024 * 1024
                {
                    break;
                }
                bytes += writes[at].bytes;
                tickets.push(ticket);
                at += 1;
            }
            let writes = &writes[begin..at];
            vk::BufferReadbackTicket::with_batch_ranges(&tickets, completed, |snapshots| {
                if snapshots.len() != writes.len() {
                    return Err(Error::Argument);
                }
                let mut shadow: Option<&Arc<Shadow>> = None;
                let mut group = Vec::with_capacity(64);
                for (write, snapshots) in writes.iter().zip(snapshots) {
                    if snapshots.len() != write.destinations.len() {
                        return Err(Error::Argument);
                    }
                    for (destination, bytes) in
                        write.destinations.iter().zip(snapshots.iter().copied())
                    {
                        if let Some(previous) = shadow {
                            if group.len() == 64 || !Arc::ptr_eq(previous, &destination.shadow) {
                                previous.apply_batch(runtime, &group)?;
                                group.clear();
                            }
                        }
                        shadow = Some(&destination.shadow);
                        group.push((destination.writer, bytes));
                    }
                }
                // Distinct Shadows can name physical CPU aliases. Never
                // reorder across them merely to enlarge a same-owner group.
                if let Some(shadow) = shadow {
                    shadow.apply_batch(runtime, &group)?;
                }
                Ok(())
            })
            .map_err(Error::Renderer)??;
            for write in writes {
                crate::native::replay::textures::traffic::readback(write.bytes);
            }
        }
        Ok(())
    }
}
