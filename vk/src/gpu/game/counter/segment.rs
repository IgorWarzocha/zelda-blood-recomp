use super::{Active, Counters, GameRenderer, STATISTICS};
use crate::Error;
use ash::vk;

pub(in crate::gpu::game) struct RenderingQuery(Active);

impl GameRenderer {
    /// Handle mandatory cuts before the draw's dependencies are considered.
    /// Once a draw elides attachment dependencies in a retained instance, it
    /// must not then leave that instance just to prepare its query.
    pub(in super::super) fn counter_draw_boundary(
        &mut self,
        command: vk::CommandBuffer,
        mesh: bool,
    ) -> Result<(), Error> {
        if let Some(active) = self.counters.active_graphics {
            if active.command != command {
                return Err(Error::Phase);
            }
            if active.mesh != mesh {
                // Traditional statistic bits cannot surround mesh draws.
                self.finish_counter_segment("mesh-transition")?;
            }
        }
        if !self.logical.host_query_reset && self.counters.active_graphics.is_none() {
            self.end_rendering_scope();
        }
        Ok(())
    }

    /// Choose the real query scope after barriers and profiling have had a
    /// chance to close retained rendering. Non-observing corridors still
    /// amortize one outside query across multiple rendering instances.
    pub(in super::super) fn counter_prepare_draw(
        &mut self,
        command: vk::CommandBuffer,
        mesh: bool,
        retained: bool,
        draw_requests: u64,
    ) -> Result<Option<RenderingQuery>, Error> {
        let batch = self.submissions.recording.as_mut().ok_or(Error::Phase)?;
        if batch.command != command {
            return Err(Error::Phase);
        }
        let counter_corridor = std::mem::take(&mut batch.counter_corridor);
        let continued_after_counter = counter_corridor && retained && batch.rendering.is_some();
        if let Some(active) = &mut self.counters.active_graphics {
            if active.command != command
                || active.mesh != mesh
                || (active.inside_rendering && (!retained || batch.rendering.is_none()))
            {
                return Err(Error::Phase);
            }
            active.draw_requests += draw_requests;
            if continued_after_counter {
                log_counter_continuation();
            }
            return Ok(None);
        }
        let inside_rendering = self.logical.host_query_reset
            && retained
            && (counter_corridor || batch.rendering.is_some());
        if !inside_rendering && batch.rendering.is_some() {
            return Err(Error::Phase);
        }
        self.initialize_counters()?;
        let statistics = if mesh {
            self.counters.mesh_statistics
        } else {
            self.counters.statistics
        };
        for pool in [self.counters.occlusion, statistics].into_iter().flatten() {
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
        let active = Active {
            command,
            mesh,
            inside_rendering,
            draw_requests,
        };
        if inside_rendering {
            if continued_after_counter {
                log_counter_continuation();
            }
            return Ok(Some(RenderingQuery(active)));
        }
        self.counter_begin(active);
        Ok(None)
    }

    pub(in super::super) fn counter_begin_rendering(&mut self, query: RenderingQuery) {
        debug_assert!(
            self.submissions
                .recording
                .as_ref()
                .is_some_and(|batch| batch.command == query.0.command && batch.rendering.is_some())
        );
        self.counter_begin(query.0);
    }

    fn counter_begin(&mut self, active: Active) {
        debug_assert!(self.counters.active_graphics.is_none());
        let command = active.command;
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
        let pool = if active.mesh {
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
        self.counters.active_graphics = Some(active);
    }

    /// In-scope queries can end at the observation without ending rendering.
    /// Outside queries must still wrap whole rendering instances.
    pub(in super::super) fn finish_counter_segment(
        &mut self,
        reason: &'static str,
    ) -> Result<(), Error> {
        let Some(active) = self.counters.active_graphics else {
            return Ok(());
        };
        let batch = self.submissions.recording.as_ref().ok_or(Error::Phase)?;
        if batch.command != active.command || (active.inside_rendering && batch.rendering.is_none())
        {
            return Err(Error::Phase);
        }
        if !active.inside_rendering {
            self.end_rendering_scope();
        }
        self.close_counter_segment(active, reason);
        Ok(())
    }

    /// Called by the sole owner of retained rendering immediately before
    /// vkCmdEndRendering. Close only queries begun in this instance; outside
    /// queries continue to fold draws across the boundary.
    pub(in super::super) fn end_rendering_counter(&mut self, command: vk::CommandBuffer) {
        if let Some(active) = self.counters.active_graphics.filter(|a| a.inside_rendering) {
            assert_eq!(active.command, command, "rendering owns its active counter");
            self.close_counter_segment(active, "rendering-boundary");
        }
    }

    fn close_counter_segment(&mut self, active: Active, reason: &'static str) {
        let command = active.command;
        if let Some(pool) = self.counters.occlusion {
            unsafe { self.logical.device.cmd_end_query(command, pool, 0) };
        }
        let pool = if active.mesh {
            self.counters.mesh_statistics
        } else {
            self.counters.statistics
        };
        if let Some(pool) = pool {
            unsafe { self.logical.device.cmd_end_query(command, pool, 0) };
        }
        self.counters.active_graphics = None;
        self.retain_counter_segment(active.mesh);
        log_segment(active, reason);
    }
}

fn log_counter_continuation() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CONTINUATIONS: AtomicU64 = AtomicU64::new(0);
    let continued = CONTINUATIONS.fetch_add(1, Relaxed) + 1;
    if continued.is_power_of_two() {
        eprintln!("vk.rendering_scope continued_after_graphics_counter={continued}");
    }
}

fn log_segment(active: Active, reason: &'static str) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static SEGMENTS: AtomicU64 = AtomicU64::new(0);
    static DRAWS: AtomicU64 = AtomicU64::new(0);
    static IN_RENDERING: AtomicU64 = AtomicU64::new(0);
    static KEPT_ON_GUEST: AtomicU64 = AtomicU64::new(0);
    DRAWS.fetch_add(active.draw_requests, Relaxed);
    if active.inside_rendering {
        IN_RENDERING.fetch_add(1, Relaxed);
        if reason == "guest-counter" {
            KEPT_ON_GUEST.fetch_add(1, Relaxed);
        }
    }
    let segments = SEGMENTS.fetch_add(1, Relaxed) + 1;
    if segments.is_power_of_two() {
        eprintln!(
            "vk.counter_segments segments={segments} draw_requests={} latest_draw_requests={} boundary={reason} inside_rendering={} kept_rendering_on_guest={}",
            DRAWS.load(Relaxed),
            active.draw_requests,
            IN_RENDERING.load(Relaxed),
            KEPT_ON_GUEST.load(Relaxed),
        );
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
        let mesh = self.ended_mesh.ok_or(Error::Phase)?;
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
