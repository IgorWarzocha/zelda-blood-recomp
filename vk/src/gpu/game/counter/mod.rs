//! Semantic counter segments are recycled only after hardware completion.
mod commands;
pub(super) mod pools;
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

// These guest selectors observe graphics only. Compute dispatches cannot change
// them and must not allocate query segments. Timestamp reports remain explicit
// command-position queries, independent of graphics statistics.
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
    capabilities: Option<pools::Capabilities>,
    active: Option<segment::Active>,
    clock: Option<timestamp::Clock>,
}

impl Counters {
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        if let Some(active) = self.active.take() {
            active.destroy(device);
        }
    }
}

impl GameRenderer {
    pub(super) fn counters_pending(&self) -> bool {
        self.counters.active.is_some()
    }

    fn counter_capabilities(&mut self) -> pools::Capabilities {
        *self
            .counters
            .capabilities
            .get_or_insert_with(|| pools::Capabilities::new(&self.logical.core_features))
    }

    /// Reject selectors that cannot be measured, rather than inventing zeros.
    fn validate_counter_selector(&mut self, selector: u64) -> Result<Option<pools::Stream>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if matches!(selector, 0 | 16) {
            self.initialize_timestamp()?;
            return Ok(None);
        }
        let caps = self.counter_capabilities();
        caps.stream(selector).map(Some).ok_or(Error::Unsupported)
    }

    /// Drain into the currently executing NVN queue, including before switching
    /// queues. The hardware queue itself is shared by independent NVN queues.
    pub fn set_counter_scope(&mut self, queue: u64) -> Result<(), Error> {
        if self.submissions.counter_scope != queue {
            self.finish_counter_segment("queue-scope")?;
            if !self.counter_actions.is_empty() {
                return Err(Error::Phase);
            }
            self.seal_recorded()?;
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
