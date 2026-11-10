//! Queue-local measurement facts. Guest counter arithmetic and memory writes
//! belong to the NVN completion owner, not to the recording renderer.
use super::super::{Completed, Recorded, Submitted, SubmittedBatch, submission::DeviceLifetime};
use super::{
    GameRenderer,
    query::{Pools, Query, Raw},
    timestamp::{Calibration, Clock},
};
use crate::Error;
use ash::vk;
use std::sync::{Arc, atomic::Ordering};

#[derive(Clone, Copy)]
pub struct CounterClock {
    pub now: fn() -> u64,
    pub frequency: u64,
}
#[derive(Clone, Copy)]
pub enum CounterCommand {
    Reset { selector: u64 },
    Report { selector: u64, clock: CounterClock },
}
#[derive(Debug)]
pub enum CounterResult {
    Delta {
        values: [u64; 17],
        unavailable: u32,
    },
    Reset {
        selector: u64,
    },
    Report {
        marker: Recorded,
        selector: u64,
        timestamp: u64,
    },
}

pub(super) enum Action {
    Delta(Arc<Query>),
    Reset(u64),
    Report {
        selector: u64,
        query: Arc<Query>,
        clock: CounterClock,
        device_clock: Clock,
        started: u64,
    },
}
pub(in super::super) struct RecordedAction {
    marker: Recorded,
    scope: u64,
    action: Action,
}
pub struct RecordedCounters {
    actions: Vec<RecordedAction>,
    lifetime: Arc<DeviceLifetime>,
}
impl RecordedCounters {
    pub fn scope(&self) -> u64 {
        self.actions[0].scope
    }
}
pub struct SubmittedCounters {
    recorded: RecordedCounters,
    submitted: Submitted,
}
impl SubmittedBatch {
    pub fn bind_counters(self, recorded: RecordedCounters) -> Result<SubmittedCounters, Error> {
        let scope = recorded.scope();
        if recorded
            .actions
            .iter()
            .any(|action| action.scope != scope || !self.covers(action.marker))
        {
            return Err(Error::Phase);
        }
        Ok(SubmittedCounters {
            recorded,
            submitted: self.submitted(),
        })
    }
}
impl SubmittedCounters {
    pub fn submitted(&self) -> Submitted {
        self.submitted
    }
    pub fn scope(&self) -> u64 {
        self.recorded.scope()
    }
    pub fn resolve(self, completed: &Completed) -> Result<Vec<CounterResult>, Error> {
        if !completed.covers(self.submitted) {
            return Err(Error::Phase);
        }
        if self.recorded.lifetime.faulted.load(Ordering::Acquire) {
            return Err(Error::Device);
        }
        let result = self.resolve_proven();
        if result.is_err() {
            self.recorded
                .lifetime
                .faulted
                .store(true, Ordering::Release);
        }
        result
    }

    fn resolve_proven(&self) -> Result<Vec<CounterResult>, Error> {
        let mut results = Vec::with_capacity(self.recorded.actions.len());
        let mut calibration: Option<(CounterClock, Calibration)> = None;
        for record in &self.recorded.actions {
            results.push(match &record.action {
                Action::Delta(query) => {
                    let Raw::Delta(delta) = query.read()? else {
                        return Err(Error::Phase);
                    };
                    CounterResult::Delta {
                        values: delta.values,
                        unavailable: delta.unavailable,
                    }
                }
                Action::Reset(selector) => CounterResult::Reset {
                    selector: *selector,
                },
                Action::Report {
                    selector,
                    query,
                    clock,
                    device_clock,
                    started,
                } => {
                    let Raw::Timestamp(raw) = query.read()? else {
                        return Err(Error::Phase);
                    };
                    if calibration.as_ref().is_none_or(|(old, _)| {
                        old.frequency != clock.frequency
                            || !std::ptr::fn_addr_eq(old.now, clock.now)
                    }) {
                        calibration =
                            Some((*clock, Calibration::read(&self.recorded.lifetime, *clock)?));
                    }
                    let timestamp = calibration.as_ref().ok_or(Error::Phase)?.1.convert(
                        *device_clock,
                        *clock,
                        *started,
                        raw,
                    )?;
                    CounterResult::Report {
                        marker: record.marker,
                        selector: *selector,
                        timestamp,
                    }
                }
            });
        }
        Ok(results)
    }
}

impl GameRenderer {
    pub(super) fn append_counter_action(&mut self, action: Action) -> Result<Recorded, Error> {
        let marker = self.recorded().ok_or(Error::Phase)?;
        self.counter_actions.push(RecordedAction {
            marker,
            scope: self.submissions.counter_scope,
            action,
        });
        Ok(marker)
    }

    pub fn record_counter(&mut self, command: CounterCommand) -> Result<Recorded, Error> {
        let selector = match command {
            CounterCommand::Reset { selector } | CounterCommand::Report { selector, .. } => {
                selector
            }
        };
        self.validate_counter_selector(selector)?;
        if super::Counters::demand_measurement() && !matches!(selector, 0 | 16) {
            let bit = 1u32
                .checked_shl(selector as u32)
                .ok_or(Error::Unsupported)?;
            match command {
                CounterCommand::Reset { .. } => {
                    if self.counters.reset_selectors.is_empty() {
                        eprintln!(
                            "vk: demand counters begin real segment measurement at selector {selector} reset"
                        );
                    }
                    *self
                        .counters
                        .reset_selectors
                        .entry(self.submissions.counter_scope)
                        .or_default() |= bit;
                }
                CounterCommand::Report { .. }
                    if self
                        .counters
                        .reset_selectors
                        .get(&self.submissions.counter_scope)
                        .is_none_or(|mask| mask & bit == 0) =>
                {
                    eprintln!(
                        "vk: demand counters reject selector {selector} report without measured reset baseline"
                    );
                    return Err(Error::Unsupported);
                }
                _ => {}
            }
        }
        match command {
            CounterCommand::Reset { selector } => {
                self.begin_graphics()?;
                self.finish_graphics()?;
                self.append_counter_action(Action::Reset(selector))
            }
            CounterCommand::Report { selector, clock } => {
                if clock.frequency == 0 {
                    return Err(Error::Unsupported);
                }
                self.initialize_timestamp()?;
                let device_clock = self.counters.clock.ok_or(Error::Phase)?;
                let pool = match self.submissions.free_timestamps.pop() {
                    Some(pool) => pool,
                    None => super::create_pool(
                        &self.logical.device,
                        vk::QueryType::TIMESTAMP,
                        vk::QueryPipelineStatisticFlags::empty(),
                    )?,
                };
                let query = Query::new(Pools::Timestamp(pool), self.lifetime.clone());
                let started = (clock.now)();
                let command = self.begin_graphics()?;
                self.submissions
                    .recording
                    .as_mut()
                    .ok_or(Error::Phase)?
                    .queries
                    .push(query.clone());
                unsafe {
                    self.logical
                        .device
                        .cmd_reset_query_pool(command, pool, 0, 1);
                    self.logical.device.cmd_write_timestamp2(
                        command,
                        if selector == 16 {
                            vk::PipelineStageFlags2::TOP_OF_PIPE
                        } else {
                            vk::PipelineStageFlags2::BOTTOM_OF_PIPE
                        },
                        pool,
                        0,
                    );
                }
                self.finish_graphics()?;
                self.append_counter_action(Action::Report {
                    selector,
                    query,
                    clock,
                    device_clock,
                    started,
                })
            }
        }
    }

    /// Metadata-only transfer; driver work and resolution stay outside State.
    pub fn take_recorded_counters(&mut self) -> Option<RecordedCounters> {
        (!self.counter_actions.is_empty()).then(|| RecordedCounters {
            actions: std::mem::take(&mut self.counter_actions),
            lifetime: self.lifetime.clone(),
        })
    }
}
