//! Immutable input capture lends no renderer and never holds frontend State.
use super::*;
mod statistics;

#[must_use = "execute and commit before returning the submitting guest"]
pub struct PreparationWork {
    runtime: Runtime,
    id: u64,
    preparation: Preparation,
}

#[must_use = "commit the captured packet and release frontend admission"]
pub struct PreparationCompletion {
    id: u64,
    preparation: Preparation,
    result: Result<(snapshots::Packet, state::QueueState), Error>,
}

impl PreparationWork {
    pub fn execute(mut self) -> PreparationCompletion {
        let _trace = platform::frame_trace::Span::begin(
            "packet_capture",
            format_args!(
                "preparation={} queue={} {}",
                self.id,
                self.preparation.queue,
                self.preparation.commands.trace_recipe(),
            ),
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut timing = statistics::Capture::begin();
            let mut inputs = self
                .runtime
                .prepare_inputs(self.preparation.queue, &self.preparation.commands)?;
            timing.mark(0);
            let (mut packet, input_reads) = self.runtime.capture_uniforms(
                inputs.uniforms,
                inputs.storage,
                inputs.fixed,
                inputs.root_storage,
            )?;
            timing.mark(1);
            let closure_reads = self
                .runtime
                .complete_native_root_capture(&mut packet, &mut inputs.roots)?;
            packet.set_native_roots(&self.runtime, inputs.roots);
            timing.mark(2);
            self.runtime.checkpoint_native_targets(&mut packet)?;
            packet.draw_tape =
                crate::native::replay::draw_tape::DrawTape::declare(&self.preparation.commands);
            timing.mark(3);
            timing.report(self.id, &packet, input_reads, closure_reads);
            Ok((
                packet,
                state::QueueState::capture(&self.runtime, self.preparation.queue),
            ))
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

    /// Capture owns immutable command blocks and their semantic leases before
    /// releasing State. Recording/reusing a command buffer cannot mutate that
    /// submission; queue order, source definitions and pool lifetime still can.
    pub fn preparation_blocks_call(&self, name: &str) -> bool {
        self.preparation_in_flight() && !name.starts_with("nvnCommandBuffer")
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
            analyzed.preparation
        })();
        let preparation = match result {
            Ok(values) => values,
            Err(error) => {
                self.asynchronous.capturing = None;
                return Err(error);
            }
        };
        let mut runtime = self.replay_facade();
        // The capture lease excludes frontend binding/lifecycle changes while
        // recording and canonical completion remain independent. Root expansion
        // and pointer collection belong to the loan, not the State mutex.
        state::QueueState::capture(self, preparation.queue)
            .install(&mut runtime, preparation.queue);
        Ok(PreparationWork {
            runtime,
            id,
            preparation,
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
        let (packet, bindings) = completion.result?;
        self.ensure_replay_healthy()?;
        if self.asynchronous.stopped {
            return Err(Error::Unsupported(
                "CPU input capture stopped before enqueue".into(),
            ));
        }
        let p = completion.preparation;
        bindings.install(self, p.queue);
        let sequence = self.recordings.issue_owned();
        let ticket = self.issue(
            p.queue,
            Kind::Commands {
                sequence,
                commands: p.commands,
                waits: p.waits,
            },
            packet,
        )?;
        platform::frame_trace::event(
            "preparation_enqueue",
            format_args!(
                "preparation={} queue={} sequence={sequence} ticket={ticket}",
                completion.id, p.queue
            ),
        );
        Ok(())
    }
}
