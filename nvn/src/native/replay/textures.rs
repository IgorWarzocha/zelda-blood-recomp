mod allocation;
mod attachment;
mod cache;
mod coverage;
pub(in crate::native) use attachment::attachment_write;
pub(super) use cache::TextureCache;
mod description;
mod multisample;
mod observations;
use description::{components, shape, texture_error};
mod readback;
pub(in crate::native) use readback::{ImageWriteback, RecordedImageWriteback};
pub(super) mod resident;
pub(super) use resident::{ClearPreparation, observe_command_clear};
mod source;
mod source_visibility;
pub(in crate::native) mod traffic;
mod upload;
mod view;
use super::{Error, Executor, Runtime};
use crate::native::texture_layout as layout;
use crate::record::{AttachedTexture, TextureView};
use std::collections::HashMap;
use vk::graphics::{self as g, api as v};

pub(super) struct Texture {
    pub(super) id: u64,
    pub(super) native_format: v::Format,
    pub(super) allocation_bytes: u64,
    pub(super) canonical_bytes: u64,
    pub(super) used_at: u64,
    shadow: std::sync::Arc<std::sync::Mutex<readback::Canonical>>,
    progress: std::sync::Arc<readback::CanonicalProgress>,
    coverage: HashMap<(u32, u32, u32, u32), std::sync::Arc<[std::ops::Range<usize>]>>,
    full_coverage: Option<std::sync::Arc<[std::ops::Range<usize>]>>,
    pub(super) views: HashMap<view::Key, view::View>,
    pub(super) recorded_writer: Option<std::sync::Arc<crate::native::provenance::ImageProducer>>,
    resident: Option<resident::Resident>,
    source: Option<source::Proof>,
    gpu_source: Option<source::gpu::Proof>,
    image_generation: u64,
}

impl Texture {
    pub(super) fn generation(&self) -> u64 {
        self.image_generation
    }

    fn next_image_generation(&mut self) -> Result<u64, Error> {
        self.gpu_source = None;
        self.image_generation = self
            .image_generation
            .checked_add(1)
            .ok_or(Error::Argument)?;
        Ok(self.image_generation)
    }
}

impl Executor {
    pub(super) fn texture_view(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
        storage: bool,
    ) -> Result<(u64, v::Format, v::Extent3D), Error> {
        self.resolve_texture_view(runtime, attached, storage, false)
    }

    /// Storage selects the view type. Only source-proven writers acquire CPU
    /// reservations, guards and a canonical conflict baseline.
    pub(super) fn native_texture_view(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
        storage: bool,
        write: bool,
    ) -> Result<(u64, v::Format, v::Extent3D), Error> {
        self.resolve_texture_view_inner(runtime, attached, storage, false, false, write)
    }

    pub(super) fn resolve_texture_view(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
        storage: bool,
        attachment: bool,
    ) -> Result<(u64, v::Format, v::Extent3D), Error> {
        self.resolve_texture_view_inner(
            runtime,
            attached,
            storage,
            attachment,
            false,
            storage || attachment,
        )
    }

    pub(in crate::native::replay) fn clear_texture_view(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
    ) -> Result<(u64, v::Format, v::Extent3D), Error> {
        self.resolve_texture_view_inner(runtime, attached, false, true, true, true)
    }

    fn resolve_texture_view_inner(
        &mut self,
        runtime: &Runtime,
        mut attached: AttachedTexture,
        storage: bool,
        attachment: bool,
        overwrite: bool,
        write: bool,
    ) -> Result<(u64, v::Format, v::Extent3D), Error> {
        let guest_serial = attached.serial.value();
        let probe = self.probe_attachment_alias(runtime, attached, attachment && !overwrite);
        let mut source_reusable = false;
        if !overwrite
            && (!attachment || self.operation_textures.owner(guest_serial) != guest_serial)
        {
            let (owner, reusable) = self.texture_owner_admission(runtime, guest_serial)?;
            source_reusable = reusable;
            if let Some(owner) = owner {
                self.activate_shared_texture_owner(runtime, guest_serial, owner)?;
                self.protect_texture_view(guest_serial);
                attached.serial = crate::record::TextureSerial::new(owner);
            }
        }
        // View resolution is a pre-operation boundary for attachments, typed
        // resources and native image transfers. Never extend this scope over
        // the draw/copy/clear itself or its post-operation writeback hooks.
        let previous = std::mem::replace(&mut self.preparing_image_consumer, true);
        let result = self.resolve_texture_view_prepared(
            runtime,
            attached,
            storage,
            attachment,
            overwrite,
            write,
            source_reusable,
        );
        self.preparing_image_consumer = previous;
        self.observe_attachment_alias(probe, &result);
        self.observe_view_admitted(
            runtime,
            (guest_serial, attached.serial.value()),
            (storage, attachment, overwrite, write),
            &result,
        );
        result
    }

    fn resolve_texture_view_prepared(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
        storage: bool,
        attachment: bool,
        overwrite: bool,
        write: bool,
        source_reusable: bool,
    ) -> Result<(u64, v::Format, v::Extent3D), Error> {
        let mut timing = super::phase_profile::Span::begin("texture-view", "description");
        let serial = attached.serial.value();
        self.texture_cache.clock = self
            .texture_cache
            .clock
            .checked_add(1)
            .ok_or(Error::Argument)?;
        let used_at = self.texture_cache.clock;
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let desc = texture.desc;
        if desc.target == 10 {
            return Err(Error::Unsupported(
                "buffer texture requires native texel view".into(),
            ));
        }
        let info = layout::format_info(desc.format).map_err(texture_error)?;
        let astc = (0x79..=0x94).contains(&desc.format);
        let backend_format = if astc {
            if desc.format >= 0x87 {
                v::Format::R8G8B8A8_SRGB
            } else {
                v::Format::R8G8B8A8_UNORM
            }
        } else {
            info.format
        };
        let geometry = layout::layout(&desc).map_err(texture_error)?;
        if write {
            for span in runtime.gpu_spans(texture.storage, geometry.size)? {
                runtime.arm_native_gpu_span(span)?;
            }
        }
        timing.resource(serial, geometry.size);
        let (kind, view_kind) = shape(desc.target)?;
        let extent = v::Extent3D {
            width: desc.width,
            height: if matches!(desc.target, 0 | 3) {
                1
            } else {
                desc.height
            },
            depth: if desc.target == 2 {
                desc.depth.max(1)
            } else {
                1
            },
        };
        let aspect = if info.depth && info.stencil && !attachment {
            match attached
                .view
                .filter(|view| view.set_depth_stencil_mode)
                .map_or(0, |view| view.depth_stencil_mode)
            {
                0 => v::ImageAspectFlags::DEPTH,
                1 => v::ImageAspectFlags::STENCIL,
                _ => return Err(Error::Argument),
            }
        } else if info.depth {
            v::ImageAspectFlags::DEPTH
                | if info.stencil {
                    v::ImageAspectFlags::STENCIL
                } else {
                    v::ImageAspectFlags::empty()
                }
        } else if info.stencil {
            v::ImageAspectFlags::STENCIL
        } else {
            v::ImageAspectFlags::COLOR
        };
        let compressed = info.block.width != 1 || info.block.height != 1;
        let mut usage = v::ImageUsageFlags::SAMPLED
            | v::ImageUsageFlags::TRANSFER_SRC
            | v::ImageUsageFlags::TRANSFER_DST;
        if info.depth || info.stencil {
            usage |= v::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT;
        } else if !compressed {
            usage |= v::ImageUsageFlags::COLOR_ATTACHMENT | v::ImageUsageFlags::STORAGE;
        } else if !astc && info.block.width == 4 && info.block.height == 4 {
            // NVN's BC encoders render integer texels containing the compressed
            // block bits, not decoded pixels. Keep one canonical native image.
            usage |= v::ImageUsageFlags::COLOR_ATTACHMENT;
        }
        timing.advance("source-reuse-validation");
        let reuse = !write
            && !overwrite
            && (source_reusable || self.reuse_sampled_source(runtime, serial, geometry.size)?);
        if !reuse {
            let baseline_needed = !overwrite
                && write
                && self
                    .textures
                    .get(&serial)
                    .is_some_and(|t| t.canonical_bytes == 0);
            if baseline_needed {
                // A read-only upload snapshot may have been reclaimed under RAM
                // pressure. Observe native CPU stores afresh before a writer can
                // treat current canonical bytes as its conflict baseline.
                self.begin_source_observation(runtime);
            }
            timing.advance("alias-residency");
            if !overwrite {
                self.prepare_texture_residency(runtime, serial, geometry.size)?;
            }
            timing.advance("cpu-owner-refresh");
            if !overwrite {
                self.refresh_mapped_owner(runtime, serial)?;
            }
            let resident_dirty = overwrite
                || self
                    .textures
                    .get(&serial)
                    .is_some_and(|t| t.resident.as_ref().is_some_and(|r| !r.dirty.is_empty()));
            if baseline_needed && resident_dirty {
                return Err(Error::Unsupported(
                    "dirty native image has no canonical conflict baseline".into(),
                ));
            }
            // Allocate before choosing CPU or native-buffer source; both paths
            // use the same image and immutable conversion plan.
            timing.advance("buffer-owner-import");
            self.ensure_texture_allocation(
                runtime,
                serial,
                desc,
                geometry,
                extent,
                backend_format,
                kind,
                view_kind,
                usage,
                compressed,
                astc,
                info,
                used_at,
            )?;
            let gpu_imported = !resident_dirty
                && !overwrite
                && self
                    .import_buffer_texture(runtime, serial, geometry, extent, info, astc, write)?;
            let resident_dirty = resident_dirty || gpu_imported;
            if !resident_dirty {
                timing.advance("buffer-materialization");
                self.materialize_buffer_address(runtime, texture.storage, geometry.size)?;
            }
            timing.advance("source-proof");
            let mut source = if resident_dirty {
                source::Prepared::default()
            } else {
                self.prepare_texture_source(runtime, serial, geometry.size)?
            };
            timing.advance("canonical-read");
            let bytes = if resident_dirty || source.reuse {
                None
            } else {
                Some(source.bytes.take().ok_or(Error::Argument)?)
            };
            let id = self.textures[&serial].id;
            timing.advance("source-upload");
            if let Some(bytes) = bytes {
                self.upload_texture_storage(
                    serial,
                    id,
                    desc,
                    geometry,
                    extent,
                    info,
                    astc,
                    bytes,
                    source.proof.as_ref().and_then(source::Proof::traffic_key),
                )?;
            }
            if !overwrite && write && self.textures[&serial].canonical_bytes == 0 {
                let bytes = self
                    .capture_texture_source(
                        runtime,
                        texture.storage,
                        geometry.size,
                        Default::default(),
                    )?
                    .bytes;
                if let Some(stamp) = source.proof.as_ref().and_then(|proof| proof.stamp.as_ref()) {
                    // Reusing a GPU image does not permit a fresh CPU baseline to
                    // acknowledge stores that raced the snapshot read. A new
                    // observation, not cached page coverage, validates the source.
                    if !runtime
                        .memory
                        .lock()
                        .map_err(|_| Error::Argument)?
                        .cpu_write_unchanged(stamp)
                        .map_err(|_| Error::Argument)?
                    {
                        return Err(Error::ConcurrentWrite {
                            address: texture.storage,
                            size: bytes.len(),
                        }
                        .context(format!(
                            "texture writer baseline recapture changed serial={serial}"
                        )));
                    }
                }
                let native = self.textures.get_mut(&serial).unwrap();
                native.canonical_bytes = bytes.len() as u64;
                self.texture_cache.canonical_bytes += native.canonical_bytes;
                native
                    .shadow
                    .lock()
                    .map_err(|_| Error::Argument)?
                    .replace(bytes, native.image_generation);
            }
            // Retain only the proof captured before a successful source upload (or
            // the unchanged proof that justified reusing that exact image).
            if !overwrite {
                self.textures.get_mut(&serial).unwrap().source = source.proof;
                if let Some(backing) = self.textures[&serial].source_backing() {
                    self.texture_cache.source_backings.insert(serial, backing);
                } else {
                    self.texture_cache.source_backings.remove(&serial);
                }
            }
            timing.advance("stage-residency");
            if !overwrite && write {
                self.stage_texture_residency(runtime, serial, geometry.size)?;
            }
        }
        self.touch_texture(serial, used_at);
        timing.advance("view-resolution");
        let view = attached.view;
        let format = if view.is_some_and(|view| view.set_format) {
            let format = u32::from(view.unwrap().format);
            if astc {
                if format != desc.format {
                    return Err(Error::Unsupported("ASTC reinterpretation view".into()));
                }
                backend_format
            } else {
                layout::format_info(format).map_err(texture_error)?.format
            }
        } else {
            backend_format
        };
        let view_info = layout::format_info(
            view.filter(|v| v.set_format)
                .map_or(desc.format, |v| u32::from(v.format)),
        )
        .map_err(texture_error)?;
        let block_view =
            compressed && !astc && view_info.block.width == 1 && view_info.block.height == 1;
        if block_view && view_info.block.bytes != info.block.bytes {
            return Err(Error::Unsupported(
                "compressed view must have one texel per equal-sized block".into(),
            ));
        }
        let view::Subresources {
            base_level,
            levels,
            base_layer,
            layers,
        } = view::subresources(view, desc, geometry.layers, storage, attachment)?;
        let mut view_kind = match view.filter(|view| view.set_target) {
            Some(view) => shape(u32::from(view.target))?.1,
            None => view_kind,
        };
        // NVN attachment min_layer selects Z in a 3D texture's selected mip.
        // The canonical image remains 3D for upload, sampling and readback.
        if attachment && kind == v::ImageType::TYPE_3D {
            if levels != 1 || layers != 1 || aspect != v::ImageAspectFlags::COLOR {
                return Err(Error::Unsupported(
                    "3D attachment requires one color Z slice at one mip".into(),
                ));
            }
            view_kind = v::ImageViewType::TYPE_2D;
        }
        // Rendering/copying cube faces addresses layers, not sampled cubes.
        if attachment
            && matches!(
                view_kind,
                v::ImageViewType::CUBE | v::ImageViewType::CUBE_ARRAY
            )
        {
            view_kind = if layers == 1 {
                v::ImageViewType::TYPE_2D
            } else {
                v::ImageViewType::TYPE_2D_ARRAY
            };
        }
        let swizzle = if attachment || storage {
            v::ComponentMapping::default()
        } else {
            components(view_info, texture.swizzle, view)?
        };
        let usage = if storage {
            v::ImageUsageFlags::STORAGE
        } else if attachment {
            if info.depth || info.stencil {
                v::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
            } else {
                v::ImageUsageFlags::COLOR_ATTACHMENT
            }
        } else {
            v::ImageUsageFlags::SAMPLED
        };
        if storage && (compressed || info.depth || info.stencil) {
            return Err(Error::Unsupported("storage view format".into()));
        }
        let view_id = self.cached_texture_view(
            serial,
            g::TextureView {
                format,
                kind: view_kind,
                aspect,
                base_level,
                levels,
                base_layer,
                layers,
                components: swizzle,
                usage,
            },
        )?;
        self.protect_texture_view(serial);
        self.trim_texture_cache(runtime)?;
        Ok((
            view_id,
            format,
            v::Extent3D {
                width: (extent.width >> base_level).max(1).div_ceil(if block_view {
                    info.block.width
                } else {
                    1
                }),
                height: (extent.height >> base_level)
                    .max(1)
                    .div_ceil(if block_view { info.block.height } else { 1 }),
                depth: (extent.depth >> base_level).max(1),
            },
        ))
    }
}
