use super::{Counters, GameRenderer, STATISTICS};
use crate::Error;
use ash::vk;

impl GameRenderer {
    /// Pools are fresh or physically retired with immutable results captured.
    pub(in super::super) fn counter_prepare(
        &mut self,
        command: vk::CommandBuffer,
    ) -> Result<(), Error> {
        self.initialize_counters()?;
        if self.counters.active_graphics.is_some() || self.counters.pending_graphics.is_some() {
            return Err(Error::Phase);
        }
        if !self.logical.host_query_reset {
            self.end_rendering_scope();
        }
        for pool in [
            self.counters.occlusion,
            self.counters.statistics,
            self.counters.mesh_statistics,
        ]
        .into_iter()
        .flatten()
        {
            unsafe {
                if self.logical.host_query_reset {
                    self.logical.device.reset_query_pool(pool, 0, 1);
                } else {
                    self.logical
                        .device
                        .cmd_reset_query_pool(command, pool, 0, 1);
                }
            };
        }
        Ok(())
    }

    /// Graphics begin/end must be within the SAME rendering instance. Dispatch
    /// uses graphics=false and never starts an occlusion query outside rendering.
    pub(in super::super) fn counter_begin(
        &mut self,
        command: vk::CommandBuffer,
        graphics: bool,
        mesh: bool,
    ) -> Result<(), Error> {
        if (mesh && !graphics)
            || self.counters.active_graphics.is_some()
            || self.counters.pending_graphics.is_some()
        {
            return Err(Error::Phase);
        }
        if graphics {
            if let Some(pool) = self.counters.occlusion {
                unsafe {
                    self.logical.device.cmd_begin_query(
                        command,
                        pool,
                        0,
                        vk::QueryControlFlags::PRECISE,
                    )
                };
            }
        }
        let pool = if mesh {
            self.counters.mesh_statistics
        } else {
            self.counters.statistics
        };
        if let Some(pool) = pool {
            unsafe {
                self.logical.device.cmd_begin_query(
                    command,
                    pool,
                    0,
                    vk::QueryControlFlags::empty(),
                )
            };
        }
        self.counters.active_graphics = Some((graphics, mesh));
        Ok(())
    }

    pub(in super::super) fn counter_end(
        &mut self,
        command: vk::CommandBuffer,
        graphics: bool,
        mesh: bool,
    ) -> Result<(), Error> {
        if self.counters.active_graphics != Some((graphics, mesh)) {
            return Err(Error::Phase);
        }
        if graphics {
            if let Some(pool) = self.counters.occlusion {
                unsafe { self.logical.device.cmd_end_query(command, pool, 0) };
            }
        }
        let pool = if mesh {
            self.counters.mesh_statistics
        } else {
            self.counters.statistics
        };
        if let Some(pool) = pool {
            unsafe { self.logical.device.cmd_end_query(command, pool, 0) };
        }
        self.counters.active_graphics = None;
        self.counters.pending_graphics = Some((graphics, mesh));
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Delta {
    pub values: [u64; 17],
    pub unavailable: u32,
}

impl Counters {
    /// Read only after actual hardware proof, without a Vulkan WAIT flag.
    pub(super) fn collect(&self, device: &ash::Device) -> Result<Delta, Error> {
        let (graphics, mesh) = self.pending_graphics.ok_or(Error::Phase)?;
        let flags = vk::QueryResultFlags::TYPE_64;
        let mut segment = [0u64; 17];
        let mut unavailable = 0u32;
        if graphics {
            if let Some(pool) = self.occlusion {
                let mut result = [0u64];
                unsafe { device.get_query_pool_results(pool, 0, &mut result, flags) }
                    .map_err(|_| Error::Fence)?;
                segment[1] = result[0];
            }
        }
        let pool = if mesh {
            self.mesh_statistics
        } else {
            self.statistics
        };
        if let Some(pool) = pool {
            // Ash derives queryCount from the number of slice elements. Each
            // element must hold ONE query's complete pipeline-statistic record.
            let mut result = [[0u64; 9]; 1];
            let mask = if mesh {
                vk::QueryPipelineStatisticFlags::FRAGMENT_SHADER_INVOCATIONS
            } else {
                self.statistics_mask
            };
            unsafe { device.get_query_pool_results(pool, 0, &mut result, flags) }
                .map_err(|_| Error::Fence)?;
            for ((selector, _), value) in STATISTICS
                .iter()
                .filter(|(_, flag)| mask.contains(*flag))
                .zip(result[0])
            {
                segment[*selector as usize] = value;
            }
        }
        if mesh {
            // Traditional pipeline statistics cannot legally surround mesh
            // draws (vkCmdDrawMeshTasksEXT). Preserve that missing
            // coverage until reset; never turn an unmeasured counter into zero.
            for (selector, _) in STATISTICS.iter().filter(|(selector, _)| *selector != 8) {
                unavailable |= 1 << selector;
            }
        }
        Ok(Delta {
            values: segment,
            unavailable,
        })
    }
}
