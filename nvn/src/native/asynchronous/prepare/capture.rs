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
            self.runtime
                .complete_native_root_capture(&mut packet, &mut self.inputs.roots)?;
            self.runtime
                .checkpoint_native_targets(&mut packet, &self.inputs.roots)?;
            packet.set_native_roots(self.inputs.roots);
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

    pub fn take_preparation_work(
        &mut self,
        analyzed: PreparationAnalyzed,
    ) -> Result<PreparationWork, Error> {
        let id = analyzed.id;
        if self.asynchronous.capturing.map(|(active, _)| active) != Some(id) {
            return Err(Error::Argument);
        }
        let result = (|| {
            self.ensure_replay_healthy()?;
            let preparation = analyzed.preparation?;
            let inputs = self.prepare_inputs(preparation.queue, &preparation.commands)?;
            Ok((preparation, inputs))
        })();
        let (preparation, inputs) = match result {
            Ok(values) => values,
            Err(error) => {
                self.asynchronous.capturing = None;
                return Err(error);
            }
        };
        Ok(PreparationWork {
            runtime: self.replay_facade(),
            id,
            preparation,
            inputs,
        })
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
