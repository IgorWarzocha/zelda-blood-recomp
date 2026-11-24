//! Current invocation effects are collected independently of cached primaries.
use super::*;
use crate::surface::Transfer;
use std::collections::HashMap;
#[derive(Default)]
pub(super) struct Summary {
    pub(super) copy_work: [u64; 5],
    pub(super) detile_work: [u64; 2],
    pub(super) buffer_work: [u64; 4],
    pub(super) writes: HashMap<vk::Image, Surface>,
    pub(super) seed_images: super::super::seed_images::SeedImages,
    pub(super) published_reads: u64,
    pub(super) reader_releases: u64,
    pub(super) has_shaders: bool,
    pub(super) scene: Vec<Arc<crate::scene::SceneOp>>,
    pub(super) window_writes: window_trace::Writes,
}

impl Summary {
    pub(super) fn collect(&mut self, stream: Stream<'_>, buffer_uses: &mut Uses) {
        let Self {
            writes,
            seed_images,
            ..
        } = self;
        let source = stream.source;
        if let Some(gate) = stream.gate {
            let use_ = gate.read();
            buffer_uses.add(&use_.span, use_.scope);
        }
        for (seq, (op, gate)) in stream.gated_ops().enumerate() {
            if let Some(extent) = source.window_extent {
                self.window_writes.record(extent, seq, op);
            }
            buffers::visit_execution(op, gate, |span, scope| buffer_uses.add(span, scope));
            self.has_shaders |= gate.is_some() && crate::predicate::transfer::is_action(op);
            match op {
                Op::Timestamp(_) | Op::SampleReport(..) => {}
                Op::Scene(scene) => {
                    scene.images(|s, _, write| {
                        seed_images.add(s);
                        if write {
                            writes.entry(s.0.handle).or_insert_with(|| s.clone());
                        }
                    });
                    self.scene.push(scene.clone());
                }
                Op::TileTransfer(t) => {
                    let s = t.image();
                    seed_images.add(s);
                    if t.to_image() {
                        writes.entry(s.0.handle).or_insert_with(|| s.clone());
                    }
                }
                Op::ReadBlocks(r) => seed_images.add(&r.image),
                Op::Astc(d) => {
                    seed_images.add(d.image());
                    writes
                        .entry(d.image().0.handle)
                        .or_insert_with(|| d.image().clone());
                }
                Op::CopyImage(c) => {
                    seed_images.add(&c.src);
                    seed_images.add(&c.dst);
                    writes
                        .entry(c.dst.0.handle)
                        .or_insert_with(|| c.dst.clone());
                }
                Op::Regions(r) => {
                    seed_images.add(&r.image);
                    if !r.read {
                        writes
                            .entry(r.image.0.handle)
                            .or_insert_with(|| r.image.clone());
                    }
                }
                Op::Clear(c) => {
                    let s = c.view.surface();
                    seed_images.add(s);
                    writes.entry(s.0.handle).or_insert_with(|| s.clone());
                }
                Op::ColorMask(c) => {
                    let s = c.view.surface();
                    seed_images.add(s);
                    writes.entry(s.0.handle).or_insert_with(|| s.clone());
                }
                Op::StencilMask(c) => {
                    let s = c.view.surface();
                    seed_images.add(s);
                    writes.entry(s.0.handle).or_insert_with(|| s.clone());
                }
                Op::ClearTexture(c) => {
                    let s = &c.surface;
                    seed_images.add(s);
                    writes.entry(s.0.handle).or_insert_with(|| s.clone());
                }
                Op::Launch(l) => {
                    for use_ in l.image_uses() {
                        let s = &use_.surface;
                        seed_images.add(s);
                        if use_.writes() {
                            writes.entry(s.0.handle).or_insert_with(|| s.clone());
                        }
                    }
                    self.has_shaders = true;
                }
                Op::Copy { origin, .. } => self.copy_work[origin.stat_index()] += 1,
                Op::Compare(_)
                | Op::EventSignal(_)
                | Op::Fill { .. }
                | Op::HostRead(_)
                | Op::HostRaw(_) => {}
                Op::InitializeImage(image) => {
                    writes
                        .entry(image.0.handle)
                        .or_insert_with(|| image.clone());
                }
                Op::Image(copy) => {
                    seed_images.add(&copy.surface);
                    if copy.transfer != Transfer::Read {
                        writes
                            .entry(copy.surface.0.handle)
                            .or_insert_with(|| copy.surface.clone());
                    }
                }
                Op::Barrier(_) | Op::SampleBoundary(..) | Op::SampleReduce(_) => {}
            }
        }
    }
}
