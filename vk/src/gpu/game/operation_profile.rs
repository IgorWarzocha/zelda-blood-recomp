//! Opt-in, single bounded capture of real guest draw/dispatch GPU intervals.
//! No extra barriers, submission, polling or waits: deferred releases own the
//! query pools until the existing physical-completion boundary. Timestamp
//! commands bracket only the operation (not the broad surrounding barriers).
//! ALL_COMMANDS endpoints measure queue execution intervals, not isolated shader
//! cost: pipeline overlap/cache effects remain, so samples are not additive.
use super::graphics::{DrawPacket, MeshDispatch};
use super::{GameRenderer, Loaded, adapter};
use crate::Error;
use ash::vk;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LIMIT: u32 = 512;

pub(super) struct Profile {
    created: Instant,
    delay: Duration,
    captured: u32,
    period_ns: f64,
    bits: u32,
}

pub(super) struct Sample(vk::QueryPool);

impl Profile {
    pub(super) fn open(loaded: &Loaded, adapter: &adapter::Adapter) -> Result<Option<Self>, Error> {
        if std::env::var("ZELDA_GPU_OPERATION_PROFILE").as_deref() != Ok("1") {
            return Ok(None);
        }
        // The default bounded capture closes before the load UI appears.
        // Select a later real-game phase without adding queries or waits.
        let delay_ms = match std::env::var_os("ZELDA_GPU_OPERATION_PROFILE_AFTER_MS") {
            None => 20_000,
            Some(value) => value
                .to_str()
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| {
                    eprintln!("vk.operation_profile AFTER_MS must be unsigned milliseconds");
                    Error::Unsupported
                })?,
        };
        let instance = loaded.instance();
        let families =
            unsafe { instance.get_physical_device_queue_family_properties(adapter.physical) };
        let bits = families[adapter.family as usize].timestamp_valid_bits;
        let period_ns = f64::from(
            unsafe { instance.get_physical_device_properties(adapter.physical) }
                .limits
                .timestamp_period,
        );
        if !(1..=64).contains(&bits) || !period_ns.is_finite() || period_ns <= 0.0 {
            eprintln!(
                "vk.operation_profile unsupported timestamp_bits={bits} period_ns={period_ns}"
            );
            return Err(Error::Unsupported);
        }
        eprintln!(
            "vk.operation_profile armed delay_ms={delay_ms} limit={LIMIT} timestamp_bits={bits} period_ns={period_ns} endpoints=ALL_COMMANDS"
        );
        Ok(Some(Self {
            created: Instant::now(),
            delay: Duration::from_millis(delay_ms),
            captured: 0,
            period_ns,
            bits,
        }))
    }
}

fn wall_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

impl GameRenderer {
    pub(super) fn profile_draw_prepare(
        &mut self,
        command: vk::CommandBuffer,
        packet: &DrawPacket<'_>,
        mesh: Option<MeshDispatch>,
        pipeline: vk::Pipeline,
    ) -> Result<Option<Sample>, Error> {
        self.profile_prepare(command, || {
            let operation = match mesh {
                Some(MeshDispatch::Direct(groups)) => format!(
                    "kind=mesh groups={},{},{}", groups[0], groups[1], groups[2]
                ),
                Some(MeshDispatch::Indirect { buffer, offset, count, stride }) => format!(
                    "kind=mesh_indirect buffer={buffer:#x} offset={offset} count={count} stride={stride}"
                ),
                Some(MeshDispatch::IndirectCount {
                    buffer, offset, count_buffer, count_offset, max_count, stride,
                }) => format!(
                    "kind=mesh_indirect_count buffer={buffer:#x} offset={offset} count_buffer={count_buffer:#x} count_offset={count_offset} max_count={max_count} stride={stride}"
                ),
                None => format!(
                    "kind=draw indexed={} indirect={:?} count={} instances={}",
                    packet.index.is_some(), packet.indirect, packet.count, packet.instances
                ),
            };
            format!(
                "{operation} pipeline_id={:#x} pipeline={pipeline:?} area={}x{}",
                packet.pipeline, packet.area.extent.width, packet.area.extent.height
            )
        })
    }

    /// Reset outside dynamic rendering; create labels only inside the capture.
    pub(super) fn profile_prepare(
        &mut self,
        command: vk::CommandBuffer,
        label: impl FnOnce() -> String,
    ) -> Result<Option<Sample>, Error> {
        let Some(profile) = self.operation_profile.as_mut() else {
            return Ok(None);
        };
        if profile.captured == LIMIT || profile.created.elapsed() < profile.delay {
            return Ok(None);
        }
        let pool = unsafe {
            self.logical.device.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(2),
                None,
            )
        }
        .map_err(|error| {
            eprintln!("vk.operation_profile create_query_pool failed={error:?}");
            Error::Memory
        })?;
        unsafe {
            self.logical
                .device
                .cmd_reset_query_pool(command, pool, 0, 2)
        };
        profile.captured += 1;
        let sample = profile.captured;
        let period_ns = profile.period_ns;
        let bits = profile.bits;
        let record_elapsed_ns = profile.created.elapsed().as_nanos();
        let record_instant = Instant::now();
        let record_wall_ns = wall_ns();
        let label = label();
        if sample == LIMIT {
            eprintln!(
                "vk.operation_profile capture_closed samples={LIMIT} record_wall_ns={record_wall_ns}"
            );
        }
        // The batch release survives submission and is retired by the existing
        // completion path. Teardown may discard an unsubmitted recording; in
        // that case NOT_READY is reported, never waited for or treated as data.
        self.defer_release(move |device| {
            let mut ticks = [0u64; 2];
            let result = unsafe {
                device.get_query_pool_results(pool, 0, &mut ticks, vk::QueryResultFlags::TYPE_64)
            };
            match result {
                Ok(()) if record_instant.elapsed().as_secs_f64() * 1e9
                    < 2.0f64.powi(bits as i32) * period_ns => {
                    let mask = u64::MAX >> (64 - bits);
                    let delta = ticks[1].wrapping_sub(ticks[0]) & mask;
                    let gpu_ns = (delta as f64 * period_ns).round() as u64;
                    eprintln!("vk.operation_profile sample={sample} {label} gpu_ns={gpu_ns} record_elapsed_ns={record_elapsed_ns} record_wall_ns={record_wall_ns} resolve_wall_ns={}", wall_ns());
                }
                Ok(()) => eprintln!("vk.operation_profile sample={sample} {label} unavailable=ambiguous_timestamp_wrap record_wall_ns={record_wall_ns}"),
                Err(error) => eprintln!("vk.operation_profile sample={sample} {label} unavailable={error:?} record_wall_ns={record_wall_ns}"),
            }
            unsafe { device.destroy_query_pool(pool, None) };
        });
        Ok(Some(Sample(pool)))
    }

    pub(super) fn profile_start(&self, command: vk::CommandBuffer, sample: &Option<Sample>) {
        if let Some(sample) = sample {
            unsafe {
                self.logical.device.cmd_write_timestamp2(
                    command,
                    vk::PipelineStageFlags2::ALL_COMMANDS,
                    sample.0,
                    0,
                )
            };
        }
    }

    pub(super) fn profile_end(&self, command: vk::CommandBuffer, sample: Option<Sample>) {
        if let Some(sample) = sample {
            unsafe {
                self.logical.device.cmd_write_timestamp2(
                    command,
                    vk::PipelineStageFlags2::ALL_COMMANDS,
                    sample.0,
                    1,
                )
            };
        }
    }
}
