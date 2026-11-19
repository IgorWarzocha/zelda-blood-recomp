//! Native allocation creation and immutable format compatibility.
use super::*;
use crate::native::DeviceSession;
impl Executor {
    pub(super) fn ensure_texture_allocation(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        definition: &std::sync::Arc<crate::native::texture::Texture>,
        geometry: layout::Layout,
        extent: v::Extent3D,
        backend_format: v::Format,
        kind: v::ImageType,
        view_kind: v::ImageViewType,
        usage: v::ImageUsageFlags,
        compressed: bool,
        astc: bool,
        info: layout::FormatInfo,
        used_at: u64,
    ) -> Result<(), Error> {
        if !self.textures.contains_key(&serial) {
            // An earlier alias handoff may have retired an existing target.
            // Batch/protect the remaining sources before its replacement too.
            self.materialize_deferred_image_sources(runtime)?;
            let desc = definition.desc;
            let id = self.id()?;
            // Registered NVN views can reinterpret the same texel bits (e.g.
            // RGBA8 attachment storage later used as an R32_UINT compute image).
            // The immutable Vulkan list must permit the entire native class,
            // not only the formats encountered when the allocation first appears.
            let mut formats = g::compatible_texture_view_formats(backend_format);
            if compressed && !astc && info.block.width == 4 && info.block.height == 4 {
                formats.push(match info.block.bytes {
                    8 => v::Format::R16G16B16A16_UINT,
                    16 => v::Format::R32G32B32A32_UINT,
                    _ => return Err(Error::Unsupported("compressed block byte size".into())),
                });
            }
            let prepared = self
                .gpu
                .prepare_texture_samples(
                    &g::TextureSpec {
                        format: backend_format,
                        extent,
                        levels: desc.level_count(),
                        layers: geometry.layers,
                        kind,
                        view_kind,
                        usage,
                        view_formats: &formats,
                    },
                    desc.samples.max(1),
                )
                .map_err(Error::Renderer)?;
            // Query exact native requirements and completed-pool reuse before
            // spending device memory or staging this image's source bytes.
            self.trim_texture_cache_projected(
                runtime,
                prepared.allocation_bytes(),
                prepared.new_allocation_bytes(),
            )?;
            self.gpu
                .create_texture_prepared(id, prepared)
                .map_err(Error::Renderer)?;
            let allocation_bytes = self
                .gpu
                .texture_allocation_bytes(id)
                .map_err(Error::Renderer)?;
            use std::sync::atomic::{AtomicU64, Ordering};
            static IMAGES: AtomicU64 = AtomicU64::new(0);
            static BYTES: AtomicU64 = AtomicU64::new(0);
            static ASTC_IMAGES: AtomicU64 = AtomicU64::new(0);
            static ASTC_BYTES: AtomicU64 = AtomicU64::new(0);
            let count = IMAGES.fetch_add(1, Ordering::Relaxed) + 1;
            let bytes = BYTES.fetch_add(allocation_bytes, Ordering::Relaxed) + allocation_bytes;
            if astc {
                ASTC_IMAGES.fetch_add(1, Ordering::Relaxed);
                ASTC_BYTES.fetch_add(allocation_bytes, Ordering::Relaxed);
            }
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: image allocations count={count} bytes={bytes} astc_count={} astc_decoded_bytes={} latest_serial={serial} latest_bytes={allocation_bytes}; cumulative physical allocation sizes, not live residency",
                    ASTC_IMAGES.load(Ordering::Relaxed),
                    ASTC_BYTES.load(Ordering::Relaxed)
                );
            }
            self.texture_cache.gpu_bytes += allocation_bytes;
            self.textures.insert(
                serial,
                Texture {
                    definition: definition.clone(),
                    id,
                    native_format: backend_format,
                    allocation_bytes,
                    canonical_bytes: 0,
                    shadow: Default::default(),
                    progress: Default::default(),
                    coverage: Default::default(),
                    full_coverage: None,
                    views: HashMap::new(),
                    recorded_writer: None,
                    resident: None,
                    source: None,
                    gpu_source: None,
                    image_generation: 0,
                },
            );
            self.texture_cache
                .inactive
                .track(serial, used_at, allocation_bytes);
            // A source prerequisite can suspend after the native allocation
            // but before its first completed view. Keep that owner pinned.
            self.protect_texture(serial);
        }
        Ok(())
    }
}
