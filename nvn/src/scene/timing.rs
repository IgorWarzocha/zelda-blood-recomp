//! One query pool on the same device/command as the selected scene resolve.
use crate::{Error, context::Context};
use ash::vk;
use std::{sync::Arc, time::Instant};

pub(super) struct Timing {
    ctx: Arc<Context>,
    pub(super) pool: vk::QueryPool,
    created: Instant,
}

#[derive(Debug)]
pub struct FsrTiming {
    /// Includes source preparation, pyramids and estimated motion dispatches.
    pub scene_prepare_motion_ns: u64,
    /// Includes temporal constants, reconstruction, RCAS and their barriers.
    pub amd_resolve_ns: u64,
    pub ticks: [u64; 3],
    pub period_ns: f64,
    pub valid_bits: u32,
}

impl Timing {
    pub(super) fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        if !(1..=64).contains(&ctx.caps.timestamp_bits) {
            return Err(Error::Invalid("scene queue has no timestamps"));
        }
        let pool = unsafe {
            ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(3),
                None,
            )
        }?;
        Ok(Self {
            ctx: ctx.clone(),
            pool,
            created: Instant::now(),
        })
    }

    pub(super) fn results_completed(&self) -> Result<FsrTiming, Error> {
        let mut ticks = [0u64; 3];
        let valid_bits = self.ctx.caps.timestamp_bits;
        let period_ns = f64::from(self.ctx.caps.limits.timestamp_period);
        if self.created.elapsed().as_secs_f64() * 1e9 >= period_ns * 2f64.powi(valid_bits as i32) {
            return Err(Error::Invalid("ambiguous scene timestamp wrap"));
        }
        unsafe {
            self.ctx.vk.get_query_pool_results(
                self.pool,
                0,
                &mut ticks,
                vk::QueryResultFlags::TYPE_64,
            )
        }?;
        let elapsed = |a: u64, b: u64| {
            let mask = u64::MAX >> (64 - valid_bits);
            ((b.wrapping_sub(a) & mask) as f64 * period_ns).round() as u64
        };
        Ok(FsrTiming {
            scene_prepare_motion_ns: elapsed(ticks[0], ticks[1]),
            amd_resolve_ns: elapsed(ticks[1], ticks[2]),
            ticks,
            period_ns,
            valid_bits,
        })
    }
}

impl Drop for Timing {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_query_pool(self.pool, None) };
    }
}
