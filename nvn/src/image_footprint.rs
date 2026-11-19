use crate::{Surface, TextureRegion, TextureView, commands::Op, surface::Transfer};
use ash::vk;
use std::collections::HashMap;
#[derive(Clone)]
pub struct TextureAccess {
    pub surface: Surface,
    pub region: TextureRegion,
    pub read: bool,
    pub write: bool,
    pub overwrite: bool,
}
impl Surface {
    pub fn identity(&self) -> u64 {
        std::sync::Arc::as_ptr(&self.0) as usize as u64
    }
    pub fn lifetime_key(&self) -> (u64, std::sync::Weak<dyn Send + Sync>) {
        (
            self.identity(),
            std::sync::Arc::downgrade(&self.0) as std::sync::Weak<dyn Send + Sync>,
        )
    }
}
#[derive(Default)]
pub(crate) struct ImageFootprint {
    rows: Vec<TextureAccess>,
    index: HashMap<(u64, u32, u32, u32, [u32; 3], [u32; 3]), usize>,
}
impl ImageFootprint {
    pub fn take(&mut self) -> Vec<TextureAccess> {
        self.index.clear();
        std::mem::take(&mut self.rows)
    }

    pub fn finish(self) -> Vec<TextureAccess> {
        self.rows
    }
    pub fn add(&mut self, s: &Surface, r: TextureRegion, read: bool, write: bool, overwrite: bool) {
        let key = (
            s.identity(),
            r.level,
            r.layer,
            r.aspects.as_raw(),
            r.offset,
            r.extent,
        );
        if let Some(&idx) = self.index.get(&key) {
            let prev = &mut self.rows[idx];
            prev.read |= read && !prev.overwrite;
            prev.write |= write;
            prev.overwrite |= overwrite;
        } else {
            self.index.insert(key, self.rows.len());
            self.rows.push(TextureAccess {
                surface: s.clone(),
                region: r,
                read,
                write,
                overwrite,
            });
        }
    }
    pub fn view(
        &mut self,
        v: &TextureView,
        area: Option<vk::Rect2D>,
        layers: u32,
        aspects: vk::ImageAspectFlags,
        write: bool,
        overwrite: bool,
    ) {
        let info = v.info();
        let s = v.surface();
        let volume = s.0.info.kind == vk::ImageType::TYPE_3D;
        for level in info.levels.clone() {
            let mut extent = s.0.info.extent.map(|n| (n >> level).max(1));
            let mut offset = [0; 3];
            if let Some(a) = area {
                offset[0] = a.offset.x as u32;
                offset[1] = a.offset.y as u32;
                extent[0] = a.extent.width;
                extent[1] = a.extent.height;
            }
            let mut selected = info.layers.clone();
            selected.end = selected.end.min(selected.start.saturating_add(layers));
            if volume {
                if info.kind != vk::ImageViewType::TYPE_3D {
                    offset[2] = selected.start;
                    extent[2] = selected.len() as u32
                }
                selected = 0..1;
            }
            for layer in selected {
                for aspect in [
                    vk::ImageAspectFlags::COLOR,
                    vk::ImageAspectFlags::DEPTH,
                    vk::ImageAspectFlags::STENCIL,
                ] {
                    if aspects.contains(aspect) {
                        self.add(
                            s,
                            TextureRegion {
                                level,
                                layer,
                                offset,
                                extent,
                                aspects: aspect,
                            },
                            !overwrite,
                            write,
                            overwrite,
                        )
                    }
                }
            }
        }
    }
    fn copies(&mut self, s: &Surface, regions: &[vk::BufferImageCopy], write: bool) {
        for r in regions {
            let sub = r.image_subresource;
            let o = r.image_offset;
            let e = r.image_extent;
            for layer in sub.base_array_layer..sub.base_array_layer + sub.layer_count {
                self.add(
                    s,
                    TextureRegion {
                        level: sub.mip_level,
                        layer,
                        aspects: sub.aspect_mask,
                        offset: [o.x as u32, o.y as u32, o.z as u32],
                        extent: [e.width, e.height, e.depth],
                    },
                    !write,
                    write,
                    write,
                );
            }
        }
    }
    pub fn op(&mut self, op: &Op) {
        match op {
            Op::Scene(scene) => {
                scene.images(|s, region, write| self.add(s, region, !write, write, write))
            }
            Op::TileTransfer(t) => {
                for (r, overwrite) in t.regions() {
                    self.add(t.image(), r, !overwrite, t.to_image(), overwrite)
                }
            }
            Op::Astc(d) => {
                for r in d.regions() {
                    self.add(d.image(), r, false, true, true)
                }
            }
            Op::CopyImage(c) => {
                let r = c.region;
                let extent = [r.extent.width, r.extent.height, r.extent.depth];
                for (s, sub, o, w) in [
                    (&c.src, r.src_subresource, r.src_offset, false),
                    (&c.dst, r.dst_subresource, r.dst_offset, true),
                ] {
                    self.add(
                        s,
                        TextureRegion {
                            level: sub.mip_level,
                            layer: sub.base_array_layer,
                            aspects: sub.aspect_mask,
                            offset: [o.x as u32, o.y as u32, o.z as u32],
                            extent,
                        },
                        !w,
                        w,
                        w,
                    );
                }
            }
            Op::Launch(l) => l.footprint(self),
            Op::Clear(c) => c.footprint(self),
            Op::ClearTexture(c) => c.footprint(self),
            Op::Regions(r) => self.copies(&r.image, &r.regions, !r.read),
            Op::UploadImage(u) => self.copies(&u.target, &u.regions, true),
            Op::Image(c) => {
                let write = c.transfer != Transfer::Read;
                self.add(
                    &c.surface,
                    TextureRegion {
                        level: 0,
                        layer: 0,
                        aspects: vk::ImageAspectFlags::COLOR,
                        offset: [0; 3],
                        extent: c.surface.0.info.extent,
                    },
                    !write,
                    write,
                    write,
                );
            }
            _ => {}
        }
    }
}
