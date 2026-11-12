//! Canonical image dependencies park one command, not the recording owner.
use super::{Error, Executor, Runtime};
use crate::native::ReplayEpoch;
use std::collections::{BTreeMap, HashMap};

pub(super) type CommandKey = (u64, u64, usize);

#[derive(Clone, Copy)]
pub(super) struct Owner {
    pub serial: u64,
    pub image: u64,
    pub image_generation: u64,
    pub canonical_generation: u64,
}

struct PendingConsumer {
    epoch: ReplayEpoch,
    owners: Vec<Owner>,
    published: bool,
    _leases: crate::texture_lifetime::Leases,
}

#[derive(Default)]
pub(super) struct Consumers {
    commands: BTreeMap<CommandKey, PendingConsumer>,
    owners: HashMap<u64, ReplayEpoch>,
    submitted: u64,
    resumed: u64,
    other_queue_commands: u64,
}

impl Consumers {
    pub(super) fn pinned(&self, serial: u64) -> bool {
        self.owners.contains_key(&serial)
    }
    pub(super) fn dependency(&self, serial: u64) -> Option<ReplayEpoch> {
        self.owners.get(&serial).copied()
    }
}

impl Executor {
    fn image_consumer_key(&self) -> Result<CommandKey, Error> {
        self.command_cursor.ok_or(Error::Argument)
    }

    pub(super) fn can_suspend_image_consumer(&self, runtime: &Runtime) -> bool {
        runtime.replay_recording && self.preparing_native_images && !self.audit.enabled()
    }

    /// Only typed-image preparation can suspend here: the consuming guest
    /// draw/dispatch has not issued. Post-operation writebacks cannot restart.
    pub(super) fn suspend_image_consumer(
        &mut self,
        runtime: &Runtime,
        serials: &[u64],
    ) -> Result<(), Error> {
        let key = self.image_consumer_key()?;
        if self.image_consumers.commands.contains_key(&key) {
            return Err(Error::Argument);
        }
        if serials.is_empty() {
            return Err(Error::Argument);
        }
        // Resolve every dependency before recording the first snapshot. A
        // suspended batch must not strand a partial generation without tickets.
        for &serial in serials {
            if let Some(epoch) = self.image_consumers.dependency(serial) {
                return Err(Error::ReplayDependency(epoch));
            }
        }
        let epoch = runtime.active_replay_epoch()?;
        let mut owners = Vec::with_capacity(serials.len());
        let mut tasks = Vec::with_capacity(serials.len());
        for &serial in serials {
            let (owner, task) = self.record_image_consumer_owner(runtime, serial)?;
            owners.push(owner);
            tasks.push(task);
        }
        // The ordinary prefix path seals/binds exactly once and hands these
        // immutable tickets to FIFO fault-checked canonical completion.
        self.recorded_image_writebacks.extend(tasks);
        for owner in &owners {
            self.image_consumers.owners.insert(owner.serial, epoch);
        }
        self.image_consumers.commands.insert(
            key,
            PendingConsumer {
                epoch,
                owners,
                published: false,
                _leases: runtime.texture_owners.lease(serials.iter().copied()),
            },
        );
        self.image_consumers.submitted += 1;
        let count = self.image_consumers.submitted;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: EXPERIMENT resumable image consumers submitted={count} resumed={} images={} epoch={}; renderer returned through checked canonical prefix, consuming guest operation not issued",
                self.image_consumers.resumed,
                serials.len(),
                epoch.0
            );
        }
        Err(Error::ReplayDependency(epoch))
    }

    /// Any recording loan may retire published dependencies. Otherwise an
    /// older ready queue could starve the originating queue while holding its
    /// completed owner pin. Publication alone never mutates renderer owners.
    pub(super) fn poll_image_consumers(&mut self, runtime: &Runtime) -> Result<(), Error> {
        let mut completed = Vec::new();
        for (&key, consumer) in &self.image_consumers.commands {
            if !consumer.published && runtime.canonical_epoch_done(consumer.epoch)? {
                completed.push((key, consumer.owners.clone()));
            }
        }
        for (key, owners) in completed {
            for owner in &owners {
                self.complete_image_consumer_owner(runtime, *owner)?;
            }
            for owner in owners {
                self.image_consumers.owners.remove(&owner.serial);
            }
            self.image_consumers
                .commands
                .get_mut(&key)
                .ok_or(Error::Argument)?
                .published = true;
        }
        Ok(())
    }

    pub(super) fn resume_image_consumer(&mut self) -> Result<(), Error> {
        let key = self.image_consumer_key()?;
        if self
            .image_consumers
            .commands
            .iter()
            .any(|(other, consumer)| other.0 != key.0 && !consumer.published)
        {
            self.image_consumers.other_queue_commands += 1;
        }
        let Some(consumer) = self.image_consumers.commands.get(&key) else {
            return Ok(());
        };
        if !consumer.published {
            return Err(Error::ReplayDependency(consumer.epoch));
        }
        self.image_consumers.commands.remove(&key);
        self.image_consumers.resumed += 1;
        let count = self.image_consumers.resumed;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: EXPERIMENT resumable image consumers resumed={count} submitted={} other_queue_commands_while_pending={}; canonical generations validated before renderer ownership retirement",
                self.image_consumers.submitted, self.image_consumers.other_queue_commands
            );
        }
        Ok(())
    }
}
