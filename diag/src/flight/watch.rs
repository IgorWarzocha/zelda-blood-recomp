//! Operator, at-frame, and spike triggers, plus the in-memory dump queue.

use std::collections::VecDeque;

use super::sample::{
    AT_FRAME_CAP, DEFAULT_SPIKE, FlightDump, RingCapacity, SPIKE_ARM_RECORDS, SPIKE_GAP, Sample,
    Trigger, aftermath,
};
use crate::{Error, HostNanos, PresentFrame};

/// Completed snapshots kept when the caller has not taken them.
const DUMP_QUEUE: usize = 4;

struct Pending {
    why: Trigger,
    frame: PresentFrame,
    interval: HostNanos,
    dump_at: PresentFrame,
}

pub struct Watch {
    spike: Option<HostNanos>,
    at_frames: [Option<PresentFrame>; AT_FRAME_CAP],
    n_at: usize,
    operator_down: bool,
    operator_was: bool,
    last_spike_at: Option<HostNanos>,
    pending: Option<Pending>,
    dumps: VecDeque<FlightDump>,
}

impl Watch {
    pub fn new() -> Self {
        Self {
            spike: Some(DEFAULT_SPIKE),
            at_frames: [None; AT_FRAME_CAP],
            n_at: 0,
            operator_down: false,
            operator_was: false,
            last_spike_at: None,
            pending: None,
            dumps: VecDeque::new(),
        }
    }

    pub fn set_spike(&mut self, threshold: HostNanos) {
        self.spike = if threshold.get() == 0 {
            None
        } else {
            Some(threshold)
        };
    }

    pub fn add_at_frame(&mut self, frame: PresentFrame) -> Result<(), Error> {
        if self.n_at >= AT_FRAME_CAP {
            return Err(Error::AtListFull);
        }
        self.at_frames[self.n_at] = Some(frame);
        self.n_at += 1;
        Ok(())
    }

    pub fn set_operator_key(&mut self, down: bool) {
        self.operator_down = down;
    }

    pub fn pending_trigger(&self) -> Option<Trigger> {
        self.pending.as_ref().map(|pending| pending.why)
    }

    pub fn queued(&self) -> usize {
        self.dumps.len()
    }

    pub fn take_dump(&mut self) -> Option<FlightDump> {
        self.dumps.pop_front()
    }

    /// Notes one stored present. Returns whether its aftermath has now elapsed.
    pub fn note(&mut self, sample: Sample, recorded: u64, capacity: RingCapacity) -> bool {
        self.consider_operator(&sample, capacity);
        self.consider_at(&sample, capacity);
        self.consider_spike(&sample, recorded, capacity);
        match &self.pending {
            Some(pending) => sample.frame >= pending.dump_at,
            None => false,
        }
    }

    pub fn snapshot(&mut self, samples: Vec<Sample>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if self.dumps.len() == DUMP_QUEUE {
            self.dumps.pop_front();
        }
        self.dumps.push_back(FlightDump {
            why: pending.why,
            trigger_frame: pending.frame,
            trigger_interval: pending.interval,
            samples,
        });
    }

    fn consider_operator(&mut self, sample: &Sample, capacity: RingCapacity) {
        let edge = self.operator_down && !self.operator_was;
        self.operator_was = self.operator_down;
        if edge {
            self.arm(Trigger::Operator, sample, capacity);
        }
    }

    fn consider_at(&mut self, sample: &Sample, capacity: RingCapacity) {
        for slot in self.at_frames.iter().flatten() {
            if *slot == sample.frame {
                self.arm(Trigger::AtFrame(sample.frame), sample, capacity);
                return;
            }
        }
    }

    fn consider_spike(&mut self, sample: &Sample, recorded: u64, capacity: RingCapacity) {
        let Some(threshold) = self.spike else {
            return;
        };
        if sample.interval.get() <= threshold.get() || recorded <= SPIKE_ARM_RECORDS {
            return;
        }
        let due = match self.last_spike_at {
            None => true,
            Some(last) => sample.at.get().saturating_sub(last.get()) >= SPIKE_GAP.get(),
        };
        if !due {
            return;
        }
        if self.pending.is_none() {
            self.last_spike_at = Some(sample.at);
        }
        self.arm(
            Trigger::Spike {
                interval: sample.interval,
            },
            sample,
            capacity,
        );
    }

    fn arm(&mut self, why: Trigger, sample: &Sample, capacity: RingCapacity) {
        if self.pending.is_some() {
            return;
        }
        let dump_at = sample.frame.get().saturating_add(aftermath(capacity));
        self.pending = Some(Pending {
            why,
            frame: sample.frame,
            interval: sample.interval,
            dump_at: PresentFrame::new(dump_at),
        });
    }
}
