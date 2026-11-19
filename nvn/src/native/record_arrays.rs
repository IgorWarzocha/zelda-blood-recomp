//! Single-viewport bridge: preserve the typed records, reject other indices.
use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_arrays(&mut self, name: &str, x: &[u64; 32]) -> Result<bool, Error> {
        let stride = match name {
            "nvnCommandBufferSetScissors" | "nvnCommandBufferSetViewports" => 16,
            "nvnCommandBufferSetDepthRanges" => 8,
            _ => return Ok(false),
        };
        let first = usize::try_from(x[1] as i32).map_err(|_| Error::Argument)?;
        let count = usize::try_from(x[2] as i32).map_err(|_| Error::Argument)?;
        if first.checked_add(count).is_none_or(|end| end > 16) {
            return Err(Error::Argument);
        }
        self.shared.commands.with(x[0], |command| {
            if !command.is_recording() {
                return Err(Error::Recording(crate::RecordError::NotRecording));
            }
            Ok(())
        })?;
        if count == 0 {
            return Ok(true);
        }
        if first != 0 || count != 1 {
            return Err(Error::Unsupported(format!(
                "{name}: only viewport index zero is implemented"
            )));
        }
        let bytes = self.read(x[3], stride)?;
        let f = |at| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let i = |at| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let body = match name {
            "nvnCommandBufferSetScissors" => Body::Scissor(Scissor {
                x: i(0),
                y: i(4),
                width: i(8),
                height: i(12),
            }),
            "nvnCommandBufferSetDepthRanges" => Body::DepthRange(DepthRange {
                near: f(0),
                far: f(4),
            }),
            _ => {
                let mut viewports = [Viewport {
                    x: 0.,
                    y: 0.,
                    width: 0.,
                    height: 0.,
                    near: 0.,
                    far: 1.,
                }; 16];
                viewports[0] = Viewport {
                    x: f(0),
                    y: f(4),
                    width: f(8),
                    height: f(12),
                    near: 0.,
                    far: 1.,
                };
                Body::Viewports(Viewports {
                    first: 0,
                    count: 1,
                    viewports,
                })
            }
        };
        self.shared.commands.with(x[0], |command| {
            command.emit(body);
            Ok(true)
        })
    }
}
