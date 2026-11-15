//! The captured HDR's effective RGB must match the raw render channels.
use super::*;

impl Executor {
    pub(super) fn scene_hdr_components(
        &self,
        attached: AttachedTexture,
        view: u64,
    ) -> Result<v::ComponentMapping, Error> {
        let specification = self.texture_view_specification(attached, view)?;
        if specification.format != v::Format::B10G11R11_UFLOAT_PACK32
            || specification.usage != v::ImageUsageFlags::SAMPLED
        {
            return Err(Error::Argument);
        }
        Ok(resources::hdr_components(specification.components))
    }
}
