//! Metadata for the first shader binding of a sampled video-shaped upload.
use super::ordered;
use crate::{DescriptorValue, Program, Surface, allocation::Span, commands::Op};
use ash::vk;
use std::sync::Weak;

const MAX_UPLOADS: usize = 16;
const MAX_SCANNED_OPS: usize = 16_384;
const MAX_BINDINGS: usize = 8;

struct Upload {
    incarnation: Weak<dyn Send + Sync>,
    image: u64,
    batch: u64,
    slot: usize,
    op: usize,
    subresource: vk::ImageSubresourceLayers,
}

#[derive(Default)]
pub(super) struct Planes {
    watched: Vec<Upload>,
    uploads: usize,
    scanned: usize,
}

fn plane_bytes(image: &Surface) -> Option<u64> {
    let info = &image.0.info;
    if info.kind != vk::ImageType::TYPE_2D
        || info.samples != 1
        || info.extent[0] < 640
        || info.extent[1] < 360
    {
        return None;
    }
    match info.format {
        vk::Format::R8_UNORM => Some(1),
        vk::Format::R8G8_UNORM => Some(2),
        _ => None,
    }
}

impl Planes {
    pub fn gap(&mut self) {
        self.watched.clear();
    }

    pub fn sample(&mut self, batch: u64, lists: &[Program]) -> Vec<String> {
        let mut lines = Vec::new();
        for (slot, p) in lists.iter().enumerate() {
            let p = &p.0;
            for (op, cmd) in ordered::interleaved(&p.source, &p._bridges, &p._launches).enumerate()
            {
                if self.scanned == MAX_SCANNED_OPS
                    || (self.uploads == MAX_UPLOADS && self.watched.is_empty())
                {
                    self.gap();
                    return lines;
                }
                self.scanned += 1;
                let (image, raw, regions) = match cmd {
                    Op::Regions(r) if !r.read => (&r.image, &r.buffer, r.regions.as_slice()),
                    Op::UploadImage(u) => (&u.target, &u.source, u.regions.as_slice()),
                    Op::TileTransfer(t) if t.to_image() => {
                        self.forget(t.image());
                        continue;
                    }
                    Op::CopyImage(c) => {
                        self.forget(&c.dst);
                        continue;
                    }
                    Op::InitializeImage(image) => {
                        self.forget(image);
                        continue;
                    }
                    Op::ClearTexture(c) => {
                        self.forget(&c.surface);
                        continue;
                    }
                    Op::Clear(c) => {
                        self.forget(c.view.surface());
                        continue;
                    }
                    Op::Image(c) if c.transfer != crate::surface::Transfer::Read => {
                        self.forget(&c.surface);
                        continue;
                    }
                    Op::Launch(l) if !self.watched.is_empty() => {
                        self.watched.retain(|u| u.incarnation.strong_count() != 0);
                        let (pipeline, groups) = l.probe_pipeline();
                        let mut remaining = MAX_BINDINGS;
                        self.watched.retain(|u| {
                            let mut found = false;
                            for (material, descriptors) in l.materials().iter().enumerate() {
                                for d in descriptors.diagnostic_descriptors() {
                                    let view = match &d.value {
                                        DescriptorValue::Texture(v) |
                                        DescriptorValue::OrderedSampled(v) |
                                        DescriptorValue::Combined(v, _) => v,
                                        _ => continue,
                                    };
                                    let sub = u.subresource;
                                    if view.surface().identity() != u.image
                                        || !view.info().levels.contains(&sub.mip_level)
                                        || view.info().layers.end <= sub.base_array_layer
                                        || view.info().layers.start >= sub.base_array_layer + sub.layer_count
                                        || !view.info().aspects.intersects(sub.aspect_mask)
                                    {
                                        continue;
                                    }
                                    found = true;
                                    if remaining == 0 {
                                        continue;
                                    }
                                    remaining -= 1;
                                    let artifact = pipeline.0.compute_fingerprint.map(|id| {
                                        use std::fmt::Write;
                                        id.iter().fold(String::new(), |mut s, b| {
                                            let _ = write!(s, "{b:02x}");
                                            s
                                        })
                                    }).unwrap_or_else(|| "-".into());
                                    let vk_binding = pipeline.0.bindings.get(&d.binding);
                                    lines.push(format!(
                                        "nvn.video_consumer slot={slot} op={op} kind={} image={:x} transfer_batch={} transfer_slot={} transfer_op={} pipeline={:x} artifact={artifact} groups={groups:?} material={material} binding={} element={} write={} descriptor={:?} stages={:?} mip={:?} layer={:?}",
                                        l.kind(), u.image, u.batch, u.slot, u.op, pipeline.identity(),
                                        d.binding, d.element, d.write, vk_binding.map(|b| b.kind),
                                        vk_binding.map(|b| b.stages), view.info().levels, view.info().layers,
                                    ));
                                }
                            }
                            !found
                        });
                        continue;
                    }
                    _ => continue,
                };
                let Some(bpp) = plane_bytes(image) else {
                    continue;
                };
                self.forget(image);
                for (region, r) in regions.iter().enumerate() {
                    if self.uploads == MAX_UPLOADS {
                        break;
                    }
                    self.uploads += 1;
                    let (id, incarnation) = image.lifetime_key();
                    self.watched.push(Upload {
                        incarnation,
                        image: id,
                        batch,
                        slot,
                        op,
                        subresource: r.image_subresource,
                    });
                    lines.push(transfer(image, raw, r, bpp, slot, op, region));
                }
            }
        }
        lines
    }

    fn forget(&mut self, image: &Surface) {
        self.watched.retain(|u| u.image != image.identity());
    }
}

fn transfer(
    image: &Surface,
    raw: &Span,
    r: &vk::BufferImageCopy,
    bpp: u64,
    slot: usize,
    op: usize,
    region: usize,
) -> String {
    let e = r.image_extent;
    let o = r.image_offset;
    let s = r.image_subresource;
    let row = if r.buffer_row_length == 0 {
        e.width
    } else {
        r.buffer_row_length
    };
    let rows = if r.buffer_image_height == 0 {
        e.height
    } else {
        r.buffer_image_height
    };
    let pitch = u64::from(row) * bpp;
    let plane_pitch = pitch * u64::from(rows);
    format!(
        "nvn.video_transfer slot={slot} op={op} region={region} raw={:x} retained_start={:x} retained_bytes={} pitch={pitch} plane_pitch={plane_pitch} row_bytes={} rows={} slices={} image={:x} format={:?} extent={}x{}x{} offset={}x{}x{} mip={} layer={} layer_count={} aspect={:?}",
        raw.buffer.address + r.buffer_offset,
        raw.buffer.address + raw.offset,
        raw.len,
        u64::from(e.width) * bpp,
        e.height,
        e.depth,
        image.identity(),
        image.0.info.format,
        e.width,
        e.height,
        e.depth,
        o.x,
        o.y,
        o.z,
        s.mip_level,
        s.base_array_layer,
        s.layer_count,
        s.aspect_mask,
    )
}
