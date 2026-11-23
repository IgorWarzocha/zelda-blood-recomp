//! Retain one resource-independent visibility command on the RADV device.
use super::Device;
use crate::{Error, Program, allocation::Span, commands::Op};

impl Device {
    pub(crate) fn raw_host_release<'a>(
        &mut self,
        spans: impl Iterator<Item = &'a Span>,
    ) -> Result<(Program, bool), Error> {
        let lineage = self.postprocess_lineage.is_some();
        if !lineage && let Some(program) = &self.host_raw_program {
            return Ok((program.clone(), false));
        }
        let ranges = if lineage {
            spans.cloned().collect()
        } else {
            Box::default()
        };
        let program = self.compile(|r| {
            r.ops.push(Op::HostRaw(ranges));
            Ok(())
        })?;
        if !lineage {
            self.host_raw_program = Some(program.clone());
        }
        Ok((program, true))
    }
}

pub(crate) fn trace(batch: u64, ranges: usize, recorded: bool) {
    platform::frame_trace::event(
        "nvn_raw_host_visibility",
        format_args!("batch={batch} ranges={ranges} barriers=1 recorded={recorded}"),
    );
}
