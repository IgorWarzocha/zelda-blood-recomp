//! `totk.ini` section a changed key is written under when the file lacks it.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Section {
    FrameRate,
    Display,
    Language,
    Audio,
    Input,
    Performance,
    Diagnostics,
}

impl Section {
    /// Heading as it appears in `totk.ini`, including the spaces.
    pub const fn heading(self) -> &'static str {
        match self {
            Self::FrameRate => "frame rate",
            Self::Display => "display",
            Self::Language => "language",
            Self::Audio => "audio",
            Self::Input => "input",
            Self::Performance => "performance",
            Self::Diagnostics => "diagnostics",
        }
    }
}

pub(crate) static SECTIONS: &[(&str, Section)] = &[
    ("FPS_LIMIT", Section::FrameRate),
    ("FPS60", Section::FrameRate),
    ("FULLSCREEN", Section::Display),
    ("WINDOW_SIZE", Section::Display),
    ("PERF_OVERLAY", Section::Display),
    ("VK_PRESENT", Section::Display),
    ("OUTPUT_RES", Section::Display),
    ("RENDER_SCALE", Section::Display),
    ("UPSCALER", Section::Display),
    ("SHARPNESS", Section::Display),
    ("ASPECT", Section::Display),
    ("FOV", Section::Display),
    ("FSR411", Section::Display),
    ("FSR411_ASSETS", Section::Display),
    ("FSR411_PRESET", Section::Display),
    ("DEVICE_PROFILE", Section::Display),
    ("ASSUME_FOCUS", Section::Display),
    ("LANG", Section::Language),
    ("OPERATION_MODE", Section::Language),
    ("VOLUME", Section::Audio),
    ("MOTION", Section::Input),
    ("RUMBLE_STRENGTH", Section::Input),
    ("RUMBLE_CURVE", Section::Input),
    ("RUMBLE_HD", Section::Input),
    ("RUMBLE_TRIGGERS", Section::Input),
    ("PAD_DEVICE", Section::Input),
    ("PAD_LAYOUT", Section::Input),
    ("STICK_DEADZONE", Section::Input),
    ("MOUSE_SENS", Section::Input),
    ("INPUT_RECORD", Section::Input),
    ("BIND_A", Section::Input),
    ("BIND_B", Section::Input),
    ("BIND_X", Section::Input),
    ("BIND_Y", Section::Input),
    ("BIND_LCLICK", Section::Input),
    ("BIND_RCLICK", Section::Input),
    ("BIND_L", Section::Input),
    ("BIND_R", Section::Input),
    ("BIND_ZL", Section::Input),
    ("BIND_ZR", Section::Input),
    ("BIND_PLUS", Section::Input),
    ("BIND_MINUS", Section::Input),
    ("BIND_LEFT", Section::Input),
    ("BIND_UP", Section::Input),
    ("BIND_RIGHT", Section::Input),
    ("BIND_DOWN", Section::Input),
    ("BIND_LSTICK_LEFT", Section::Input),
    ("BIND_LSTICK_UP", Section::Input),
    ("BIND_LSTICK_RIGHT", Section::Input),
    ("BIND_LSTICK_DOWN", Section::Input),
    ("BIND_RSTICK_LEFT", Section::Input),
    ("BIND_RSTICK_UP", Section::Input),
    ("BIND_RSTICK_RIGHT", Section::Input),
    ("BIND_RSTICK_DOWN", Section::Input),
];

pub(crate) fn section_of(key: &str) -> Option<Section> {
    SECTIONS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, section)| *section)
}

pub(crate) fn section_heading(key: &str) -> Option<&'static str> {
    section_of(key).map(Section::heading)
}
