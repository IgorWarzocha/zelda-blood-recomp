//! One physical ticket and one staging borrow for an ordered scalar cohort.
use super::*;
use crate::native::DeviceSession;

pub(super) type Key = (u64, u64);
enum Ticket {
    Recorded(vk::RecordedBufferReadback),
    Submitted(vk::BufferReadbackTicket),
}

pub(super) struct Batch {
    pub(super) command: Command,
    epoch: ReplayEpoch,
    recorded: vk::Recorded,
    keys: Vec<Key>,
    ticket: Option<Ticket>,
}

impl Batch {
    pub(super) fn new(
        command: Command,
        epoch: ReplayEpoch,
        keys: Vec<Key>,
        ticket: vk::RecordedBufferReadback,
    ) -> Self {
        Self {
            command,
            epoch,
            recorded: ticket.recorded(),
            keys,
            ticket: Some(Ticket::Recorded(ticket)),
        }
    }

    pub(super) fn bind(&mut self, batch: vk::SubmittedBatch) -> Result<(), Error> {
        if batch.command_buffers().0 != self.recorded.command_buffer()
            || !batch.covers(self.recorded)
            || !matches!(&self.ticket, Some(Ticket::Recorded(_)))
        {
            return Ok(());
        }
        let Some(Ticket::Recorded(ticket)) = self.ticket.take() else {
            return Err(Error::Argument);
        };
        self.ticket = Some(Ticket::Submitted(
            batch
                .bind_buffer_readback(ticket)
                .map_err(Error::Renderer)?,
        ));
        Ok(())
    }
}

impl Executor {
    pub(in crate::native::replay) fn poll_native_pointer_reads(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        let Some(command) = self.command_cursor else {
            return Ok(());
        };
        let reads = &mut self.native_pointer_reads;
        let Some(words) = reads.commands.get_mut().get_mut(&command) else {
            return Ok(());
        };
        let mut completed = None;
        let mut checked_epoch = None;
        let mut resolved = 0;
        reads.batches.retain(|batch| {
            // A later preparation may have invalidated individual words from
            // this cohort. Never install an old payload in a replacement read.
            batch.command != command
                || batch.keys.iter().any(|key| {
                    words
                        .get(key)
                        .is_some_and(|word| word.pending == Some(batch.recorded))
                })
        });
        let mut index = 0;
        while index < reads.batches.len() {
            let batch = &reads.batches[index];
            if batch.command != command {
                index += 1;
                continue;
            }
            // Canonical completion includes the real producer fault verdicts.
            if checked_epoch != Some(batch.epoch) {
                if !runtime.canonical_epoch_done(batch.epoch)? {
                    index += 1;
                    continue;
                }
                checked_epoch = Some(batch.epoch);
                completed = Some(
                    self.gpu
                        .completion_waiter()
                        .poll()
                        .map_err(Error::Renderer)?
                        .ok_or(Error::Argument)?,
                );
            }
            let Some(Ticket::Submitted(ticket)) = &batch.ticket else {
                return Err(Error::Argument);
            };
            ticket
                .with_ranges(completed.as_ref().ok_or(Error::Argument)?, |ranges| {
                    if ranges.len() != batch.keys.len() {
                        return Err(Error::Argument);
                    }
                    for (key, bytes) in batch.keys.iter().zip(ranges.iter().copied()) {
                        if let Some(word) = words.get_mut(key)
                            && word.pending == Some(batch.recorded)
                        {
                            let mut payload = [0; 8];
                            if bytes.len() as u64 != word.span.size {
                                return Err(Error::Argument);
                            }
                            payload[..bytes.len()].copy_from_slice(bytes);
                            word.bytes = Some(payload);
                            word.pending = None;
                            resolved += 1;
                        }
                    }
                    Ok(())
                })
                .map_err(Error::Renderer)??;
            reads.batches.remove(index);
        }
        reads.resolved += resolved;
        Ok(())
    }
}
