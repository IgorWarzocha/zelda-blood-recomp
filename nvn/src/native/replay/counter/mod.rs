//! Recording retains command-position queries; completion alone folds totals.
use super::{Error, Executor, Runtime};
use crate::native::DeviceSession;
use crate::record::Body;
mod completion;
mod dependencies;
pub(in crate::native) use completion::{Ledger, Report, Submitted};

impl Runtime {
    pub(in crate::native) fn reset_counter_queue(&self, queue: u64) -> Result<(), Error> {
        self.shared
            .sync
            .counters
            .lock()
            .map_err(|_| Error::Argument)?
            .remove(&queue);
        Ok(())
    }
}
impl DeviceSession {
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
        runtime: &DeviceSession,
        body: &Body,
    ) -> Result<(), Error> {
        let mut fixed_value_mapping = None;
        let command = match body {
            Body::ResetCounter(reset) => vk::CounterCommand::Reset {
                selector: reset.counter_type,
            },
            Body::ReportCounter(report) => {
                let address = report.address.value();
                if address % 16 != 0 {
                    return Err(Error::Argument);
                }
                let spans = {
                    let catalog = runtime.pool_catalog()?;
                    let spans = catalog.spans(address, 16).map_err(|error| {
                        error.context(format!("resolve GPU range {address:#x}+0x10"))
                    })?;
                    if matches!(report.counter_type, 0 | 16) {
                        fixed_value_mapping = Some(catalog.mapping_generation());
                    }
                    spans
                };
                runtime.pending_gpu_spans(&spans)?;
                let (now, frequency) = runtime.shared.cpu_api.counter_clock()?;
                vk::CounterCommand::Report {
                    selector: report.counter_type,
                    clock: vk::CounterClock { now, frequency },
                }
            }
            _ => return Err(Error::Argument),
        };
        let marker = self.gpu.record_counter(command).map_err(Error::Renderer)?;
        if let Body::ReportCounter(report) = body {
            runtime.record_counter_producer(report.address.value(), fixed_value_mapping)?;
            self.counter_reports.push_back(Report {
                marker,
                address: report.address.value(),
            });
        }
        Ok(())
    }
}
