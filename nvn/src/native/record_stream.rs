use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_stream(&mut self, name: &str, x: &[u64; 32]) -> Result<bool, Error> {
        if matches!(
            name,
            "nvnCommandBufferPushComputeConstants"
                | "nvnCommandBufferPushGraphicsConstants"
                | "nvnCommandBufferPushComputeConstantsDeferred"
                | "nvnCommandBufferPushGraphicsConstantsDeferred"
        ) {
            let compute = name.contains("Compute");
            let deferred = name.ends_with("Deferred");
            let size = (x[3] as u32).min(256);
            let bytes = if deferred {
                Vec::new()
            } else {
                self.read(x[4], size as usize)?
            };
            let mut command = self.commands.get_mut(&x[0])?;
            if !command.is_recording() {
                return Err(Error::Recording(crate::RecordError::NotRecording));
            }
            if deferred {
                command.push_constants_deferred(
                    compute,
                    x[1] as i32,
                    x[2] as i32,
                    GuestAddr::new(x[4]),
                    size,
                );
            } else {
                command.push_constants(compute, x[1] as i32, x[2] as i32, &bytes);
            }
            return Ok(true);
        }
        Ok(false)
    }
}
