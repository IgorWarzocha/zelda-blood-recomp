//! Canonical image dependencies park one command, not the recording owner.
use super::{Error, Executor};
use crate::native::DeviceSession;
use crate::native::ReplayEpoch;
use std::collections::{BTreeMap, HashMap};

pub(super) type CommandKey = (u64, u64, usize);

#[derive(Clone, Copy)]
pub(super) struct Owner {
    pub serial: u64,
    pub image: u64,
    pub image_generation: u64,
    pub canonical_generation: u64,
    pub epoch: ReplayEpoch,
}

struct PendingConsumer {
    owners: Vec<Owner>,
    published: bool,
    _leases: crate::texture_lifetime::Leases,
}

impl PendingConsumer {
    fn pending_epoch(&self, runtime: &DeviceSession) -> Result<Option<ReplayEpoch>, Error> {
        for owner in &self.owners {
            if !runtime.canonical_epoch_done(owner.epoch)? {
                return Ok(Some(owner.epoch));
            }
        }
        Ok(None)
    }
}

#[derive(Default)]
pub(super) struct Consumers {
    commands: BTreeMap<CommandKey, PendingConsumer>,
    owners: HashMap<u64, ReplayEpoch>,
    visibility_pins: HashMap<u64, usize>,
    submitted: u64,
    resumed: u64,
    other_queue_commands: u64,
    last_command: Option<CommandKey>,
    same_command_attempts: u64,
}

impl Consumers {
    pub(super) fn pinned(&self, serial: u64) -> bool {
        self.owners.contains_key(&serial) || self.visibility_pinned(serial)
    }
    pub(super) fn visibility_pinned(&self, serial: u64) -> bool {
        self.visibility_pins.contains_key(&serial)
    }
    pub(super) fn pin_visibility(&mut self, serial: u64) {
        *self.visibility_pins.entry(serial).or_default() += 1;
    }
    pub(super) fn unpin_visibility(&mut self, serial: u64) -> Result<(), Error> {
        let count = self
            .visibility_pins
            .get_mut(&serial)
            .ok_or(Error::Argument)?;
        *count -= 1;
        if *count == 0 {
            self.visibility_pins.remove(&serial);
        }
        Ok(())
    }
    pub(super) fn dependency(&self, serial: u64) -> Option<ReplayEpoch> {
        self.owners.get(&serial).copied()
    }
}

impl Executor {
    fn image_consumer_key(&self) -> Result<CommandKey, Error> {
        self.command_cursor.ok_or(Error::Argument)
    }

    pub(super) fn can_suspend_image_consumer(&self, runtime: &DeviceSession) -> bool {
        runtime.phase.recording()
            && self.command_cursor.is_some()
            && self.preparing_image_consumer
            && !self.audit.enabled()
    }

    /// A live replay command can leave its prefix with the completion worker.
    pub(super) fn replay_command(&self, runtime: &DeviceSession) -> bool {
        runtime.phase.recording() && self.command_cursor.is_some() && !self.audit.enabled()
    }

    /// Suspension retries the command. That is only sound before its GPU
    /// operation has been recorded.
    pub(super) fn replay_can_retry(&self, runtime: &DeviceSession) -> bool {
        self.replay_command(runtime) && !self.guest_operation_recorded
    }

    /// View and typed-image admission precede the consuming guest operation.
    /// Post-operation writebacks and synchronous CPU admission cannot restart.
    pub(super) fn suspend_image_consumer(
        &mut self,
        runtime: &DeviceSession,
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
                return Err(Error::blocked_on_replay(epoch));
            }
        }
        let epoch = runtime.active_replay_epoch()?;
        let mut owners = Vec::with_capacity(serials.len());
        let mut tasks = Vec::with_capacity(serials.len());
        let mut reused = 0;
        for &serial in serials {
            let (owner, task) = self.record_image_consumer_owner(runtime, serial)?;
            owners.push(owner);
            if let Some(task) = task {
                tasks.push(task);
            } else {
                reused += 1;
            }
        }
        // The ordinary prefix path seals/binds exactly once and hands these
        // immutable tickets to FIFO fault-checked canonical completion.
        for task in tasks {
            self.open.publications.image(task)?;
        }
        for owner in &owners {
            self.memory.images.invalidate(owner.serial);
            self.image_consumers
                .owners
                .insert(owner.serial, owner.epoch);
        }
        self.image_consumers.commands.insert(
            key,
            PendingConsumer {
                owners,
                published: false,
                _leases: runtime.shared.texture_owners.lease(serials.iter().copied()),
            },
        );
        self.image_consumers.submitted += 1;
        if self.image_consumers.last_command == Some(key) {
            self.image_consumers.same_command_attempts += 1;
        } else {
            self.image_consumers.last_command = Some(key);
            self.image_consumers.same_command_attempts = 1;
        }
        let count = self.image_consumers.submitted;
        if count.is_power_of_two() {
            let owner = self.image_consumers.commands[&key].owners[0];
            eprintln!(
                "nvn: resumable image consumers submitted={count} resumed={} images={} reused_tickets={reused} new_snapshot_epoch={} command={key:?} consecutive_same_command={} first_owner={} image_generation={} canonical_generation={}; renderer returned through checked canonical prefix, consuming guest operation not issued",
                self.image_consumers.resumed,
                serials.len(),
                epoch.0,
                self.image_consumers.same_command_attempts,
                owner.serial,
                owner.image_generation,
                owner.canonical_generation,
            );
        }
        let consumer = &self.image_consumers.commands[&key];
        if let Some(epoch) = consumer.pending_epoch(runtime)? {
            return Err(Error::blocked_on_replay(epoch));
        }
        // An existing snapshot may finish during admission. Retire its exact
        // identity now instead of yielding on an already-completed epoch.
        self.complete_ready_image_consumer(runtime, key)?;
        self.finish_image_consumer(key)
    }

    /// Any recording loan may retire published dependencies. Otherwise an
    /// older ready queue could starve the originating queue while holding its
    /// completed owner pin. Publication alone never mutates renderer owners.
    pub(super) fn poll_image_consumers(&mut self, runtime: &DeviceSession) -> Result<(), Error> {
        let mut completed = Vec::new();
        for (&key, consumer) in &self.image_consumers.commands {
            if !consumer.published && consumer.pending_epoch(runtime)?.is_none() {
                completed.push(key);
            }
        }
        for key in completed {
            self.complete_ready_image_consumer(runtime, key)?;
        }
        Ok(())
    }

    fn complete_ready_image_consumer(
        &mut self,
        runtime: &DeviceSession,
        key: CommandKey,
    ) -> Result<(), Error> {
        let owners = self
            .image_consumers
            .commands
            .get(&key)
            .ok_or(Error::Argument)?
            .owners
            .clone();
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
        Ok(())
    }

    pub(super) fn resume_image_consumer(&mut self, runtime: &DeviceSession) -> Result<(), Error> {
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
            if let Some(epoch) = consumer.pending_epoch(runtime)? {
                return Err(Error::blocked_on_replay(epoch));
            }
            self.complete_ready_image_consumer(runtime, key)?;
        }
        self.finish_image_consumer(key)
    }

    fn finish_image_consumer(&mut self, key: CommandKey) -> Result<(), Error> {
        self.image_consumers
            .commands
            .remove(&key)
            .ok_or(Error::Argument)?;
        self.image_consumers.resumed += 1;
        let count = self.image_consumers.resumed;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: resumable image consumers resumed={count} submitted={} other_queue_commands_while_pending={}; canonical generations validated before renderer ownership retirement",
                self.image_consumers.submitted, self.image_consumers.other_queue_commands
            );
        }
        Ok(())
    }
}
