//! Graphics query types, physical pool reuse and immutable result collection.
use super::{STATISTICS, create_pool};
use crate::Error;
use ash::vk;

#[derive(Clone, Copy)]
pub(super) enum Stream {
    Occlusion,
    Statistics,
}

#[derive(Clone, Copy)]
pub(super) struct Capabilities {
    precise_occlusion: bool,
    statistics: vk::QueryPipelineStatisticFlags,
}

impl Capabilities {
    pub fn new(features: &vk::PhysicalDeviceFeatures) -> Self {
        let mut statistics = vk::QueryPipelineStatisticFlags::empty();
        if features.pipeline_statistics_query != 0 {
            for (id, flag) in STATISTICS {
                if match id {
                    7 | 10 => features.geometry_shader != 0,
                    6 => features.tessellation_shader != 0,
                    _ => true,
                } {
                    statistics |= flag;
                }
            }
        }
        Self {
            precise_occlusion: features.occlusion_query_precise != 0,
            statistics,
        }
    }

    pub fn stream(self, selector: u64) -> Option<Stream> {
        match selector {
            1 if self.precise_occlusion => Some(Stream::Occlusion),
            n if STATISTICS
                .iter()
                .any(|(id, flag)| *id == n && self.statistics.contains(*flag)) =>
            {
                Some(Stream::Statistics)
            }
            _ => None,
        }
    }

    pub fn kinds(self, mesh: bool) -> [Option<Kind>; 2] {
        [
            self.precise_occlusion.then_some(Kind::Occlusion),
            (!self.statistics.is_empty()).then_some(if mesh {
                Kind::MeshStatistics
            } else {
                Kind::Statistics(self.statistics)
            }),
        ]
    }
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Occlusion,
    Statistics(vk::QueryPipelineStatisticFlags),
    MeshStatistics,
}

impl Kind {
    fn slot(self) -> usize {
        match self {
            Self::Occlusion => 0,
            Self::Statistics(_) => 1,
            Self::MeshStatistics => 2,
        }
    }

    fn statistics(self) -> vk::QueryPipelineStatisticFlags {
        match self {
            Self::Occlusion => vk::QueryPipelineStatisticFlags::empty(),
            Self::Statistics(mask) => mask,
            Self::MeshStatistics => vk::QueryPipelineStatisticFlags::FRAGMENT_SHADER_INVOCATIONS,
        }
    }
}

pub(super) struct Pool {
    pub handle: vk::QueryPool,
    pub kind: Kind,
}

#[derive(Default)]
pub(in super::super) struct FreePools([Vec<vk::QueryPool>; 3]);

impl FreePools {
    pub(super) fn acquire(&mut self, device: &ash::Device, kind: Kind) -> Result<Pool, Error> {
        let handle = match self.0[kind.slot()].pop() {
            Some(handle) => handle,
            None => create_pool(
                device,
                match kind {
                    Kind::Occlusion => vk::QueryType::OCCLUSION,
                    _ => vk::QueryType::PIPELINE_STATISTICS,
                },
                kind.statistics(),
            )?,
        };
        Ok(Pool { handle, kind })
    }

    pub(in super::super) fn recycle(&mut self, segment: Segment) {
        for pool in segment.0.into_iter().flatten() {
            self.0[pool.kind.slot()].push(pool.handle);
        }
    }

    pub(in super::super) fn destroy(&mut self, device: &ash::Device) {
        for handle in self.0.iter_mut().flat_map(|list| list.drain(..)) {
            unsafe { device.destroy_query_pool(handle, None) };
        }
    }
}

pub(in super::super) struct Segment(pub(super) [Option<Pool>; 2]);

#[derive(Clone, Copy)]
pub(super) struct Delta {
    pub values: [u64; 17],
    pub unavailable: u32,
}

impl Segment {
    pub(super) fn destroy(self, device: &ash::Device) {
        for pool in self.0.into_iter().flatten() {
            unsafe { device.destroy_query_pool(pool.handle, None) };
        }
    }

    /// Only after actual hardware proof; never use the Vulkan WAIT flag.
    pub(super) fn collect(&self, device: &ash::Device) -> Result<Delta, Error> {
        let flags = vk::QueryResultFlags::TYPE_64;
        let mut values = [0u64; 17];
        let mut unavailable = 0;
        for pool in self.0.iter().flatten() {
            if matches!(pool.kind, Kind::Occlusion) {
                let mut result = [0u64];
                unsafe { device.get_query_pool_results(pool.handle, 0, &mut result, flags) }
                    .map_err(|_| Error::Fence)?;
                values[1] = result[0];
                continue;
            }

            // Each Ash slice element must hold one query's complete record.
            let mut result = [[0u64; 9]; 1];
            unsafe { device.get_query_pool_results(pool.handle, 0, &mut result, flags) }
                .map_err(|_| Error::Fence)?;
            let mask = pool.kind.statistics();
            for ((selector, _), value) in STATISTICS
                .iter()
                .filter(|(_, flag)| mask.contains(*flag))
                .zip(result[0])
            {
                values[*selector as usize] = value;
            }
            if matches!(pool.kind, Kind::MeshStatistics) {
                // Preserve missing coverage until the individual selector is reset.
                for (selector, _) in STATISTICS.iter().filter(|(selector, _)| *selector != 8) {
                    unavailable |= 1 << selector;
                }
            }
        }
        Ok(Delta {
            values,
            unavailable,
        })
    }
}
