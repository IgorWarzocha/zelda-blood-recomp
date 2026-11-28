//! Immutable private query effects and weak publication targets accompany replay.
use super::super::{outputs, rendering::Cuts, stream::Recorded};
use crate::{
    WeakSurface,
    samples::Effects,
    surface::{Image, Surface},
};
use std::sync::{Arc, Weak};

pub(super) struct Facts {
    pub samples: Arc<Effects>,
    pub rendering: [u64; super::super::rendering::WORK],
    pub cuts: Cuts,
    pub query: outputs::Work,
    pub reports: outputs::ReportWork,
    pub dependencies: [u64; 12],
    pub copies: [u64; 5],
    pub buffers: [u64; 4],
    pub published_reads: u64,
    pub writes: Vec<Weak<Image>>,
    // Initializers belong to new image incarnations. Admission can consume an
    // armed seed but never rearm it, so matched fixed owners lend this one list.
    pub seeds: Box<[WeakSurface]>,
}

impl Facts {
    pub fn recorded(&self, input: &super::identity::Identity, reused: bool) -> Recorded {
        let draws = input.draws.len() as u64;
        let mut native = [0; 10];
        native[usize::from(reused)] = 1;
        native[8] = self.samples.slots.len() as u64;
        Recorded {
            samples: self.samples.clone(),
            tapes: Vec::new(),
            generated_work: [
                draws,
                input.regions,
                draws,
                input.record_bytes,
                0,
                0,
                0,
                0,
                0,
                input.regions,
            ],
            generated_refusals: [0; 9],
            native_work: native,
            rendering_work: self.rendering,
            rendering_cuts: self.cuts,
            draw_commands_removed: [0; 6],
            query_work: self.query,
            report_work: self.reports,
            reports: Vec::new(),
            report_cuts: Vec::new(),
            dependency_work: self.dependencies,
            copy_work: self.copies,
            detile_work: Default::default(),
            depth_route_ids: Box::default(),
            buffer_work: self.buffers,
            writes: self
                .writes
                .iter()
                .map(|image| Surface(image.upgrade().expect("matched tape target")))
                .collect(),
            seed_images: self
                .seeds
                .iter()
                .filter_map(WeakSurface::upgrade)
                .filter(|surface| surface.pending_seed().is_some())
                .collect(),
            has_shaders: true,
            scene: Vec::new(),
            window_writes: Default::default(),
            published_reads: self.published_reads,
            reader_releases: self.writes.len() as u64,
        }
    }
}
