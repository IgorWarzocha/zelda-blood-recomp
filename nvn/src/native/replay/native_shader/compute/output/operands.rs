//! Immutable copies of explicitly selected inputs from this Prepared operation.
use super::*;
use crate::native::DeviceSession;
use crate::native::frame_dump::compute::{OperandFile, OperandSelection};

struct File {
    suffix: String,
    description: String,
    bytes: u64,
}

impl File {
    fn copy(self, bytes: Vec<u8>) -> Result<OperandFile, Error> {
        if self.bytes != bytes.len() as u64 {
            return Err(Error::FrameDump("compute input ticket size changed".into()));
        }
        Ok(OperandFile {
            suffix: self.suffix,
            description: self.description,
            bytes,
        })
    }
}

pub(super) struct RecordedInputs {
    images: Option<RecordedTextureReadback>,
    image_files: Vec<File>,
    banks: Option<vk::RecordedBufferReadback>,
    bank_files: Vec<File>,
}

impl RecordedInputs {
    pub(super) fn read(
        self,
        batch: vk::SubmittedBatch,
        completed: &vk::Completed,
    ) -> Result<Vec<OperandFile>, Error> {
        let mut files = Vec::new();
        if let Some(recorded) = self.images {
            let ticket = batch.bind_readback(recorded).map_err(Error::Renderer)?;
            let planes = ticket.read(completed).map_err(Error::Renderer)?;
            if planes.len() != self.image_files.len() {
                return Err(Error::FrameDump("compute input image count changed".into()));
            }
            for (file, plane) in self.image_files.into_iter().zip(planes) {
                files.push(file.copy(plane)?);
            }
        }
        if let Some(recorded) = self.banks {
            let ticket = batch
                .bind_buffer_readback(recorded)
                .map_err(Error::Renderer)?;
            ticket
                .with_ranges(completed, |ranges| {
                    if ranges.len() != self.bank_files.len() {
                        return Err(Error::FrameDump("compute input bank count changed".into()));
                    }
                    for (file, range) in self.bank_files.into_iter().zip(ranges) {
                        files.push(file.copy(range.to_vec())?);
                    }
                    Ok(())
                })
                .map_err(Error::Renderer)??;
        }
        Ok(files)
    }
}

impl Executor {
    pub(super) fn record_compute_operands(
        &mut self,
        runtime: &DeviceSession,
        shader: &Prepared,
        selection: &OperandSelection,
        mut bytes: u64,
    ) -> Result<RecordedInputs, Error> {
        let mut image_requests = Vec::new();
        let mut image_files = Vec::new();
        for slot in &selection.images {
            let binding = slot.binding;
            let element = slot.element;
            let view = shader
                .images
                .iter()
                .find(|entry| entry.binding == binding && entry.element == element)
                .and_then(|entry| entry.view)
                .filter(|_| {
                    shader.declarations.iter().any(|decl| {
                        decl.binding == binding
                            && matches!(
                                decl.kind,
                                v::DescriptorType::SAMPLED_IMAGE
                                    | v::DescriptorType::COMBINED_IMAGE_SAMPLER
                            )
                    })
                })
                .ok_or_else(|| Error::FrameDump(format!("compute input {slot:?} not admitted")))?;
            let identity = self.capture_view_identity(runtime, view).ok_or_else(|| {
                Error::FrameDump(format!(
                    "compute input {slot:?} has no native view identity"
                ))
            })?;
            let plane = slot.plane(&identity)?;
            bytes = bytes.checked_add(plane.bytes).ok_or(Error::Argument)?;
            if bytes > input::RAW_BUDGET {
                return Err(Error::FrameDump(
                    "compute input/output image byte budget exceeded".into(),
                ));
            }
            let image = identity.image;
            let generation = identity.write_generation.ok_or_else(|| {
                Error::FrameDump(format!(
                    "compute input {slot:?} has no immutable generation"
                ))
            })?;
            let backing = compute_capture_backing(runtime, &identity)?;
            let handle = shader.diagnostic_image_handle(binding, element);
            image_requests.push(TextureReadback {
                image,
                level: plane.level,
                layer: plane.layer,
                aspect: v::ImageAspectFlags::COLOR,
            });
            image_files.push(File {
                suffix: format!(
                    ".pre-b{binding}-e{element}-mip-{}-layer-{}.native-format-{}.raw",
                    plane.level,
                    plane.layer,
                    identity.native_format.as_raw(),
                ),
                description: format!(
                    "binding={binding} element={element} handle={handle:?} view={view} texture_serial={} image={image} pre_generation={generation} guest_storage={:#x} native_view={:?} plane={plane:?} allocation_backing={backing:x?}",
                    identity.serial, identity.storage, identity.native_view,
                ),
                bytes: plane.bytes,
            });
        }
        let mut bank_requests = Vec::new();
        let mut bank_files = Vec::new();
        for &(bank, bytes) in &selection.banks {
            if !shader
                .artifact
                .interface
                .constants
                .iter()
                .any(|usage| usage.bank == bank)
            {
                return Err(Error::FrameDump(format!(
                    "compute input C{bank} not reflected"
                )));
            }
            let (request, guest) = shader.diagnostic_constants.exact_prefix(bank, bytes)?;
            bank_requests.push(request);
            bank_files.push(File {
                suffix: format!(".pre-cbuf{bank}.bin"),
                description: format!(
                    "constant_bank={bank} prepared_source={request:?} guest_base={guest:x?}"
                ),
                bytes,
            });
        }
        let images = (!image_requests.is_empty())
            .then(|| self.gpu.record_texture_readbacks(&image_requests))
            .transpose()
            .map_err(Error::Renderer)?;
        let banks = (!bank_requests.is_empty())
            .then(|| self.gpu.record_buffer_readbacks(&bank_requests))
            .transpose()
            .map_err(Error::Renderer)?;
        if let Some(ticket) = &images {
            for file in &mut image_files {
                use std::fmt::Write as _;
                let _ = write!(file.description, " copy_recorded={:?}", ticket.recorded());
            }
        }
        if let Some(ticket) = &banks {
            for file in &mut bank_files {
                use std::fmt::Write as _;
                let _ = write!(file.description, " copy_recorded={:?}", ticket.recorded());
            }
        }
        Ok(RecordedInputs {
            images,
            image_files,
            banks,
            bank_files,
        })
    }
}
