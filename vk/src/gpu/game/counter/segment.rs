use super::{Active, Counters, GameRenderer, STATISTICS};
use crate::Error;
use ash::vk;

impl GameRenderer {
    /// Begin outside rendering so one query may contain whole rendering
    /// instances. Ordinary draw, attachment and compute boundaries do not end
    /// the guest's cumulative counter interval.
    pub(in super::super) fn counter_prepare(
        &mut self,
        command: vk::CommandBuffer,
        mesh: bool,
    ) -> Result<(), Error> {
        if let Some(active) = &mut self.counters.active_graphics {
            if active.command != command {
                return Err(Error::Phase);
            }
            if active.mesh == mesh {
                active.draw_requests += 1;
                return Ok(());
            }
        }
        // Traditional pipeline-statistic bits must not surround mesh draws.
        self.finish_counter_segment("mesh-transition")?;
        self.end_rendering_scope();
        self.initialize_counters()?;
        if self.counters.pending_graphics.is_some() {
            return Err(Error::Phase);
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
        self.counter_begin(command, mesh)
    }

    fn counter_begin(&mut self, command: vk::CommandBuffer, mesh: bool) -> Result<(), Error> {
        if self.counters.active_graphics.is_some() || self.counters.pending_graphics.is_some() {
            return Err(Error::Phase);
        }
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
        self.counters.active_graphics = Some(Active {
            command,
            mesh,
            draw_requests: 1,
        });
        Ok(())
    }

    /// End outside rendering, before a real observation/reset, queue/mesh
    /// change, private raster operation or submission. No completion wait.
    pub(in super::super) fn finish_counter_segment(
        &mut self,
        reason: &'static str,
    ) -> Result<(), Error> {
        let Some(active) = self.counters.active_graphics else {
            return Ok(());
        };
        if self.submissions.recording.as_ref().map(|b| b.command) != Some(active.command) {
            return Err(Error::Phase);
        }
        self.end_rendering_scope();
        self.counter_end(active.command, active.mesh)?;
        self.retain_counter_segment()?;
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static SEGMENTS: AtomicU64 = AtomicU64::new(0);
        static DRAWS: AtomicU64 = AtomicU64::new(0);
        DRAWS.fetch_add(active.draw_requests, Relaxed);
        let segments = SEGMENTS.fetch_add(1, Relaxed) + 1;
        if segments.is_power_of_two() {
            eprintln!(
                "vk.counter_segments segments={segments} draw_requests={} latest_draw_requests={} boundary={reason}; cumulative graphics queries, physical result proof unchanged",
                DRAWS.load(Relaxed),
                active.draw_requests,
            );
        }
        Ok(())
    }

    fn counter_end(&mut self, command: vk::CommandBuffer, mesh: bool) -> Result<(), Error> {
        if !self
            .counters
            .active_graphics
            .is_some_and(|active| active.command == command && active.mesh == mesh)
        {
            return Err(Error::Phase);
        }
        if let Some(pool) = self.counters.occlusion {
            unsafe { self.logical.device.cmd_end_query(command, pool, 0) };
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
        self.counters.pending_graphics = Some(mesh);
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
        let mesh = self.pending_graphics.ok_or(Error::Phase)?;
        let flags = vk::QueryResultFlags::TYPE_64;
        let mut segment = [0u64; 17];
        let mut unavailable = 0u32;
        if let Some(pool) = self.occlusion {
            let mut result = [0u64];
            unsafe { device.get_query_pool_results(pool, 0, &mut result, flags) }
                .map_err(|_| Error::Fence)?;
            segment[1] = result[0];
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
