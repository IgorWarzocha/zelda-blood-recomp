use super::{Error, Executor, Runtime};
use crate::record::{Body, WaitEvent};

pub(super) enum EventStep {
    NotEvent,
    Done,
    /// Release the runtime mutex and retain the replay cursor before waiting.
    /// Retrying may not replay the already physically completed prefix.
    Wait(WaitEvent),
}

impl Executor {
    pub(super) fn replay_event(
        &mut self,
        runtime: &Runtime,
        body: &Body,
    ) -> Result<EventStep, Error> {
        match body {
            Body::SignalEvent(signal) => {
                self.release_events.push(*signal);
                Ok(EventStep::Done)
            }
            Body::WaitEvent(wait) => {
                // Inspect the canonical word after its actual byte producers,
                // without accessing or releasing neighbouring guest PTE bytes.
                let spans = runtime.gpu_cpu_word_spans(wait.storage.value(), 4)?;
                runtime.counter_span_dependency(&spans)?;
                self.canonical_buffer_span_read_barrier(runtime, &spans)?;
                let snapshot = runtime.canonical_event_snapshot(wait.storage.value())?;
                let ready =
                    wait.satisfied(snapshot.value) && runtime.event_producer_done(&snapshot)?;
                platform::frame_trace::event(
                    "event_wait",
                    format_args!(
                        "command={:?} address={} mode={:?} wanted={} observed={} ready={ready} producer_epoch={:?} cpu_epoch={}",
                        self.producer_command,
                        wait.storage.value(),
                        wait.mode,
                        wait.value,
                        snapshot.value,
                        snapshot.gpu_epoch,
                        snapshot.cpu_epoch
                    ),
                );
                super::phase_profile::observe_wait(
                    self.producer_command,
                    *wait,
                    snapshot.value,
                    ready,
                );
                if ready {
                    let _trace = platform::frame_trace::Span::begin(
                        "event_cpu_acquire",
                        format_args!(
                            "command={:?} cpu_epoch={} gpu_epoch={:?}",
                            self.producer_command, snapshot.cpu_epoch, snapshot.gpu_epoch
                        ),
                    );
                    runtime.acquire_uniforms(snapshot.cpu_epoch)?;
                    self.begin_source_observation(runtime);
                    Ok(EventStep::Done)
                } else {
                    Ok(EventStep::Wait(*wait))
                }
            }
            _ => Ok(EventStep::NotEvent),
        }
    }
}
