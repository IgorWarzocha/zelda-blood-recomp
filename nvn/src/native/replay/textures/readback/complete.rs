//! Bind immutable readback tickets and publish physically completed bytes.
use super::*;
impl RecordedImageWriteback {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }
    pub(in crate::native) fn bind(
        self,
        batch: vk::SubmittedBatch,
    ) -> Result<ImageWriteback, Error> {
        let ticket = batch.bind_readback(self.ticket).map_err(Error::Renderer)?;
        Ok(Writeback {
            ticket,
            _texture_lease: self._texture_lease,
            shadow: self.shadow,
            progress: self.progress,
            generation: self.generation,
            written_ranges: self.written_ranges,
            description: self.description,
            info: self.info,
            raw_format: self.raw_format,
            subresources: self.subresources,
            storage: self.storage,
            serial: self.serial,
            gpu: self.gpu,
            retained_bytes: self.retained_bytes,
        })
    }
}

impl ImageWriteback {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }
    pub(in crate::native) fn submitted(&self) -> vk::Submitted {
        self.ticket.submitted()
    }
    pub(in crate::native) fn apply(
        &self,
        runtime: &Runtime,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
        self.apply_audited(runtime, completed, None)
    }
    pub(super) fn apply_audited(
        &self,
        runtime: &Runtime,
        completed: &vk::Completed,
        mut audit: Option<&mut crate::native::replay::audit::Audit>,
    ) -> Result<(), Error> {
        let expected = {
            let state = self.shadow.lock().map_err(|_| Error::Argument)?;
            self.progress.validate(self.generation)?;
            state.bytes.clone()
        };
        let mut downloaded = self
            .ticket
            .read(completed)
            .map_err(Error::Renderer)?
            .into_iter();
        let mut storage = expected.clone();
        let description = self.description;
        let info = self.info;
        let started = audit.as_deref().and_then(|a| a.readback_start());
        for &(layer, level) in &self.subresources {
            let geometry =
                layout::level_geometry(&description, level, layer).map_err(texture_error)?;
            let extent = [
                (description.width >> level).max(1),
                (description.height >> level).max(1),
                if description.target == 2 {
                    (description.depth >> level).max(1)
                } else {
                    1
                },
            ];
            let bytes = if info.depth && info.stencil {
                let depth = downloaded.next().ok_or(Error::Argument)?;
                let stencil = downloaded.next().ok_or(Error::Argument)?;
                if let Some(audit) = audit.as_deref_mut() {
                    audit.texture_output(
                        self.serial,
                        self.gpu,
                        info.format,
                        extent,
                        level,
                        layer,
                        "depth",
                        &depth,
                        started,
                    );
                    audit.texture_output(
                        self.serial,
                        self.gpu,
                        info.format,
                        extent,
                        level,
                        layer,
                        "stencil",
                        &stencil,
                        started,
                    );
                }
                crate::native::replay::texels::join_depth_stencil(info, &depth, &stencil)?
            } else {
                let raw = downloaded.next().ok_or(Error::Argument)?;
                if let Some(audit) = audit.as_deref_mut() {
                    audit.texture_output(
                        self.serial,
                        self.gpu,
                        self.raw_format,
                        extent,
                        level,
                        layer,
                        "color-or-depth",
                        &raw,
                        started,
                    );
                }
                crate::native::replay::texels::download(info, raw)?
            };
            layout::retile(
                &description,
                level,
                layer,
                &bytes,
                geometry.row_bytes as usize,
                &mut storage,
            )
            .map_err(texture_error)?;
        }
        if downloaded.next().is_some() {
            return Err(Error::Argument);
        }
        let mut state = self.shadow.lock().map_err(|_| Error::Argument)?;
        self.progress.validate(self.generation)?;
        if state.bytes != expected {
            return Err(Error::Argument);
        }
        runtime.gpu_write_ranges_if_unchanged(
            self.storage,
            &expected,
            &storage,
            &self.written_ranges,
        )?;
        state.bytes = storage;
        // Keep the GPU image baseline, not independent CPU bytes. Otherwise a
        // later pending GPU subresource write could absorb a genuine conflict.
        self.progress.finish(self.generation)
    }
}
