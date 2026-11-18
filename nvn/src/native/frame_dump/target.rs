//! Qualify the requested physical output at the prepared operation.
use super::{Error, Stage, compute};
use vk::graphics::api as vk;

#[derive(Debug)]
pub(super) enum Target {
    Exact {
        extent: [u32; 2],
        format: vk::Format,
    },
    FirstOperation,
    Storage(compute::Selection),
}

pub(in crate::native) struct SelectedTarget {
    pub image: u64,
    pub view: u64,
    pub native_format: vk::Format,
    pub view_format: vk::Format,
    pub level: u32,
    pub layer: u32,
    pub extent: [u32; 2],
    pub area: vk::Rect2D,
}

impl Target {
    pub(super) fn from_env(producer: bool, stage: Stage) -> Result<Option<Self>, Error> {
        let Some(value) = std::env::var_os("ZELDA_FRAME_DUMP_TARGET") else {
            return Ok(None);
        };
        let invalid = || {
            Error::FrameDump(
                "ZELDA_FRAME_DUMP_TARGET requires PRODUCER and WIDTHxHEIGHT:VULKAN_FORMAT_NUMBER or first-operation with STAGE=operation"
                    .into(),
            )
        };
        if !producer {
            return Err(invalid());
        }
        if stage == Stage::ComputeOutput {
            return compute::Selection::parse(value.to_str().unwrap_or_default())
                .map(Self::Storage)
                .map(Some);
        }
        if value == "first-operation" {
            return if stage == Stage::Operation {
                Ok(Some(Self::FirstOperation))
            } else {
                Err(invalid())
            };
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
        Ok(Some(Self::Exact {
            extent,
            format: vk::Format::from_raw(format),
        }))
    }

    pub(super) fn matches(&self, area: vk::Rect2D, formats: &[vk::Format]) -> bool {
        match self {
            Self::Exact { extent, format } => {
                *extent == [area.extent.width, area.extent.height]
                    && formats.first() == Some(format)
            }
            Self::FirstOperation => {
                area.extent.width != 0
                    && area.extent.height != 0
                    && formats
                        .first()
                        .is_some_and(|format| *format != vk::Format::UNDEFINED)
            }
            Self::Storage(_) => false,
        }
    }

    pub(super) fn selection(&self) -> &'static str {
        match self {
            Self::Exact { .. } => "exact_extent_format",
            Self::FirstOperation => "first_matching_producer_operation",
            Self::Storage(_) => "exact_storage_elements",
        }
    }
}
