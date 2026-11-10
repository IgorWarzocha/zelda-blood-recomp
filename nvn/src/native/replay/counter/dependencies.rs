//! Cut before aliases consume or overwrite an unpublished canonical report.
use super::{Body, Error, Executor, Runtime};

impl Executor {
    pub(in crate::native::replay) fn counter_command_boundary(
        &mut self,
        runtime: &Runtime,
        body: &Body,
    ) -> Result<(), Error> {
        // Canonical transfers preflight their complete source/destination
        // before any row or subresource can be modified. Draw/dispatch use
        // the same dependency check at actual descriptor/root resolution,
        // still before their one semantic GPU command is recorded.
        match body {
            Body::ReportCounter(report) => {
                self.counter_destination_boundary(runtime, report.address.value())?
            }
            Body::CopyB2B(copy) => {
                runtime.counter_address_dependency(copy.src.value(), copy.size)?;
                runtime.counter_address_dependency(copy.dst.value(), copy.size)?;
            }
            Body::ClearBuf(clear) => {
                runtime.counter_address_dependency(clear.address.value(), clear.size)?
            }
            Body::UpdateUb(update) => {
                runtime.counter_address_dependency(update.dst.value(), update.data.len() as u64)?
            }
            Body::CopyB2T(copy) => {
                self.counter_texture_dependency(runtime, copy.texture.value())?;
                for (address, size) in runtime.texture_copy_buffer_ranges(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.source.value(),
                    self.copy_strides[0],
                    self.copy_strides[1],
                )? {
                    runtime.counter_address_dependency(address, size)?;
                }
            }
            Body::CopyT2B(copy) => {
                self.counter_texture_dependency(runtime, copy.texture.value())?;
                for (address, size) in runtime.texture_copy_buffer_ranges(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.destination.value(),
                    self.copy_strides[0],
                    self.copy_strides[1],
                )? {
                    runtime.counter_address_dependency(address, size)?;
                }
            }
            Body::CopyT2T(copy) => {
                self.counter_texture_dependency(runtime, copy.src.value())?;
                self.counter_texture_dependency(runtime, copy.dst.value())?;
            }
            Body::ClearTex(clear) => {
                self.counter_texture_dependency(runtime, clear.texture.value())?
            }
            _ => {}
        }
        Ok(())
    }

    fn counter_texture_dependency(&self, runtime: &Runtime, serial: u64) -> Result<(), Error> {
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let size = crate::native::texture_layout::layout(&texture.desc)
            .map_err(|error| {
                Error::Unsupported(format!("counter texture dependency layout: {error:?}"))
            })?
            .size;
        runtime.counter_address_dependency(texture.storage, size)
    }
}
