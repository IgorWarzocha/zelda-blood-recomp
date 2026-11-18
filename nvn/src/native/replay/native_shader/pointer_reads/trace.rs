//! Passive observations of ordered GPU scalar misses and resolved receipts.
use super::*;
use std::collections::VecDeque;

const HISTORY_LIMIT: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub(in crate::native::replay) enum Caller {
    ShaderMemory,
    ImageHandle,
    IndirectDrawCount,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Event {
    CommandReady,
    CommandUnavailable,
    RetainedHit,
    RetainedRejected,
    UnseenInHistory,
    DifferentCut,
    SameCutAbsent,
    CutUnknown,
    CrossCutSameNativeLineage,
    CrossCutChangedNativeLineage,
    CrossCutUnknownLineage,
}

#[derive(Clone, Copy)]
pub(super) struct Issued {
    pub(super) caller: Caller,
    pub(super) gpu_only_buffer: Option<u64>,
}

#[derive(Clone, Copy)]
struct Witness {
    span: Span,
    pool: (u64, u64),
    buffer: u64,
    native: u64,
    copies: u64,
}

impl Witness {
    fn from_read(read: &Read, buffer: Option<u64>) -> Option<Self> {
        Some(Self {
            span: read.span,
            pool: (read.pool_serial, read.generation),
            buffer: buffer?,
            native: read.version,
            copies: read.copies?,
        })
    }

    fn compare(self, other: Self) -> Event {
        // Only exact GPU-only device spans have both full native witnesses.
        // Neither a mixed-source plan nor another mapping/Shadow supplies
        // comparable copy lineage. This is not a cross-cut authority check.
        if self.pool != other.pool
            || self.buffer != other.buffer
            || self.span.serial != other.span.serial
            || self.span.offset != other.span.offset
            || self.span.size != other.span.size
            || self.span.cpu_address.is_some()
            || other.span.cpu_address.is_some()
        {
            return Event::CrossCutUnknownLineage;
        }
        if self.native == other.native && self.copies == other.copies {
            Event::CrossCutSameNativeLineage
        } else {
            Event::CrossCutChangedNativeLineage
        }
    }
}

#[derive(Clone, Copy)]
struct Previous {
    command: Command,
    cut: Cut,
    witness: Option<Witness>,
}

pub(super) struct Trace {
    min_submission: u64,
    history: HashMap<(u64, u64), Previous>,
    fifo: VecDeque<(u64, u64)>,
    evictions: u64,
    counts: [[u64; Event::CrossCutUnknownLineage as usize + 1]; 3],
}

impl Trace {
    pub(super) fn from_env() -> Option<Box<RefCell<Self>>> {
        let value = std::env::var_os("ZELDA_ORDERED_SCALAR_TRACE_MIN_SUBMISSION")?;
        let Some(min_submission) = value.to_str().and_then(|value| value.parse().ok()) else {
            eprintln!("nvn: invalid ZELDA_ORDERED_SCALAR_TRACE_MIN_SUBMISSION; trace disabled");
            return None;
        };
        eprintln!("nvn.ordered_scalar trace_min_submission={min_submission}");
        Some(Box::new(RefCell::new(Self {
            min_submission,
            history: HashMap::new(),
            fifo: VecDeque::new(),
            evictions: 0,
            counts: Default::default(),
        })))
    }

    pub(super) fn selected(&self, command: Command) -> bool {
        command.1 >= self.min_submission
    }

    pub(super) fn miss(&self, range: Range, cut: Option<Cut>) -> Event {
        match (self.history.get(&(range.address, range.size)), cut) {
            (None, _) => Event::UnseenInHistory,
            (Some(_), None) => Event::CutUnknown,
            (Some(last), Some(cut)) if last.cut != cut => Event::DifferentCut,
            (Some(_), Some(_)) => Event::SameCutAbsent,
        }
    }

    pub(super) fn record(
        &mut self,
        caller: Caller,
        event: Event,
        command: Command,
        range: Range,
        cut: Option<Cut>,
    ) {
        let count = &mut self.counts[caller as usize][event as usize];
        *count += 1;
        if *count <= 4 {
            let previous = self
                .history
                .get(&(range.address, range.size))
                .map(|p| (p.command, p.cut));
            eprintln!(
                "nvn.ordered_scalar sample caller={caller:?} event={event:?} count={count} command={command:?} address={:#x} bytes={} cut={cut:?} previous_command_cut={previous:?}",
                range.address, range.size,
            );
        } else if count.is_power_of_two() {
            eprintln!(
                "nvn.ordered_scalar total caller={caller:?} event={event:?} count={count} history_evictions={}",
                self.evictions,
            );
        }
    }

    pub(super) fn observed(&mut self, command: Command, read: &Read, issued: Issued) {
        let key = (read.address, read.span.size);
        let witness = Witness::from_read(read, issued.gpu_only_buffer);
        if let Some(last) = self.history.get(&key).copied() {
            if last.cut != read.cut {
                self.record(
                    issued.caller,
                    last.witness
                        .zip(witness)
                        .map_or(Event::CrossCutUnknownLineage, |(original, current)| {
                            original.compare(current)
                        }),
                    command,
                    Range {
                        address: key.0,
                        size: key.1,
                    },
                    Some(read.cut),
                );
            }
        } else {
            if self.fifo.len() == HISTORY_LIMIT
                && let Some(old) = self.fifo.pop_front()
            {
                self.history.remove(&old);
                self.evictions += 1;
            }
            self.fifo.push_back(key);
        }
        self.history.insert(
            key,
            Previous {
                command,
                cut: read.cut,
                witness,
            },
        );
    }
}
