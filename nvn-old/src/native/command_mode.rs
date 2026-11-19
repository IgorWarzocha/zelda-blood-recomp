//! Update SDK0x64c430 stores w1 at command+0x18. Mode affects native engine
//! packet/synchronization selection, not whether a typed draw/dispatch exists.
use super::{Error, Runtime};

impl Runtime {
    pub(super) fn command_mode(&mut self, name: &str, x: &[u64; 32]) -> Result<bool, Error> {
        match name {
            "nvnCommandBufferSetRecordingMode" => {
                let mode = x[1] as u32;
                // The SDK's engine packet tables (0xc80674/0xc80688) have
                // entries 0..4. Do not guess an engine for another value.
                if mode > 4 {
                    return Err(Error::Unsupported(format!("NVN recording mode {mode}")));
                }
                self.shared.commands.with(x[0], |command| {
                    if command.magic() != crate::record::COMMAND_BUFFER_MAGIC {
                        return Err(Error::Object(x[0]));
                    }
                    command.set_recording_mode(mode);
                    Ok(true)
                })
            }
            "nvnCommandBufferBeginDeviceCommands"
            | "nvnCommandBufferEndDeviceCommands"
            | "nvnCommandBufferSubmitDeviceCommands" => {
                // SDK0x6578f0/0x6579f0/0x657d60 address actual caller-owned
                // native packets. Typed host recordings cannot execute those.
                Err(Error::Unsupported(format!(
                    "{name}: opaque native device command buffers"
                )))
            }
            _ => Ok(false),
        }
    }
}
