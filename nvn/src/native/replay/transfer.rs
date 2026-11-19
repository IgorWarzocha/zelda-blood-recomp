use super::{Error, Executor};
use crate::native::DeviceSession;
use crate::record::*;
mod clear;
mod image_copy;
mod resident;

impl Executor {
    pub(super) fn transfer_command(
        &mut self,
        runtime: &DeviceSession,
        body: &Body,
    ) -> Result<(), Error> {
        let scene_graph = self.snapshot_scene_transfer(runtime, body);
        self.transfer_command_inner(runtime, body)?;
        self.trace_scene_operation(scene_graph);
        Ok(())
    }

    fn transfer_command_inner(
        &mut self,
        runtime: &DeviceSession,
        body: &Body,
    ) -> Result<(), Error> {
        match body {
            Body::CopyStride(stride) => {
                *self
                    .active
                    .copy_strides
                    .get_mut(stride.image as usize)
                    .ok_or(Error::Argument)? =
                    u64::try_from(stride.stride).map_err(|_| Error::Argument)?;
            }
            Body::CopyB2T(copy) => {
                transfer_flags(copy.flags)?;
                if self.resident_texture_buffer_copy(
                    runtime,
                    copy.texture,
                    copy.view,
                    copy.region,
                    copy.source.value(),
                    true,
                )? {
                    self.trace_buffer_texture_producer(copy.texture.value(), true);
                    return Ok(());
                }
                self.transfer_texture_cpu_write_boundary(runtime, copy.texture.value())?;
                runtime.pending_texture_write(copy.texture.value())?;
                self.materialize_transfer_texture(runtime, copy.texture.value())?;
                self.materialize_transfer_buffer(
                    runtime,
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.source.value(),
                )?;
                runtime.copy_texture_buffer(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    super::super::texture_region::Buffer::Gpu(copy.source.value()),
                    self.active.copy_strides[0],
                    self.active.copy_strides[1],
                    true,
                )?;
                self.trace_buffer_texture_producer(copy.texture.value(), false);
            }
            Body::CopyT2B(copy) => {
                transfer_flags(copy.flags)?;
                if self.resident_texture_buffer_copy(
                    runtime,
                    copy.texture,
                    copy.view,
                    copy.region,
                    copy.destination.value(),
                    false,
                )? {
                    return Ok(());
                }
                for (address, size) in runtime.texture_copy_buffer_ranges(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.destination.value(),
                    self.active.copy_strides[0],
                    self.active.copy_strides[1],
                )? {
                    self.buffer_cpu_write_address(runtime, address, size)?;
                    runtime.pending_gpu_spans(&runtime.gpu_spans(address, size)?)?;
                }
                self.materialize_transfer_texture(runtime, copy.texture.value())?;
                self.materialize_transfer_buffer(
                    runtime,
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.destination.value(),
                )?;
                runtime.copy_texture_buffer(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    super::super::texture_region::Buffer::Gpu(copy.destination.value()),
                    self.active.copy_strides[0],
                    self.active.copy_strides[1],
                    false,
                )?;
            }
            Body::CopyT2T(copy) => {
                runtime.pending_texture_write(copy.dst.value())?;
                let src = runtime
                    .shared
                    .textures
                    .get(&copy.src.value())
                    .ok_or(Error::Object(copy.src.value()))?;
                let dst = runtime
                    .shared
                    .textures
                    .get(&copy.dst.value())
                    .ok_or(Error::Object(copy.dst.value()))?;
                if copy.flags & !2 != 0
                    || src.desc.format != dst.desc.format
                    || copy.src_region.width != copy.dst_region.width
                    || copy.src_region.height != copy.dst_region.height
                    || copy.src_region.depth != copy.dst_region.depth
                {
                    self.blit_texture_region(runtime, copy)?;
                } else {
                    if self.resident_texture_copy(runtime, copy)? {
                        return Ok(());
                    }
                    self.transfer_texture_cpu_write_boundary(runtime, copy.dst.value())?;
                    self.begin_source_observation(runtime);
                    self.materialize_transfer_texture(runtime, copy.src.value())?;
                    self.materialize_transfer_texture(runtime, copy.dst.value())?;
                    let region = runtime.texture_region(
                        copy.src.value(),
                        copy.src_view,
                        copy.src_region,
                        None,
                    )?;
                    runtime.texture_region(
                        copy.dst.value(),
                        copy.dst_view,
                        copy.dst_region,
                        Some(&region.bytes),
                    )?;
                }
            }
            Body::ClearTex(clear) => {
                self.clear_texture_region(runtime, clear)?;
            }
            _ => return Err(Error::Argument),
        }
        Ok(())
    }

    fn materialize_transfer_texture(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<(), Error> {
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let size = texture.layout.size;
        // texture_region reads/preserves the entire tiled allocation even for
        // a partial texel operation. Include aliases of those actual bytes,
        // but never unrelated images or neighbours sharing a mapping page.
        self.materialize_texture_address(runtime, texture.storage, size)
    }

    fn trace_buffer_texture_producer(&self, serial: u64, resident: bool) {
        if platform::frame_trace::event_enabled("texture_produce") {
            platform::frame_trace::event(
                "texture_produce",
                format_args!(
                    "command={:?} serial={serial} route=buffer-to-texture resident={resident}",
                    self.command_cursor
                ),
            );
        }
    }

    fn transfer_texture_cpu_write_boundary(
        &self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<(), Error> {
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let size = texture.layout.size;
        self.buffer_cpu_write_address(runtime, texture.storage, size)
    }

    fn materialize_transfer_buffer(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        view: Option<TextureView>,
        region: CopyRegion,
        address: u64,
    ) -> Result<(), Error> {
        for (address, size) in runtime.texture_copy_buffer_ranges(
            serial,
            view,
            region,
            address,
            self.active.copy_strides[0],
            self.active.copy_strides[1],
        )? {
            // Source reads need newest bytes; destination partial writes need
            // the old owner's untouched bytes canonical before mutation.
            self.materialize_texture_address(runtime, address, size)?;
        }
        Ok(())
    }
}

fn transfer_flags(flags: i32) -> Result<(), Error> {
    // ENGINE_2D changes scheduling, not the copied bytes in a serial executor.
    if flags & !2 != 0 {
        return Err(Error::Unsupported(format!("texture copy flags {flags:#x}")));
    }
    Ok(())
}
