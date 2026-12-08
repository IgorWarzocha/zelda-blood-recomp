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

    pub fn from_settings(settings: &Settings) -> Result<Self> {
        let configured = settings
            .get("TOTK_FSR411_PRESET")?
            .filter(|value| !value.is_empty());
        match configured.as_deref() {
            None => Ok(Self::DEFAULT),
            Some("off") => Ok(Self::Off),
            Some("native" | "native_aa" | "native-aa") => Ok(Self::Native),
            Some("quality") => Ok(Self::Quality),
            Some("balanced") => Ok(Self::Balanced),
            Some("performance") => Ok(Self::Performance),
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
