//! Recording retains command-position queries; completion alone folds totals.
use super::{Error, Executor, Runtime};
use crate::record::Body;
mod completion;
mod dependencies;
pub(in crate::native) use completion::{Ledger, Report, Submitted};

impl Runtime {
    pub(in crate::native) fn reset_counter_queue(&self, queue: u64) -> Result<(), Error> {
        self.asynchronous
            .counters
            .lock()
            .map_err(|_| Error::Argument)?
            .remove(&queue);
        Ok(())
    }
    pub(in crate::native) fn begin_replay_counter_scope(
        &mut self,
        queue: u64,
    ) -> Result<(), Error> {
        self.renderer
            .as_mut()
            .ok_or(Error::Argument)?
            .gpu
            .set_counter_scope(queue)
            .map_err(Error::Renderer)
    }
}

impl Executor {
    pub(super) fn counter_command(
        &mut self,
        runtime: &Runtime,
        body: &Body,
    ) -> Result<bool, Error> {
        let command = match body {
            Body::ResetCounter(reset) => vk::CounterCommand::Reset {
                selector: reset.counter_type,
            },
            Body::ReportCounter(report) => {
                if report.address.value() % 16 != 0 {
                    return Err(Error::Argument);
                }
                runtime.pending_gpu_spans(&runtime.gpu_spans(report.address.value(), 16)?)?;
                let (now, frequency) = runtime.counter_clock.ok_or_else(|| {
                    Error::Unsupported("NVN guest counter clock is not installed".into())
                })?;
                vk::CounterCommand::Report {
                    selector: report.counter_type,
                    clock: vk::CounterClock { now, frequency },
                }
            }
            _ => return Ok(false),
        };
        let marker = self.gpu.record_counter(command).map_err(Error::Renderer)?;
        if let Body::ReportCounter(report) = body {
            runtime.record_counter_producer(report.address.value())?;
            self.counter_reports.push_back(Report {
                marker,
                address: report.address.value(),
            });
        }
        Ok(true)
    }
}
