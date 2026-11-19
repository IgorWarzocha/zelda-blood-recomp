//! Record diagnostic copies without changing the selected operation's ownership.
use super::*;
use crate::native::DeviceSession;
use crate::native::{
    frame_dump::{compute::Output, input},
    provenance::ImageIdentity,
    virtual_pool::Span,
};
use vk::graphics::{RecordedTextureReadback, TextureReadback, api as v};
mod operands;

pub(super) struct Selection {
    source: [u8; 32],
    description: String,
    before: Option<vk::Recorded>,
    outputs: Vec<Output>,
    operands: Option<operands::RecordedInputs>,
}

pub(super) struct Recorded {
    selection: Selection,
    dispatch: vk::Recorded,
    copies: RecordedTextureReadback,
}

impl Executor {
    pub(super) fn prepare_compute_output(
        &mut self,
        runtime: &DeviceSession,
        shader: &Prepared,
        pipeline: u64,
        groups: [u32; 3],
        indirect: Option<g::IndirectBuffer>,
    ) -> Result<Option<Selection>, Error> {
        let Some(dump) = &runtime.frame_dump else {
            return Ok(None);
        };
        let elements = dump.compute_output_elements(shader.identity);
        if elements.is_empty() || (indirect.is_none() && groups.contains(&0)) {
            return Ok(None);
        }
        // An arm marker can appear after preparation began. The next attempt
        // must own the physical bank observations rather than reconstruct them.
        if dump.compute_operands().is_some_and(|inputs| {
            !inputs.banks.is_empty() && !shader.diagnostic_constants.capturing()
        }) {
            return Ok(None);
        }
        let mut outputs: Vec<Output> = Vec::with_capacity(elements.len());
        let mut bytes = 0u64;
        for &slot in elements {
            let Some(binding) = shader.images.iter().find(|binding| {
                binding.binding == slot.binding
                    && binding.element == slot.element
                    && binding.storage_write == Some(true)
            }) else {
                return Ok(None);
            };
            if !shader.declarations.iter().any(|decl| {
                decl.binding == slot.binding && decl.kind == v::DescriptorType::STORAGE_IMAGE
            }) {
                return Ok(None);
            }
            let Some((view, identity)) = binding.view.and_then(|view| {
                self.capture_view_identity(runtime, view)
                    .map(|id| (view, id))
            }) else {
                return Ok(None);
            };
            let Some(plane) = dump.compute_output_plane(slot, &identity) else {
                return Ok(None);
            };
            if self.operation_textures.owner(identity.serial) != identity.serial
                || !shader
                    .image_writes
                    .iter()
                    .any(|output| output.serial.value() == identity.serial)
                || outputs
                    .iter()
                    .any(|output| output.identity.image == identity.image)
            {
                return Err(Error::FrameDump(
                    "compute output request has ambiguous write ownership".into(),
                ));
            }
            let prior = identity.write_generation.ok_or_else(|| {
                Error::FrameDump("compute output has no pre-dispatch generation".into())
            })?;
            bytes = bytes.checked_add(plane.bytes).ok_or(Error::Argument)?;
            if bytes > input::RAW_BUDGET {
                return Err(Error::FrameDump(
                    "compute output byte budget exceeded".into(),
                ));
            }
            let backing = compute_capture_backing(runtime, &identity)?;
            outputs.push(Output {
                slot,
                view,
                handle: shader.diagnostic_image_handle(slot.binding, slot.element),
                identity,
                backing,
                plane,
                prior,
                generation: prior,
            });
        }
        let operands = dump
            .compute_operands()
            .map(|selection| self.record_compute_operands(runtime, shader, selection, bytes))
            .transpose()?;
        Ok(Some(Selection {
            source: shader.identity,
            description: format!(
                "pipeline={pipeline} compiler_artifact={:02x?} command={:#x?} epoch={:?} direct_groups_hint={groups:?} indirect={indirect:?}",
                shader.artifact.fingerprint,
                self.producer_command,
                runtime.active_replay_epoch()?,
            ),
            before: self.gpu.recorded(),
            outputs,
            operands,
        }))
    }

    pub(super) fn record_compute_output(
        &mut self,
        mut selection: Selection,
    ) -> Result<Recorded, Error> {
        let dispatch = self.gpu.recorded().ok_or(Error::Argument)?;
        if selection
            .before
            .is_some_and(|before| dispatch == before || !dispatch.covers(before))
        {
            return Err(Error::FrameDump("compute dispatch did not record".into()));
        }
        let mut requests = Vec::with_capacity(selection.outputs.len());
        for output in &mut selection.outputs {
            let image = output.identity.image;
            output.generation = self.capture_image_generation(image)?;
            if output.generation == output.prior {
                return Err(Error::FrameDump(format!(
                    "compute dispatch did not advance output generation for image {image}"
                )));
            }
            requests.push(TextureReadback {
                image,
                level: output.plane.level,
                layer: output.plane.layer,
                aspect: v::ImageAspectFlags::COLOR,
            });
        }
        // Copy before any companion pass or writeback can change the image.
        let copies = self
            .gpu
            .record_texture_readbacks(&requests)
            .map_err(Error::Renderer)?;
        Ok(Recorded {
            selection,
            dispatch,
            copies,
        })
    }

    pub(super) fn finish_compute_output(
        &mut self,
        runtime: &DeviceSession,
        output: Recorded,
    ) -> Result<(), Error> {
        // Only called after normal write ownership and fault checks exist.
        self.finish_replay_recording()?;
        let batch = self.gpu.submitted_batch().ok_or(Error::Argument)?;
        if !batch.covers(output.dispatch) {
            return Err(Error::FrameDump(
                "compute output submission does not cover dispatch".into(),
            ));
        }
        let copied = output.copies.recorded();
        let ticket = batch
            .bind_readback(output.copies)
            .map_err(Error::Renderer)?;
        let submitted = ticket.submitted();
        let completed = self
            .gpu
            .wait_submitted(submitted)
            .map_err(Error::Renderer)?;
        self.validate_storage_faults(runtime, &completed)?;
        let planes = ticket.read(&completed).map_err(Error::Renderer)?;
        let selection = output.selection;
        let operands = selection
            .operands
            .map(|inputs| inputs.read(batch, &completed))
            .transpose()?
            .unwrap_or_default();
        runtime
            .frame_dump
            .as_ref()
            .ok_or(Error::Argument)?
            .write_compute_outputs(
                selection.source,
                &format!(
                    "{} dispatch={:?} copies={copied:?} submitted={submitted:?}",
                    selection.description, output.dispatch
                ),
                selection.outputs,
                planes,
                operands,
            )
    }
}

fn compute_capture_backing(
    runtime: &DeviceSession,
    identity: &ImageIdentity,
) -> Result<Vec<Span>, Error> {
    let layout = crate::native::texture_layout::layout(&identity.description)
        .map_err(|e| Error::FrameDump(format!("compute capture layout: {e:?}")))?;
    let backing = runtime.gpu_spans(identity.storage, layout.size)?;
    if backing.len() > 16 {
        return Err(Error::FrameDump(
            "compute capture allocation backing exceeds the span budget".into(),
        ));
    }
    Ok(backing)
}
