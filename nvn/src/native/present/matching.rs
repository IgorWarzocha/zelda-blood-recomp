//! Pixel selection precedes the selected source's expensive ancestry capture.
use super::*;
use crate::native::DeviceSession;

impl DeviceSession {
    pub(super) fn match_white_source(
        &mut self,
        source: &super::super::frame_dump::Source,
    ) -> Result<Option<vk::graphics::RgbaImage>, Error> {
        let dump = self.frame_dump.as_mut().ok_or(Error::Argument)?;
        let ordinal = dump.source_ordinal;
        if !dump
            .white_match
            .as_mut()
            .ok_or(Error::Argument)?
            .begin(ordinal)?
        {
            return Ok(None);
        }
        // Seal/wait only actual existing work and its guard tickets here.
        // A rejected diagnostic probe must not snapshot every canonical owner.
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let sample = renderer.capture_source_grid(self, source);
        self.renderer = Some(renderer);
        let (sample, dimensions) = sample?;
        let search = self
            .frame_dump
            .as_mut()
            .and_then(|dump| dump.white_match.as_mut())
            .ok_or(Error::Argument)?;
        if !search.sample_matches(&sample, ordinal)? || !search.admit_full(dimensions, ordinal)? {
            return Ok(None);
        }
        let image = self
            .renderer
            .as_mut()
            .ok_or(Error::Argument)?
            .capture_source(source)?;
        if !self
            .frame_dump
            .as_mut()
            .and_then(|dump| dump.white_match.as_mut())
            .ok_or(Error::Argument)?
            .full_matches(&image, source.crop, ordinal)?
        {
            return Ok(None);
        }
        Ok(Some(image))
    }
}
