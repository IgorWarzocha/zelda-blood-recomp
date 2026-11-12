//! Qualify the selected fragment's physical output before retaining its inputs.
use super::Error;
use vk::graphics::api as vk;

#[derive(Debug)]
pub(super) struct Target {
    extent: [u32; 2],
    format: vk::Format,
}

impl Target {
    pub(super) fn from_env(producer: bool) -> Result<Option<Self>, Error> {
        let Some(value) = std::env::var_os("ZELDA_FRAME_DUMP_TARGET") else {
            return Ok(None);
        };
        let invalid = || {
            Error::FrameDump(
                "ZELDA_FRAME_DUMP_TARGET requires PRODUCER and WIDTHxHEIGHT:VULKAN_FORMAT_NUMBER"
                    .into(),
            )
        };
        if !producer {
            return Err(invalid());
        }
        let (extent, format) = value
            .to_str()
            .and_then(|s| s.split_once(':'))
            .ok_or_else(invalid)?;
        let (width, height) = extent.split_once('x').ok_or_else(invalid)?;
        let dimension = |text: &str| text.parse::<u32>().ok().filter(|&n| n > 0);
        let extent = [
            dimension(width).ok_or_else(invalid)?,
            dimension(height).ok_or_else(invalid)?,
        ];
        let format = format
            .parse::<i32>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(invalid)?;
        Ok(Some(Self {
            extent,
            format: vk::Format::from_raw(format),
        }))
    }

    pub(super) fn matches(&self, area: vk::Rect2D, formats: &[vk::Format]) -> bool {
        self.extent == [area.extent.width, area.extent.height]
            && formats.first() == Some(&self.format)
    }
}
