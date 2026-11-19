use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
mod gpu;
mod plan;
mod snapshot;
pub(super) mod workspace;
pub(in crate::native::replay) use gpu::GpuSourceData;

fn trace_feed(serial: u64, image: u64, mode: &str, input: u64, staged: u64, cpu: u64) {
    if platform::frame_trace::event_enabled("texture_feed") {
        platform::frame_trace::event(
            "texture_feed",
            format_args!(
                "serial={serial} image={image} route={mode} source_bytes={input} fed_bytes={staged} cpu_bytes={cpu} recording_only=true"
            ),
        );
    }
}

fn observed(astc: bool, linear: bool, converted: bool, size: u64) {
    static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    let n = COUNTS[0].fetch_add(1, Ordering::Relaxed) + 1;
    for (i, yes) in [astc, linear, converted, true].into_iter().enumerate() {
        COUNTS[i + 1].fetch_add(u64::from(yes), Ordering::Relaxed);
    }
    COUNTS[5].fetch_add(size, Ordering::Relaxed);
    if n.is_power_of_two() && n <= 65536 {
        let c: [u64; 6] = std::array::from_fn(|i| COUNTS[i].load(Ordering::Relaxed));
        eprintln!(
            "nvn: GPU texture upload subresources={} astc={} linear={} converted={} snapshots={} source_bytes={}",
            c[0], c[1], c[2], c[3], c[4], c[5]
        );
    }
}

impl Executor {
    pub(super) fn upload_texture_storage(
        &mut self,
        serial: u64,
        id: u64,
        desc: layout::TexDesc,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        bytes: std::sync::Arc<Vec<u8>>,
        provenance: Option<super::traffic::Content>,
    ) -> Result<(), Error> {
        let shadow = self.memory.images[&serial].shadow.clone();
        if self.memory.images[&serial].progress.pending() {
            return Err(Error::Unsupported(
                "source upload overtook image canonical completion".into(),
            ));
        }
        {
            let mut canonical = shadow.lock().map_err(|_| Error::Argument)?;
            if canonical.image_generation == self.memory.images[&serial].image_generation
                && canonical.same_capture(&bytes)
            {
                self.memory.cache.captures.upload(true);
                trace_feed(serial, id, "same-capture", geometry.size, 0, 0);
                return Ok(());
            }
        }
        self.memory.cache.captures.upload(false);
        if bytes.len() as u64 != geometry.size {
            return Err(Error::Argument);
        }
        let image_generation = self
            .memory
            .images
            .get_mut(&serial)
            .unwrap()
            .next_image_generation()?;
        if desc.samples > 1 {
            self.upload_multisample_storage(serial, id, desc, geometry, info, bytes)?;
            trace_feed(serial, id, "multisample", geometry.size, 0, 0);
            return Ok(());
        }
        // A proven all-zero whole source needs neither staging nor detiling:
        // issue an ordinary ordered native image clear.
        if self.clear_zero_texture(serial, desc, geometry, info, astc, &bytes)? {
            let native = self.memory.images.get_mut(&serial).unwrap();
            self.memory.cache.canonical_bytes -= native.canonical_bytes;
            native.canonical_bytes = bytes.len() as u64;
            self.memory.cache.canonical_bytes += native.canonical_bytes;
            shadow
                .lock()
                .map_err(|_| Error::Argument)?
                .replace(bytes, image_generation);
            trace_feed(serial, id, "zero-clear", geometry.size, 0, 0);
            return Ok(());
        }
        let result = (|| {
            let canonical = shadow.lock().map_err(|_| Error::Argument)?;
            let selected = self.select_snapshot_upload(
                serial,
                desc,
                geometry,
                extent,
                info,
                &bytes,
                &canonical,
                image_generation,
            )?;
            drop(canonical);
            let mut fed = 0;
            let mut cpu = 0;
            if !selected.parts.is_empty() {
                // Stage only the immutable source envelopes consumed below.
                // Re-reading live backing would lose this capture's queued
                // generation; mapped scratch overwrites would race older work.
                let (source, scratch) = self
                    .texture_upload_workspace((geometry.size + 3) & !3, selected.scratch_bytes)?;
                for range in &selected.ranges {
                    if self.texture_upload_source_unchanged(&bytes, range) {
                        self.remember_texture_upload_source(&bytes, range.clone());
                        continue;
                    }
                    let chunked = self.copy_immutable_source(
                        source,
                        range.start as u64,
                        &bytes,
                        range.start,
                        range.len(),
                    )?;
                    if !chunked {
                        self.gpu
                            .upload(source, range.start as u64, &bytes[range.clone()])
                            .map_err(Error::Renderer)?;
                    }
                    self.remember_texture_upload_source(&bytes, range.clone());
                    if let Some(recorded) = self.gpu.recorded() {
                        fed += range.len() as u64;
                        cpu += if chunked { 0 } else { range.len() as u64 };
                        crate::native::replay::image_receipt::recorded_feed(
                            serial,
                            range.len() as u64,
                            !chunked,
                        );
                        // Only a complete capture upload can pair with the
                        // whole-content readback provenance in traffic receipts.
                        let proof = (range.start == 0 && range.end == bytes.len())
                            .then_some(provenance)
                            .flatten();
                        super::traffic::uploaded(recorded, range.len() as u64, proof, !chunked);
                    }
                }
                for part in &selected.parts {
                    self.upload_texture_part(
                        serial,
                        id,
                        desc,
                        info,
                        astc,
                        GpuSourceData {
                            buffer: source,
                            offset: 0,
                            size: bytes.len() as u64,
                        },
                        scratch,
                        part,
                    )?;
                }
                for &size in &selected.texel_bytes {
                    observed(
                        astc,
                        desc.is_linear(),
                        info.expand_rgb
                            || info.depth && info.stencil
                            || info.conversion != layout::Conversion::None,
                        size,
                    );
                }
            }
            snapshot::report(bytes.len(), &selected);
            trace_feed(serial, id, "snapshot", geometry.size, fed, cpu);
            let native = self.memory.images.get_mut(&serial).unwrap();
            self.memory.cache.canonical_bytes -= native.canonical_bytes;
            native.canonical_bytes = bytes.len() as u64;
            self.memory.cache.canonical_bytes += native.canonical_bytes;
            shadow
                .lock()
                .map_err(|_| Error::Argument)?
                .replace(bytes, image_generation);
            Ok(())
        })();
        result
    }

    pub(in crate::native::replay::textures) fn clear_zero_texture(
        &mut self,
        serial: u64,
        desc: layout::TexDesc,
        geometry: layout::Layout,
        info: layout::FormatInfo,
        astc: bool,
        bytes: &[u8],
    ) -> Result<bool, Error> {
        if geometry.size < 32 * 1024 * 1024
            || astc
            || desc.target == 2
            || desc.samples > 1
            || info.expand_rgb
            || info.block.width != 1
            || info.block.height != 1
            || (!info.depth && !info.stencil && !(1..=123).contains(&info.format.as_raw()))
        {
            return Ok(false);
        }
        // Slice equality covers every byte, including padding and the tail;
        // unchanged blocks use the normal vectorized comparison implementation.
        const ZERO: [u8; 256] = [0; 256];
        if !bytes
            .chunks(ZERO.len())
            .all(|block| block == &ZERO[..block.len()])
        {
            return Ok(false);
        }
        let aspect = if info.depth || info.stencil {
            (if info.depth {
                v::ImageAspectFlags::DEPTH
            } else {
                v::ImageAspectFlags::empty()
            }) | (if info.stencil {
                v::ImageAspectFlags::STENCIL
            } else {
                v::ImageAspectFlags::empty()
            })
        } else {
            v::ImageAspectFlags::COLOR
        };
        let view = self.cached_texture_view(
            serial,
            g::TextureView {
                format: info.format,
                kind: shape(desc.target)?.1,
                aspect,
                base_level: 0,
                levels: desc.level_count(),
                base_layer: 0,
                layers: geometry.layers,
                components: v::ComponentMapping::default(),
                usage: if info.depth || info.stencil {
                    v::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                } else {
                    v::ImageUsageFlags::SAMPLED
                },
            },
        )?;
        if info.depth || info.stencil {
            self.gpu
                .clear_depth_stencil(view, info.depth.then_some(0.0), info.stencil.then_some(0))
        } else {
            self.gpu.clear_color(view, [0.0; 4])
        }
        .map_err(Error::Renderer)?;
        static CLEARS: AtomicU64 = AtomicU64::new(0);
        let n = CLEARS.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: whole-source zero GPU clears={n} latest_bytes={} format={:?}; exact canonical snapshot retained, full upload/detile staging avoided",
                bytes.len(),
                info.format
            );
        }
        Ok(true)
    }
}
