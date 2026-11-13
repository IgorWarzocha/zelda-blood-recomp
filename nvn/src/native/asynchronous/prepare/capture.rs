//! Immutable input capture lends no renderer and never holds frontend State.
use super::*;

#[must_use = "execute and commit before returning the submitting guest"]
pub struct PreparationWork {
    runtime: Runtime,
    id: u64,
    preparation: Preparation,
    inputs: state::Inputs,
}

#[must_use = "commit the captured packet and release frontend admission"]
pub struct PreparationCompletion {
    id: u64,
    preparation: Preparation,
    result: Result<snapshots::Packet, Error>,
}

impl PreparationWork {
    pub fn execute(mut self) -> PreparationCompletion {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut packet = self.runtime.capture_uniforms(
                self.inputs.uniforms,
                self.inputs.storage,
                self.inputs.fixed,
            )?;
            packet.native_roots = self.inputs.roots;
            Ok(packet)
        }))
        .unwrap_or_else(|_| Err(Error::Unsupported("CPU input capture panicked".into())));
        PreparationCompletion {
            id: self.id,
            preparation: self.preparation,
            result,
        }
    }
}

impl Runtime {
    pub fn preparation_in_flight(&self) -> bool {
        self.asynchronous.capturing.is_some()
    }

    pub fn take_preparation_work(&mut self, id: u64) -> Result<Option<PreparationWork>, Error> {
        self.ensure_replay_healthy()?;
        if self.preparation_in_flight()
            // A frontend visibility consumer must commit and invoke atomically.
            // Recording loans, unlike visibility loans, retain a packet epoch.
            || (self.asynchronous.in_flight.is_some()
                && self.asynchronous.recording_packet_epoch.is_none())
        {
            return Ok(None);
        }
        if self.preparation_replay_barrier(id)?.is_some() {
            return Ok(None);
        }
        let mut preparation = self
            .asynchronous
            .preparing
            .remove(&id)
            .ok_or(Error::Argument)?;
        let access = preparation.access.take().ok_or(Error::Argument)?;
        access.run(|| self.read_prepared_operands(&mut preparation.commands))??;
        let inputs = self.prepare_inputs(preparation.queue, &preparation.commands)?;
        // Preserve every mutation after capture starts, even if recording and
        // completion retire all other queued packets while this loan is away.
        let epoch = self.input_capture_epoch()?;
        self.asynchronous.capturing = Some((id, epoch));
        Ok(Some(PreparationWork {
            runtime: self.replay_facade(),
            id,
            preparation,
            inputs,
        }))
    }

    pub fn commit_preparation_work(
        &mut self,
        completion: PreparationCompletion,
    ) -> Result<(), Error> {
        let (id, _) = self.asynchronous.capturing.take().ok_or(Error::Argument)?;
        if id != completion.id {
            return Err(Error::Argument);
        }
        let packet = completion.result?;
        self.ensure_replay_healthy()?;
        if self.asynchronous.stopped {
            return Err(Error::Unsupported(
                "CPU input capture stopped before enqueue".into(),
            ));
        }
        let p = completion.preparation;
        let sequence = self.recordings.issue_owned();
        self.issue(
            p.queue,
            Kind::Commands {
                sequence,
                commands: p.commands,
                waits: p.waits,
            },
            packet,
        )?;
        Ok(())
    }
}
