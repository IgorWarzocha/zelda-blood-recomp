use blood_ffi::cfg as zb;

use crate::{Error, Extent, Result, Settings};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsrPreset {
    Off,
    Native,
    Quality,
    Balanced,
    Performance,
}

impl FsrPreset {
    pub(crate) const DEFAULT: Self = Self::Native;

    pub(crate) fn code(self) -> i32 {
        match self {
            Self::Off => zb::FSR_OFF,
            Self::Native => zb::FSR_NATIVE,
            Self::Quality => zb::FSR_QUALITY,
            Self::Balanced => zb::FSR_BALANCED,
            Self::Performance => zb::FSR_PERFORMANCE,
        }
    }

    pub fn from_settings(settings: &Settings) -> Result<Self> {
        let configured = settings
            .get("TOTK_FSR411_PRESET")?
            .filter(|value| !value.is_empty());
        let Some(text) = configured else {
            return Ok(Self::DEFAULT);
        };
        match zb::fsr_preset_parse(text.as_bytes()) {
            Some(zb::FSR_OFF) => Ok(Self::Off),
            Some(zb::FSR_NATIVE) => Ok(Self::Native),
            Some(zb::FSR_QUALITY) => Ok(Self::Quality),
            Some(zb::FSR_BALANCED) => Ok(Self::Balanced),
            Some(zb::FSR_PERFORMANCE) => Ok(Self::Performance),
            _ => Err(Error::FsrPreset),
        }
    }

    pub const fn enabled(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Native => "native",
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    pub fn scene(self) -> Extent {
        let (width, height) = zb::fsr_preset_scene(self.code()).unwrap_or((1920, 1080));
        Extent { width, height }
    }
}
