//! Host diagnostics and coherent-storage API calls, not rendering substitutes.
mod mapped;

use super::{Error, Outcome, Runtime, memory::u64_at};

impl Runtime {
    /// Use the exact counter used by the guest's system-tick callbacks.
    pub fn set_counter_clock(&mut self, counter: fn() -> u64, frequency: u64) -> Result<(), Error> {
        if frequency == 0 {
            return Err(Error::Argument);
        }
        self.counter_clock = Some((counter, frequency));
        Ok(())
    }

    pub(super) fn admin(
        &mut self,
        name: &str,
        cpu: &mut cpu::Cpu,
    ) -> Result<Option<Outcome>, Error> {
        let x = cpu.x;
        if self.mapped_api(name, &x)? {
            return Ok(Some(Outcome::Done));
        }
        match name {
            "nvnDeviceGetSeparateTextureHandle" => cpu.x[0] = (x[1] as i32 as i64) as u64,
            "nvnDeviceGetSeparateSamplerHandle" => cpu.x[0] = ((x[1] as i32 as i64) as u64) << 20,
            "nvnDeviceGetCurrentTimestampInNanoseconds" | "nvnDeviceGetTimestampInNanoseconds" => {
                let (counter, frequency) = self.counter_clock.ok_or_else(|| {
                    Error::Unsupported("NVN guest counter clock is not installed".into())
                })?;
                let ticks = if name == "nvnDeviceGetCurrentTimestampInNanoseconds" {
                    counter()
                } else {
                    // NVNcounterData is { u64 counter, u64 timestamp }.
                    u64_at(&self.read(x[1], 16)?, 8)
                };
                cpu.x[0] = u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(frequency))
                    .unwrap_or(u64::MAX);
            }
            // Registration failure requests the ordinary, already-backed clear
            // path. It must not claim a fast-clear index was allocated.
            "nvnDeviceRegisterFastClearColorIndex"
            | "nvnDeviceRegisterFastClearColoriIndex"
            | "nvnDeviceRegisterFastClearColoruiIndex"
            | "nvnDeviceRegisterFastClearStencil"
            | "nvnDeviceIsExternalDebuggerAttached"
            | "nvnDeviceMessageBufferGetNextMessage" => cpu.x[0] = 0,
            "nvnQueueGetError" => {
                self.admin_object(x[0], b"QUEU")?;
                // The working reference's NVNqueueErrorInfo ABI is one byte.
                // Execution faults abort the host instead of being hidden here.
                if x[1] != 0 {
                    self.write(x[1], &[0])?;
                }
                cpu.x[0] = 0;
            }
            "nvnQueueBuilderSetPrimaryQueue" => {
                self.read(x[0], 64)?;
                if x[1] != 0 {
                    self.admin_object(x[1], b"QUEU")?;
                }
                // Every NVN queue already shares the one ordered physical
                // Vulkan queue. Primary-queue affinity needs no second queue,
                // and must not copy another queue's binding state.
            }
            // No ray-tracing storage exists. Zero-size requests and reports are
            // valid; do not silently accept allocation of unsupported storage.
            "nvnQueueBuilderSetRayTracingMemorySize" if x[1] == 0 => {}
            "nvnQueueBuilderGetRayTracingMemorySize" | "nvnQueueGetTotalRayTracingMemoryUsed" => {
                cpu.x[0] = 0;
            }
            "nvnDeviceSetDebugLabel"
            | "nvnQueueSetDebugLabel"
            | "nvnWindowSetDebugLabel"
            | "nvnProgramSetDebugLabel"
            | "nvnMemoryPoolSetDebugLabel"
            | "nvnTexturePoolSetDebugLabel"
            | "nvnSamplerPoolSetDebugLabel"
            | "nvnBufferSetDebugLabel"
            | "nvnTextureSetDebugLabel"
            | "nvnSamplerSetDebugLabel"
            | "nvnCommandBufferSetDebugLabel"
            | "nvnSyncSetDebugLabel"
            | "nvnCommandBufferPushDebugGroupStatic"
            | "nvnCommandBufferPushDebugGroupDynamic"
            | "nvnCommandBufferPushDebugGroup"
            | "nvnCommandBufferPopDebugGroup"
            | "nvnCommandBufferPopDebugGroupId"
            | "nvnCommandBufferInsertDebugMarkerStatic"
            | "nvnCommandBufferInsertDebugMarkerDynamic"
            | "nvnCommandBufferInsertDebugMarker"
            | "nvnCommandBufferInsertCheckpointStatic"
            | "nvnCommandBufferInsertCheckpointDynamic"
            | "nvnDeviceSetAutomaticCheckpointsMask"
            | "nvnDeviceMessageBufferSetDefaults"
            | "nvnDeviceMessageBufferSetDevice"
            | "nvnDeviceMessageBufferSetStorage"
            | "nvnDeviceMessageBufferBeginMessages"
            | "nvnDeviceMessageBufferEndMessages"
            | "nvnDeviceMessageBufferReset" => {
                // NVN debugger-only metadata. This host has no NVN debugger or
                // device-message producer; no rendering state is discarded.
            }
            _ => return Ok(None),
        }
        Ok(Some(Outcome::Done))
    }

    fn admin_object(&self, address: u64, magic: &[u8; 4]) -> Result<(), Error> {
        if self.read(address, 4)? != magic {
            return Err(Error::Object(address));
        }
        Ok(())
    }
}
