use super::{
    GameRenderer,
    commands::Action,
    pools::{Kind, Pool, Segment, Stream},
    query::{Pools, Query},
};
use crate::Error;
use ash::vk;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

struct Interval {
    pool: Pool,
    draws: u64,
}

pub(super) struct Active {
    command: vk::CommandBuffer,
    mesh: bool,
    intervals: [Option<Interval>; 2],
}

impl Active {
    pub(super) fn destroy(self, device: &ash::Device) {
        Segment(self.intervals.map(|interval| interval.map(|i| i.pool))).destroy(device);
    }
}

impl GameRenderer {
    /// Start only the missing streams, outside rendering so each query can
    /// contain whole rendering instances.
    pub(in super::super) fn counter_prepare(
        &mut self,
        command: vk::CommandBuffer,
        mesh: bool,
    ) -> Result<(), Error> {
        if let Some(active) = &mut self.counters.active {
            if active.command != command {
                return Err(Error::Phase);
            }
            if active.mesh != mesh {
                // Traditional pipeline-statistic bits cannot surround mesh draws.
                self.finish_counter_segment("mesh-transition")?;
            } else if let [Some(occlusion), Some(statistics)] = &mut active.intervals {
                occlusion.draws += 1;
                statistics.draws += 1;
                return Ok(());
            }
        }

        for (index, kind) in self
            .counter_capabilities()
            .kinds(mesh)
            .into_iter()
            .enumerate()
        {
            let Some(kind) = kind else {
                continue;
            };
            if let Some(interval) = self
                .counters
                .active
                .as_mut()
                .and_then(|active| active.intervals[index].as_mut())
            {
                interval.draws += 1;
                continue;
            }
            self.end_rendering_scope();
            let pool = self
                .submissions
                .free_queries
                .acquire(&self.logical.device, kind)?;
            let device = &self.logical.device;
            unsafe {
                if self.logical.host_query_reset {
                    device.reset_query_pool(pool.handle, 0, 1);
                } else {
                    device.cmd_reset_query_pool(command, pool.handle, 0, 1);
                }
                device.cmd_begin_query(
                    command,
                    pool.handle,
                    0,
                    if matches!(kind, Kind::Occlusion) {
                        vk::QueryControlFlags::PRECISE
                    } else {
                        vk::QueryControlFlags::empty()
                    },
                );
            }
            let active = self.counters.active.get_or_insert(Active {
                command,
                mesh,
                intervals: [None, None],
            });
            active.intervals[index] = Some(Interval { pool, draws: 1 });
        }
        Ok(())
    }

    /// Shared boundary: no guest query can cross a queue/body change, private
    /// raster work or the switch between mesh and traditional draws.
    pub(in super::super) fn finish_counter_segment(
        &mut self,
        reason: &'static str,
    ) -> Result<(), Error> {
        self.finish_counter_streams(None, reason)
    }

    /// A guest observation/reset orders the selected stream's delta before
    /// that action. The other stream has no observer or reset here, so its
    /// delta can be appended at a later boundary without changing totals.
    pub(super) fn finish_counter_streams(
        &mut self,
        stream: Option<Stream>,
        reason: &'static str,
    ) -> Result<(), Error> {
        let Some(active) = &self.counters.active else {
            return Ok(());
        };
        let selected = |index| stream.is_none_or(|stream| stream as usize == index);
        if !active
            .intervals
            .iter()
            .enumerate()
            .any(|(index, interval)| selected(index) && interval.is_some())
        {
            return Ok(());
        }

        let command = active.command;
        let batch = self.submissions.recording.as_ref().ok_or(Error::Phase)?;
        if batch.command != command || batch.operations == 0 {
            return Err(Error::Phase);
        }
        self.end_rendering_scope();
        let mut active = self.counters.active.take().unwrap();
        let mut draws = [0; 2];
        let pools = Segment(std::array::from_fn(|index| {
            if !selected(index) {
                return None;
            }
            let Interval { pool, draws: n } = active.intervals[index].take()?;
            unsafe { self.logical.device.cmd_end_query(command, pool.handle, 0) };
            draws[index] = n;
            Some(pool)
        }));
        if active.intervals.iter().any(Option::is_some) {
            self.counters.active = Some(active);
        }

        let query = Query::new(Pools::Segment(pools), self.lifetime.clone());
        self.submissions
            .recording
            .as_mut()
            .unwrap()
            .queries
            .push(query.clone());
        self.append_counter_action(Action::Delta(query))?;
        log_segment(draws, reason);
        Ok(())
    }
}

fn log_segment(draws: [u64; 2], reason: &'static str) {
    static SEGMENTS: AtomicU64 = AtomicU64::new(0);
    static OCCLUSION: AtomicU64 = AtomicU64::new(0);
    static STATISTICS: AtomicU64 = AtomicU64::new(0);
    if draws[0] != 0 {
        OCCLUSION.fetch_add(1, Relaxed);
    }
    if draws[1] != 0 {
        STATISTICS.fetch_add(1, Relaxed);
    }
    let segments = SEGMENTS.fetch_add(1, Relaxed) + 1;
    if segments.is_power_of_two() {
        eprintln!(
            "vk.counter_segments segments={segments} occlusion_segments={} statistics_segments={} latest_draw_requests={draws:?} boundary={reason}",
            OCCLUSION.load(Relaxed),
            STATISTICS.load(Relaxed),
        );
    }
}
