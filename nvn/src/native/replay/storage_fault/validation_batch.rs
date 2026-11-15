//! One physical prefix maps each shared immutable verdict arena once.
use super::*;

impl Submitted {
    fn batchable(&self) -> bool {
        !self.evidence_required && self.checks.iter().all(|check| check.capture.is_none())
    }

    pub(in crate::native) fn validate_prefix(
        batches: &[Self],
        completed: &vk::Completed,
    ) -> Result<u64, Error> {
        let mut at = 0;
        let mut count = 0;
        while at < batches.len() {
            // Evidence inspection re-enters its ticket outside the ordinary
            // mapping borrow. Diagnostic captures retain their original
            // per-dispatch failure/save boundary too.
            if !batches[at].batchable() {
                batches[at].validate(completed)?;
                count += batches[at].count();
                at += 1;
                continue;
            }
            let first = at;
            while at < batches.len()
                && at - first < vk::BufferReadbackTicket::MAX_BATCH_TICKETS
                && batches[at].batchable()
            {
                at += 1;
            }
            let group = &batches[first..at];
            let tickets: Vec<_> = group.iter().map(|batch| &batch.ticket).collect();
            count += vk::BufferReadbackTicket::with_batch_ranges(
                &tickets,
                completed,
                |ranges| -> Result<u64, Error> {
                    if ranges.len() != group.len() {
                        return Err(Error::Argument);
                    }
                    let mut count = 0;
                    for (batch, ranges) in group.iter().zip(ranges) {
                        batch.validate_ranges(ranges)?;
                        batch.finish_validation();
                        count += batch.count();
                    }
                    Ok(count)
                },
            )
            .map_err(Error::Renderer)??;
        }
        Ok(count)
    }
}
