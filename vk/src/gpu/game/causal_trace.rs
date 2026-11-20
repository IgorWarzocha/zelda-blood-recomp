//! Bounded native batch envelopes, retired by the ordinary physical proof.
use super::GameRenderer;
use ash::vk::{self, Handle};
use platform::frame_trace as trace;
use std::sync::{Arc, Mutex};

const QUERIES: u32 = 8192;
pub(super) struct Queries {
    pool: vk::QueryPool,
    next: u32,
    period: f64,
    bits: u32,
    free: Arc<Mutex<Vec<u32>>>,
}
pub(super) struct Mark {
    owner: u64,
    pool: vk::QueryPool,
    first: u32,
    generation: u64,
    label: &'static str,
    command: u64,
    period: f64,
    bits: u32,
    free: Arc<Mutex<Vec<u32>>>,
}

impl Queries {
    pub(super) fn destroy(self, device: &ash::Device) {
        if self.pool != vk::QueryPool::null() {
            unsafe { device.destroy_query_pool(self.pool, None) };
        }
    }
}

impl GameRenderer {
    pub(super) fn trace_gpu_begin(
        &mut self,
        command: vk::CommandBuffer,
        label: &'static str,
        generation: u64,
    ) -> Option<Mark> {
        if !trace::active() {
            return None;
        }
        if self.submissions.trace_queries.is_none() {
            let properties = unsafe {
                self.loaded
                    .instance()
                    .get_physical_device_queue_family_properties(self.adapter.physical)
            };
            let bits = properties
                .get(self.adapter.family as usize)
                .map_or(0, |p| p.timestamp_valid_bits);
            let period = f64::from(self.adapter.limits.timestamp_period);
            let pool = if (1..=64).contains(&bits) && period.is_finite() && period > 0.0 {
                unsafe {
                    self.logical.device.create_query_pool(
                        &vk::QueryPoolCreateInfo::default()
                            .query_type(vk::QueryType::TIMESTAMP)
                            .query_count(QUERIES),
                        None,
                    )
                }
                .unwrap_or_else(|error| {
                    trace::event(
                        "missing_edge",
                        format_args!("kind=gpu_queries error={error:?}"),
                    );
                    vk::QueryPool::null()
                })
            } else {
                trace::event(
                    "missing_edge",
                    format_args!("kind=gpu_clock bits={bits} period={period}"),
                );
                vk::QueryPool::null()
            };
            self.lifetime.trace_calibrate(self.adapter.physical);
            self.submissions.trace_queries = Some(Queries {
                pool,
                next: 0,
                period,
                bits,
                free: Arc::new(Mutex::new(Vec::new())),
            });
        }
        let queries = self.submissions.trace_queries.as_mut()?;
        if queries.pool == vk::QueryPool::null() {
            return None;
        }
        let mut free = queries.free.lock().unwrap_or_else(|p| p.into_inner());
        let recycled = free.pop();
        if recycled.is_none() && queries.next + 2 > QUERIES {
            if queries.next == QUERIES {
                trace::event(
                    "missing_edge",
                    format_args!("kind=gpu_queries reason=bounded_pool_exhausted"),
                );
                queries.next += 1;
            }
            return None;
        }
        let first = recycled.unwrap_or(queries.next);
        if !trace::gpu_pending() {
            if recycled.is_some() {
                free.push(first);
            }
            return None;
        }
        drop(free);
        if recycled.is_none() {
            queries.next += 2;
        }
        unsafe {
            self.logical
                .device
                .cmd_reset_query_pool(command, queries.pool, first, 2);
            self.logical.device.cmd_write_timestamp2(
                command,
                vk::PipelineStageFlags2::TOP_OF_PIPE,
                queries.pool,
                first,
            );
        }
        trace::event(
            "gpu_record",
            format_args!(
                "owner={} generation={generation} command={} label={label} query={first}",
                self.lifetime.owner,
                command.as_raw()
            ),
        );
        Some(Mark {
            owner: self.lifetime.owner,
            pool: queries.pool,
            first,
            generation,
            label,
            command: command.as_raw(),
            period: queries.period,
            bits: queries.bits,
            free: queries.free.clone(),
        })
    }

    pub(super) fn trace_gpu_end(&mut self, command: vk::CommandBuffer, mark: Option<Mark>) {
        let Some(mark) = mark else { return };
        unsafe {
            self.logical.device.cmd_write_timestamp2(
                command,
                vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
                mark.pool,
                mark.first + 1,
            )
        };
        // The body retains prologue queries too; both share actual acceptance
        // and fault-checked completion. Pool destruction follows idle teardown.
        self.defer_release(move |device| {
            let mut ticks = [0u64; 2];
            let result = unsafe { device.get_query_pool_results(mark.pool, mark.first, &mut ticks, vk::QueryResultFlags::TYPE_64) };
            trace::gpu_done(format_args!("owner={} generation={} command={} label={} query={} ticks_begin={} ticks_end={} period_ns={} valid_bits={} result={result:?}", mark.owner, mark.generation, mark.command, mark.label, mark.first, ticks[0], ticks[1], mark.period, mark.bits));
            // This callback follows real physical retirement and reads the
            // result before recycling. Long overview captures need bounded
            // live queries, not an ever-growing pool or premature resets.
            if result.is_ok() {
                mark.free.lock().unwrap_or_else(|p| p.into_inner()).push(mark.first);
            }
        });
    }
}

impl super::submission::DeviceLifetime {
    pub(super) fn trace_calibrate(&self, physical: vk::PhysicalDevice) {
        if !self.logical.calibrated_timestamps {
            trace::event(
                "missing_edge",
                format_args!("kind=gpu_clock reason=calibrated_timestamps_disabled"),
            );
            return;
        }
        let instance = ash::ext::calibrated_timestamps::Instance::new(
            self.loaded.entry(),
            self.loaded.instance(),
        );
        let domains = unsafe { instance.get_physical_device_calibrateable_time_domains(physical) };
        if !domains.as_ref().is_ok_and(|d| {
            d.contains(&vk::TimeDomainEXT::DEVICE)
                && d.contains(&vk::TimeDomainEXT::CLOCK_MONOTONIC)
        }) {
            trace::event(
                "missing_edge",
                format_args!("kind=gpu_clock domains={domains:?}"),
            );
            return;
        }
        let device = ash::ext::calibrated_timestamps::Device::new(
            self.loaded.instance(),
            &self.logical.device,
        );
        let info = [
            vk::CalibratedTimestampInfoEXT::default().time_domain(vk::TimeDomainEXT::DEVICE),
            vk::CalibratedTimestampInfoEXT::default()
                .time_domain(vk::TimeDomainEXT::CLOCK_MONOTONIC),
        ];
        match unsafe { device.get_calibrated_timestamps(&info) } {
            Ok((ticks, deviation)) => trace::event(
                "gpu_clock",
                format_args!(
                    "owner={} device_tick={} host_ns={} max_deviation_ns={deviation}",
                    self.owner, ticks[0], ticks[1]
                ),
            ),
            Err(error) => trace::event(
                "missing_edge",
                format_args!("kind=gpu_clock error={error:?}"),
            ),
        }
    }
}
