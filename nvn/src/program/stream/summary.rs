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
    pub(super) published_reads: u64,
    pub(super) reader_releases: u64,
    pub(super) has_shaders: bool,
    pub(super) scene: Vec<Arc<crate::scene::SceneOp>>,
    pub(super) window_writes: window_trace::Writes,
}

impl Summary {
    pub(super) fn collect(&mut self, stream: Stream<'_>, buffer_uses: &mut Uses) {
        let Self { writes, .. } = self;
        let source = stream.source;
        if let Some(gate) = stream.gate {
            let use_ = gate.read();
            buffer_uses.add(&use_.span, use_.scope);
        }
        for (seq, op) in stream.ops().enumerate() {
            if let Some(extent) = source.window_extent {
                self.window_writes.record(extent, seq, op);
            }
            buffers::visit(op, |span, scope| buffer_uses.add(span, scope));
            match op {
                Op::Timestamp(_) | Op::SampleReport(..) => {}
                Op::Scene(scene) => {
                    scene.images(|s, _, write| {
                        if write {
                            writes.entry(s.0.handle).or_insert_with(|| s.clone());
                        }
                    });
                    self.scene.push(scene.clone());
                }
                Op::TileTransfer(t) => {
                    let s = t.image();
                    if t.to_image() {
                        writes.entry(s.0.handle).or_insert_with(|| s.clone());
                    }
                }
                Op::ReadBlocks(_) => {}
                Op::Astc(d) => {
                    writes
                        .entry(d.image().0.handle)
                        .or_insert_with(|| d.image().clone());
                }
                Op::CopyImage(c) => {
                    writes
                        .entry(c.dst.0.handle)
                        .or_insert_with(|| c.dst.clone());
                }
                Op::Regions(r) => {
                    if !r.read {
                        writes
                            .entry(r.image.0.handle)
                            .or_insert_with(|| r.image.clone());
                    }
                }
                Op::Clear(c) => {
                    let s = c.view.surface();
                    writes.entry(s.0.handle).or_insert_with(|| s.clone());
                }
                Op::ClearTexture(c) => {
                    let s = &c.surface;
                    writes.entry(s.0.handle).or_insert_with(|| s.clone());
                }
                Op::Launch(l) => {
                    l.physical_image_writes(|s| {
                        writes.entry(s.0.handle).or_insert_with(|| s.clone());
                    });
                    self.has_shaders = true;
                }
                Op::Copy { origin, .. } => self.copy_work[*origin as usize] += 1,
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
                Op::UploadImage(up) => {
                    writes
                        .entry(up.target.0.handle)
                        .or_insert_with(|| up.target.clone());
                }
                Op::Image(copy) => {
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
