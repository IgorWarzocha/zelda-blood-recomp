//! Physical query proof folds exactly one queue's ordered semantic ledger.
use super::Error;
use crate::native::DeviceSession;
use std::collections::{HashMap, VecDeque};

#[derive(Default)]
pub(in crate::native) struct State {
    totals: [u64; 17],
    unavailable: u32,
}

pub(in crate::native) struct Report {
    pub marker: vk::Recorded,
    pub address: u64,
}

pub(in crate::native) struct Submitted {
    pub queries: vk::SubmittedCounters,
    pub reports: VecDeque<Report>,
}

impl Submitted {
    pub(in crate::native) fn apply(
        self,
        runtime: &DeviceSession,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
        let queue = self.queries.scope();
        let results = self.queries.resolve(completed).map_err(Error::Renderer)?;
        let mut reports = self.reports;
        let mut ledger = runtime
            .shared
            .sync
            .counters
            .lock()
            .map_err(|_| Error::Argument)?;
        let state = ledger.entry(queue).or_default();
        for result in results {
            match result {
                vk::CounterResult::Delta {
                    values,
                    unavailable,
                } => {
                    state.unavailable |= unavailable;
                    for (total, delta) in state.totals.iter_mut().zip(values) {
                        *total = total.wrapping_add(delta);
                    }
                }
                vk::CounterResult::Reset { selector } => {
                    let index = usize::try_from(selector).map_err(|_| Error::Argument)?;
                    if index >= 17 {
                        return Err(Error::Argument);
                    }
                    if selector != 0 && selector != 16 {
                        state.totals[index] = 0;
                        state.unavailable &= !(1 << index);
                    }
                }
                vk::CounterResult::Report {
                    marker,
                    selector,
                    timestamp,
                } => {
                    let report = reports.pop_front().ok_or(Error::Argument)?;
                    if report.marker != marker {
                        return Err(Error::Argument);
                    }
                    let index = usize::try_from(selector).map_err(|_| Error::Argument)?;
                    if index >= 17 {
                        return Err(Error::Argument);
                    }
                    if state.unavailable & (1 << index) != 0 {
                        return Err(Error::Unsupported(format!(
                            "NVN counter {selector} cannot measure preceding mesh work"
                        )));
                    }
                    let value = if selector == 0 || selector == 16 {
                        0
                    } else {
                        state.totals[index]
                    };
                    let mut bytes = [0; 16];
                    bytes[..8].copy_from_slice(&value.to_le_bytes());
                    bytes[8..].copy_from_slice(&timestamp.to_le_bytes());
                    runtime.gpu_write(report.address, &bytes)?;
                }
            }
        }
        if !reports.is_empty() {
            return Err(Error::Argument);
        }
        Ok(())
    }
}

pub(in crate::native) type Ledger = HashMap<u64, State>;
