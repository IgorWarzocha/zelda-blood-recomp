use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_multi(&mut self, name: &str, x: &[u64; 32]) -> Result<bool, Error> {
        if !matches!(
            name,
            "nvnCommandBufferBindUniformBuffers"
                | "nvnCommandBufferBindStorageBuffers"
                | "nvnCommandBufferBindUniformBuffersDeferred"
                | "nvnCommandBufferBindStorageBuffersDeferred"
        ) {
            return Ok(false);
        }
        // The reference SDK captures buffer ranges at record time even through
        // the Deferred entry points; handle arrays have distinct submit semantics.
        let count = usize::try_from(x[3] as i32).map_err(|_| Error::Argument)?;
        let limit = if name.contains("Uniform") { 18 } else { 16 };
        let first = usize::try_from(x[2] as i32).map_err(|_| Error::Argument)?;
        if x[1] > 7 || first.checked_add(count).is_none_or(|end| end > limit) {
            return Err(Error::Argument);
        }
        let bytes = if count == 0 {
            Vec::new()
        } else {
            self.read(x[4], count * 16)?
        };
        let command = self.commands.get_mut(&x[0]).ok_or(Error::Object(x[0]))?;
        if !command.is_recording() {
            return Err(Error::Recording(ErrorRecord::NotRecording));
        }
        for (index, range) in bytes.chunks_exact(16).enumerate() {
            let binding = BindBuffer {
                stage: x[1] as i32,
                index: (first + index) as i32,
                address: GuestAddr::new(u64::from_le_bytes(range[..8].try_into().unwrap())),
                size: u64::from_le_bytes(range[8..].try_into().unwrap()),
            };
            command.emit(if name.contains("Uniform") {
                Body::BindUbo(binding)
            } else {
                Body::BindSsbo(binding)
            });
        }
        Ok(true)
    }
}

use crate::RecordError as ErrorRecord;
