//! Diagnostic guard for shared-GPU runs. A private window still uses the desktop GPU.
use super::Context;
use crate::Error;
use ash::vk;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

pub(super) struct Guard(Mutex<Option<(Instant, u64)>>);
impl crate::Device {
    pub fn local_memory_budget(&self) -> Option<[u64; 2]> {
        self.context().renderer.device_memory_budget()
    }
}
impl Guard {
    pub(super) fn enabled() -> Option<Self> {
        std::env::var_os("ZELDA_NVN_PREFLIGHT_HEADROOM").map(|_| Self(Mutex::default()))
    }
}

impl Context {
    pub(crate) fn preflight_buffer_create(
        &self,
        info: &vk::BufferCreateInfo<'_>,
    ) -> Result<(), Error> {
        if self.headroom.is_none() {
            return Ok(());
        }
        let mut out = vk::MemoryRequirements2::default();
        unsafe {
            self.vk.get_device_buffer_memory_requirements(
                &vk::DeviceBufferMemoryRequirements::default().create_info(info),
                &mut out,
            )
        };
        self.preflight_memory(out.memory_requirements.size)
    }

    pub(crate) fn preflight_memory(&self, request: u64) -> Result<(), Error> {
        let Some(guard) = &self.headroom else {
            return Ok(());
        };
        let mut sample = guard
            .0
            .lock()
            .map_err(|_| Error::Invalid("NVN budget probe poisoned"))?;
        if let Some((at, credit)) = sample.as_mut()
            && at.elapsed() < Duration::from_millis(25)
            && *credit > request
        {
            *credit -= request;
            return Ok(());
        }
        let [used, budget] = self.renderer.device_memory_budget().ok_or(Error::Invalid(
            "diagnostic headroom guard requires VK_EXT_memory_budget",
        ))?;
        let reserve = budget / 5;
        let credit = budget.saturating_sub(reserve).saturating_sub(used);
        if credit <= request {
            eprintln!(
                "nvn.headroom stop=true used={used} budget={budget} reserve={reserve} request={request}"
            );
            return Err(Error::Invalid(
                "diagnostic stop before consuming desktop GPU reserve",
            ));
        }
        *sample = Some((Instant::now(), credit - request));
        Ok(())
    }
}
