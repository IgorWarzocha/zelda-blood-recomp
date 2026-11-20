//! GPU timeline span of guest work between presents. Unlike busy time, this
//! deliberately includes queue idle gaps inside that frame. Host WSI and HUD
//! commands are outside valid endpoints; interleaved deferred WSI invalidates
//! that span. Results and omitted queries retire with the real submission.
use super::{GameRenderer, Loaded, adapter};
use crate::Error;
use ash::vk;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub(super) struct Timer {
    enabled: bool,
    pub suspended: bool,
    active: Option<(vk::QueryPool, Instant)>,
    interleaved_present: bool,
    period: f64,
    bits: u32,
    completed: Arc<Mutex<Option<u64>>>,
}

impl Timer {
    pub fn host_only() -> Self {
        Self {
            enabled: false,
            suspended: true,
            active: None,
            interleaved_present: false,
            period: 0.0,
            bits: 0,
            completed: Default::default(),
        }
    }

    pub fn open(loaded: &Loaded, adapter: &adapter::Adapter) -> Self {
        let instance = loaded.instance();
        let families =
            unsafe { instance.get_physical_device_queue_family_properties(adapter.physical) };
        let bits = families[adapter.family as usize].timestamp_valid_bits;
        let period = unsafe { instance.get_physical_device_properties(adapter.physical) }
            .limits
            .timestamp_period as f64;
        let enabled = (1..=64).contains(&bits) && period.is_finite() && period > 0.0;
        eprintln!(
            "hud GPU frame timing: supported={enabled}; GPU timestamps bracket guest work between presents, including queue idle, excluding host blit/HUD; delayed until physical completion; not GPU busy time"
        );
        Self {
            enabled,
            suspended: false,
            active: None,
            interleaved_present: false,
            period,
            bits,
            completed: Default::default(),
        }
    }

    pub fn completed_ns(&self) -> Option<u64> {
        if !self.enabled || self.interleaved_present {
            return None;
        }
        *self
            .completed
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub fn active_span_valid(&self) -> bool {
        self.active.is_some() && !self.interleaved_present
    }

    pub fn invalidate_interleaved_present(&mut self) {
        if self.active.is_none() {
            return;
        }
        self.interleaved_present = true;
        *self
            .completed
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!(
                "hud: GPU span unavailable when deferred host presentation interleaves guest work; guest frame counts and physical query retirement unchanged"
            );
        }
    }

    // The renderer has already proved idle at teardown.
    pub fn destroy(&mut self, device: &ash::Device) {
        if let Some((pool, _)) = self.active.take() {
            unsafe { device.destroy_query_pool(pool, None) };
        }
    }
}

impl GameRenderer {
    pub(super) fn begin_frame_timestamp(&mut self, command: vk::CommandBuffer) {
        let timer = &mut self.frame_timing;
        if !timer.enabled || timer.suspended || timer.active.is_some() {
            return;
        }
        let pool = unsafe {
            self.logical.device.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(2),
                None,
            )
        };
        let pool = match pool {
            Ok(pool) => pool,
            Err(error) => {
                eprintln!("hud: GPU frame timestamps disabled: query allocation failed: {error:?}");
                timer.enabled = false;
                return;
            }
        };
        unsafe {
            self.logical
                .device
                .cmd_reset_query_pool(command, pool, 0, 2);
            self.logical.device.cmd_write_timestamp2(
                command,
                vk::PipelineStageFlags2::TOP_OF_PIPE,
                pool,
                0,
            );
        }
        timer.active = Some((pool, Instant::now()));
    }

    pub(super) fn end_frame_timestamp(&mut self) -> Result<(), Error> {
        if self.frame_timing.active.is_none() {
            return Ok(());
        }
        let command = self.recording_command()?;
        let (pool, started) = self.frame_timing.active.take().ok_or(Error::Phase)?;
        let valid = !std::mem::take(&mut self.frame_timing.interleaved_present);
        unsafe {
            self.logical.device.cmd_write_timestamp2(
                command,
                vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
                pool,
                1,
            );
        }
        let period = self.frame_timing.period;
        let bits = self.frame_timing.bits;
        let completed = self.frame_timing.completed.clone();
        self.defer_release(move |device| {
            let mut ticks = [0u64; 2];
            let result = unsafe {
                device.get_query_pool_results(pool, 0, &mut ticks, vk::QueryResultFlags::TYPE_64)
            };
            if valid
                && result.is_ok()
                && started.elapsed().as_secs_f64() * 1e9 < 2.0f64.powi(bits as i32) * period
            {
                let mask = u64::MAX >> (64 - bits);
                let elapsed = (ticks[1].wrapping_sub(ticks[0]) & mask) as f64 * period;
                let mut completed = completed.lock().unwrap_or_else(|error| error.into_inner());
                if completed.is_none() {
                    eprintln!(
                        "hud: first physically completed GPU frame timestamp span {:.3} ms",
                        elapsed / 1e6
                    );
                }
                *completed = Some(elapsed.round() as u64);
            } else {
                *completed.lock().unwrap_or_else(|error| error.into_inner()) = None;
            }
            unsafe { device.destroy_query_pool(pool, None) };
        });
        self.record_operation()
    }
}
