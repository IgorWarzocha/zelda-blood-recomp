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
    pub(crate) const DEFAULT: Self = Self::Quality;

    pub fn from_settings(settings: &Settings) -> Result<Self> {
        let configured = settings
            .get("TOTK_FSR411_PRESET")?
            .filter(|value| !value.is_empty());
        let explicit = configured.is_some();
        let preset = match configured.as_deref() {
            None => Self::DEFAULT,
            Some("off") => Self::Off,
            Some("native" | "native_aa" | "native-aa") => Self::Native,
            Some("quality") => Self::Quality,
            Some("balanced") => Self::Balanced,
            Some("performance") => Self::Performance,
            _ => return Err(Error::FsrPreset),
        };
        let legacy = settings
            .get("TOTK_FSR411")?
            .filter(|value| !value.is_empty());
        let Some(legacy) = legacy else {
            return Ok(preset);
        };
        let enabled = match legacy.as_str() {
            "0" => false,
            "1" => true,
            _ => return Err(Error::FsrPreset),
        };
        if explicit {
            if enabled != preset.enabled() {
                return Err(Error::FsrConflict);
            }
            Ok(preset)
        } else {
            Ok(if enabled { Self::Quality } else { Self::Off })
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

    pub const fn scene(self) -> Extent {
        let (width, height) = match self {
            Self::Off | Self::Native => (1920, 1080),
            Self::Quality => (1280, 720),
            Self::Balanced => (1130, 636),
            Self::Performance => (960, 540),
        };
        Extent { width, height }
    }
}
