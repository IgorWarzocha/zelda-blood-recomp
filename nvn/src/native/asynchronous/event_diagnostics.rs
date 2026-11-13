//! Bounded native event qualification receipts, not continuation authority.
use super::*;
use crate::{native::virtual_pool::Span, record::WaitEvent, recording::Commands};
use std::collections::HashSet;

const SAMPLES: usize = 64;
const SIGNALS: usize = 256;
const OPERATIONS: usize = 12;

struct Signal {
    signal: crate::record::SignalEvent,
    aliases: Vec<Span>,
    receipt: String,
}

#[derive(Default)]
pub(super) struct State {
    seen: HashSet<(u64, u64, usize, bool)>,
    signals: VecDeque<Signal>,
    omitted_signals: u64,
}

fn aliases_overlap(a: &[Span], b: &[Span]) -> bool {
    a.iter().any(|a| {
        b.iter().any(|b| {
            let overlaps = |a: u64, an: u64, b: u64, bn: u64| {
                a < b.saturating_add(bn) && b < a.saturating_add(an)
            };
            (a.serial == b.serial && overlaps(a.offset, a.size, b.offset, b.size))
                || a.cpu_address
                    .zip(b.cpu_address)
                    .is_some_and(|(a0, b0)| overlaps(a0, a.size, b0, b.size))
        })
    })
}

fn operations(
    commands: &Commands,
    start: usize,
) -> (usize, Vec<&'static str>, Option<(usize, &'static str)>) {
    use crate::record::Op;
    let first_gpu = (start..commands.len()).take(4096).find_map(|cursor| {
        let op = commands.get(cursor)?.op();
        matches!(
            op,
            Op::Draw
                | Op::DrawIdx
                | Op::DrawIdxInd
                | Op::DrawMesh
                | Op::DrawMeshInd
                | Op::Dispatch
                | Op::DispatchInd
                | Op::CopyB2B
                | Op::CopyB2T
                | Op::CopyT2B
                | Op::CopyT2T
                | Op::ClearBuf
                | Op::ClearTex
                | Op::ClearColor
                | Op::ClearDs
                | Op::UpdateUb
        )
        .then_some((cursor, op.name()))
    });
    (
        commands.len().saturating_sub(start),
        (start..commands.len())
            .take(OPERATIONS)
            .filter_map(|i| commands.get(i).map(|body| body.op().name()))
            .collect(),
        first_gpu,
    )
}

impl Runtime {
    pub(super) fn observe_submitted_events(
        &self,
        queue: u64,
        job: &Job,
        epoch: ReplayEpoch,
        token: Option<vk::Submitted>,
        events: &[crate::record::SignalEvent],
    ) {
        if events.is_empty() {
            return;
        }
        if crate::native::replay::phase_profile::event_diagnostic_elapsed().is_none() {
            return;
        }
        let Ok(mut state) = self.asynchronous.event_diagnostics.try_lock() else {
            return;
        };
        if state.seen.len() >= SAMPLES {
            return;
        }
        for signal in events.iter().take(OPERATIONS) {
            let aliases = self.gpu_cpu_word_spans(signal.storage.value(), 4);
            let epochs = self.event_diagnostic_epochs(signal.storage.value(), &job.packet);
            let receipt = format!(
                "queue={queue:#x} ticket={} epoch={epoch:?} submitted={token:?} signal={signal:?} [packet_mutation,packet_cpu,event_cpu,last_published_gpu]={epochs:?} aliases={aliases:?}",
                job.ticket,
            );
            if state.signals.len() == SIGNALS {
                state.signals.pop_front();
                state.omitted_signals += 1;
            }
            state.signals.push_back(Signal {
                signal: *signal,
                aliases: aliases.unwrap_or_default(),
                receipt,
            });
        }
        state.omitted_signals += events.len().saturating_sub(OPERATIONS) as u64;
    }

    pub(in crate::native) fn observe_pending_event(
        &self,
        queue: u64,
        cursor: usize,
        commands: &Commands,
        wait: WaitEvent,
        release_epoch: Option<ReplayEpoch>,
    ) {
        let Some(elapsed) = crate::native::replay::phase_profile::event_diagnostic_elapsed() else {
            return;
        };
        let Ok(mut state) = self.asynchronous.event_diagnostics.try_lock() else {
            return;
        };
        if state.seen.len() >= SAMPLES {
            return;
        }
        let window = elapsed.as_secs() / 5;
        let sealed_write_match = state.signals.iter().rev().any(|signal| {
            signal.signal.storage.value() == wait.storage.value()
                && signal.signal.mode == crate::record::EventSignalMode::Write
                && wait.satisfied(signal.signal.value)
        });
        if !state
            .seen
            .insert((window, queue, cursor, sealed_write_match))
        {
            return;
        }
        let Some(jobs) = self.asynchronous.queues.get(&queue) else {
            return;
        };
        let Some(job) = jobs.front() else { return };
        let epochs = self.event_diagnostic_epochs(wait.storage.value(), &job.packet);
        let aliases = self.gpu_cpu_word_spans(wait.storage.value(), 4);
        let counter_aliases = aliases
            .as_ref()
            .map_err(|error| error.clone())
            .and_then(|spans| self.pending_counter_diagnostic(spans));
        let matching: Vec<_> = state
            .signals
            .iter()
            .rev()
            .filter(|signal| {
                signal.signal.storage.value() == wait.storage.value()
                    || aliases
                        .as_ref()
                        .is_ok_and(|a| aliases_overlap(a, &signal.aliases))
            })
            .take(4)
            .map(|signal| signal.receipt.as_str())
            .collect();
        let next = jobs.get(1).map(|job| match &job.kind {
            Kind::Commands {
                sequence,
                commands,
                waits,
            } => format!(
                "ticket={} sequence={sequence} operations={:?} sync_waits={waits:?}",
                job.ticket,
                operations(commands, 0),
            ),
            Kind::Present(_) => format!("ticket={} present", job.ticket),
        });
        eprintln!(
            "nvn.event_qualification sample={} elapsed_ms={} queue={queue:#x} ticket={} cursor={cursor} wait={wait:?} release_epoch={release_epoch:?} remaining=[count,first12ops,first_gpu_cursor_op_scan4096]:{:?} next_job={next:?} queued_jobs={} [packet_mutation,packet_cpu,event_cpu,last_published_gpu]={epochs:?} wait_aliases={aliases:?} pending_counter_aliases=[count,first4(epoch,span_count,first4spans)]={counter_aliases:?} sealed_alias_producers={matching:?} sealed_write_matches_wait={sealed_write_match} producer_history_omitted={}; metadata only, no event read/acquire/continuation proof",
            state.seen.len(),
            elapsed.as_millis(),
            job.ticket,
            operations(commands, cursor + 1),
            jobs.len(),
            state.omitted_signals,
        );
    }
}
