//! Resource-free accounting for a reused whole-region command buffer.
use super::Region;
use crate::program::stream::{Prepared, Recorded};

#[derive(Clone)]
pub(super) struct Profile {
    rendering: [u64; 9],
    cuts: [u64; 7],
    buffers: [u64; 4],
    published_reads: u64,
    reader_releases: u64,
}

impl Profile {
    pub fn capture(recorded: &Recorded) -> Self {
        debug_assert!(recorded.reports.is_empty() && recorded.scene.is_empty());
        Self {
            rendering: recorded.rendering_work,
            cuts: recorded.rendering_cuts,
            buffers: recorded.buffer_work,
            published_reads: recorded.published_reads,
            reader_releases: recorded.reader_releases,
        }
    }

    pub fn instantiate(&self, prepared: &Prepared<'_>, region: &Region<'_>) -> Recorded {
        let mut rendering = self.rendering;
        rendering[1] = region.len().saturating_sub(1) as u64;
        if region.launches[0].draw().unwrap().rate.is_some() {
            rendering[5] = region.len().saturating_sub(1) as u64;
        }
        Recorded {
            samples: Default::default(),
            generated: vec![region.run.clone()],
            generated_work: prepared.regions.work,
            generated_refusals: prepared.regions.refusals,
            native_work: [0, 1, 0, 0, 0, 0, 0, 0],
            rendering_work: rendering,
            rendering_cuts: self.cuts,
            draw_commands_removed: [0; 6],
            query_work: [0; 5],
            report_work: [0; 7],
            reports: Vec::new(),
            dependency_work: [0; 12],
            copy_work: [0; 5],
            detile_work: [0; 2],
            buffer_work: self.buffers,
            writes: region
                .images
                .iter()
                .filter(|image| image.writes())
                .map(|image| image.surface.clone())
                .collect(),
            has_shaders: true,
            scene: Vec::new(),
            window_writes: Default::default(),
            published_reads: self.published_reads,
            reader_releases: self.reader_releases,
        }
    }
}
