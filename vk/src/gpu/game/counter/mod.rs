//! Per-command query slots are recycled only after hardware completion.
mod commands;
pub(super) mod query;
mod segment;
mod timestamp;
pub(super) use commands::RecordedAction;
pub use commands::{
    CounterClock, CounterCommand, CounterResult, RecordedCounters, SubmittedCounters,
};

use super::GameRenderer;
use crate::Error;
use ash::vk;

// Vulkan returns pipeline statistics in increasing flag-bit order.
const STATISTICS: [(u64, vk::QueryPipelineStatisticFlags); 9] = [
    (2, vk::QueryPipelineStatisticFlags::INPUT_ASSEMBLY_VERTICES),
    (
        3,
        vk::QueryPipelineStatisticFlags::INPUT_ASSEMBLY_PRIMITIVES,
    ),
    (
        4,
        vk::QueryPipelineStatisticFlags::VERTEX_SHADER_INVOCATIONS,
    ),
    (
        7,
        vk::QueryPipelineStatisticFlags::GEOMETRY_SHADER_INVOCATIONS,
    ),
    (
        10,
        vk::QueryPipelineStatisticFlags::GEOMETRY_SHADER_PRIMITIVES,
    ),
    (11, vk::QueryPipelineStatisticFlags::CLIPPING_INVOCATIONS),
    (12, vk::QueryPipelineStatisticFlags::CLIPPING_PRIMITIVES),
    (
        8,
        vk::QueryPipelineStatisticFlags::FRAGMENT_SHADER_INVOCATIONS,
    ),
    (
        6,
        vk::QueryPipelineStatisticFlags::TESSELLATION_EVALUATION_SHADER_INVOCATIONS,
    ),
];

#[derive(Default)]
pub(super) struct Counters {
    initialized: bool,
    reset_selectors: std::collections::HashMap<u64, u32>,
    occlusion: Option<vk::QueryPool>,
    statistics: Option<vk::QueryPool>,
    mesh_statistics: Option<vk::QueryPool>,
    statistics_mask: vk::QueryPipelineStatisticFlags,
    active_graphics: Option<(bool, bool)>,
    pending_graphics: Option<(bool, bool)>,
    clock: Option<timestamp::Clock>,
}

impl Counters {
    fn demand_measurement() -> bool {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ENABLED.get_or_init(|| {
            let enabled = std::env::var("ZELDA_EXPERIMENT_DEMAND_COUNTERS")
                .is_ok_and(|value| value == "1");
            if enabled {
                eprintln!("vk: EXPERIMENT defer pipeline/occlusion queries until guest reset; unmeasured reports fail, timestamps remain measured");
            }
            enabled
        })
    }

    fn segments_enabled(&self) -> bool {
        !Self::demand_measurement() || !self.reset_selectors.is_empty()
    }

    pub(super) fn destroy(&mut self, device: &ash::Device) {
        for pool in [
            self.occlusion.take(),
            self.statistics.take(),
            self.mesh_statistics.take(),
        ]
        .into_iter()
        .flatten()
        {
            unsafe { device.destroy_query_pool(pool, None) };
        }
    }
}

impl GameRenderer {
    pub(super) fn retain_counter_segment(&mut self) -> Result<(), Error> {
        if !self.counters.segments_enabled() {
            return Ok(());
        }
        let counters = &mut self.counters;
        let queries = Counters {
            initialized: counters.initialized,
            occlusion: counters.occlusion.take(),
            statistics: counters.statistics.take(),
            mesh_statistics: counters.mesh_statistics.take(),
            statistics_mask: counters.statistics_mask,
            pending_graphics: counters.pending_graphics.take(),
            ..Default::default()
        };
        counters.initialized = false;
        let query = query::Query::new(query::Pools::Segment(queries), self.lifetime.clone());
        self.submissions
            .recording
            .as_mut()
            .ok_or(Error::Phase)?
            .queries
            .push(query.clone());
        self.append_counter_action(commands::Action::Delta(query))?;
        Ok(())
    }

    pub(super) fn counters_pending(&self) -> bool {
        self.counters.active_graphics.is_some() || self.counters.pending_graphics.is_some()
    }

    fn initialize_counters(&mut self) -> Result<(), Error> {
        if self.counters.initialized {
            return Ok(());
        }
        if let Some(mut queries) = self.submissions.free_queries.pop() {
            self.counters.occlusion = queries.occlusion.take();
            self.counters.statistics = queries.statistics.take();
            self.counters.mesh_statistics = queries.mesh_statistics.take();
            self.counters.statistics_mask = queries.statistics_mask;
            self.counters.initialized = true;
            return Ok(());
        }
        let features = unsafe {
            self.loaded
                .instance()
                .get_physical_device_features(self.adapter.physical)
        };
        if features.occlusion_query_precise != 0 {
            self.counters.occlusion = Some(create_pool(
                &self.logical.device,
                vk::QueryType::OCCLUSION,
                vk::QueryPipelineStatisticFlags::empty(),
            )?);
        }
        if features.pipeline_statistics_query != 0 {
            let mask = STATISTICS
                .iter()
                .filter(|(id, _)| match id {
                    7 | 10 => features.geometry_shader != 0,
                    6 => features.tessellation_shader != 0,
                    _ => true,
                })
                .fold(
                    vk::QueryPipelineStatisticFlags::empty(),
                    |mask, (_, flag)| mask | *flag,
                );
            match create_pool(
                &self.logical.device,
                vk::QueryType::PIPELINE_STATISTICS,
                mask,
            ) {
                Ok(pool) => {
                    self.counters.statistics = Some(pool);
                    self.counters.statistics_mask = mask;
                }
                Err(error) => {
                    self.counters.destroy(&self.logical.device);
                    return Err(error);
                }
            }
            match create_pool(
                &self.logical.device,
                vk::QueryType::PIPELINE_STATISTICS,
                vk::QueryPipelineStatisticFlags::FRAGMENT_SHADER_INVOCATIONS,
            ) {
                Ok(pool) => self.counters.mesh_statistics = Some(pool),
                Err(error) => {
                    self.counters.destroy(&self.logical.device);
                    return Err(error);
                }
            }
        }
        self.counters.initialized = true;
        Ok(())
    }

    /// Reject selectors that cannot be measured, rather than inventing zeros.
    fn validate_counter_selector(&mut self, selector: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        self.initialize_counters()?;
        match selector {
            0 | 16 => self.initialize_timestamp(),
            1 if self.counters.occlusion.is_some() => Ok(()),
            n if self.counters.statistics.is_some()
                && STATISTICS.iter().any(|(id, flag)| {
                    *id == n && self.counters.statistics_mask.contains(*flag)
                }) =>
            {
                Ok(())
            }
            _ => Err(Error::Unsupported),
        }
    }

    /// Drain into the currently executing NVN queue, including before switching
    /// queues. The hardware queue itself is shared by independent NVN queues.
    pub fn set_counter_scope(&mut self, queue: u64) -> Result<(), Error> {
        if self.submissions.counter_scope != queue {
            if !self.counter_actions.is_empty() {
                return Err(Error::Phase);
            }
            self.flush_recorded()?;
        }
        self.submissions.counter_scope = queue;
        Ok(())
    }
}

fn create_pool(
    device: &ash::Device,
    kind: vk::QueryType,
    statistics: vk::QueryPipelineStatisticFlags,
) -> Result<vk::QueryPool, Error> {
    let info = vk::QueryPoolCreateInfo::default()
        .query_type(kind)
        .query_count(1)
        .pipeline_statistics(statistics);
    unsafe { device.create_query_pool(&info, None) }.map_err(|_| Error::Memory)
}
