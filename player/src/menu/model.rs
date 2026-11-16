//! Tabs and the focused row.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    PerfStart,
    PerfStop,
    Continue,
    Quit,
}

#[derive(Clone, Copy, Debug)]
pub enum Row {
    Setting {
        key: &'static str,
        label: &'static str,
    },
    Action {
        action: Action,
        label: &'static str,
    },
}

pub struct Menu {
    pub open: bool,
    pub tab: usize,
    pub cursor: usize,
    pub width: u32,
    pub height: u32,
}

impl Menu {
    pub fn new() -> Self {
        Self {
            open: false,
            tab: 0,
            cursor: 0,
            width: 1280,
            height: 720,
        }
    }

    pub fn tabs() -> &'static [&'static str] {
        &["Screen", "Game", "Sound", "Controls", "Log"]
    }

    pub fn rows(&self) -> &'static [Row] {
        const SCREEN: &[Row] = &[
            Row::Setting {
                key: "FULLSCREEN",
                label: "Fullscreen",
            },
            Row::Setting {
                key: "WINDOW_SIZE",
                label: "Window",
            },
            Row::Setting {
                key: "VK_PRESENT",
                label: "Present",
            },
            Row::Setting {
                key: "PERF_OVERLAY",
                label: "Overlay",
            },
            Row::Setting {
                key: "OUTPUT_RES",
                label: "Output",
            },
            Row::Setting {
                key: "RENDER_SCALE",
                label: "Scale",
            },
            Row::Setting {
                key: "UPSCALER",
                label: "Upscaler",
            },
            Row::Setting {
                key: "SHARPNESS",
                label: "Sharpness",
            },
            Row::Setting {
                key: "FSR411_PRESET",
                label: "FSR 4.1",
            },
            Row::Setting {
                key: "ASPECT",
                label: "Aspect",
            },
            Row::Setting {
                key: "FOV",
                label: "Field of view",
            },
            Row::Setting {
                key: "FPS_LIMIT",
                label: "FPS limit",
            },
            Row::Setting {
                key: "FPS60",
                label: "60 FPS",
            },
            Row::Action {
                action: Action::Continue,
                label: "Continue",
            },
            Row::Action {
                action: Action::Quit,
                label: "Quit",
            },
        ];
        const GAME: &[Row] = &[
            Row::Setting {
                key: "LANG",
                label: "Language",
            },
            Row::Setting {
                key: "OPERATION_MODE",
                label: "Mode",
            },
            Row::Setting {
                key: "ASSUME_FOCUS",
                label: "Assume focus",
            },
            Row::Action {
                action: Action::Continue,
                label: "Continue",
            },
            Row::Action {
                action: Action::Quit,
                label: "Quit",
            },
        ];
        const SOUND: &[Row] = &[
            Row::Setting {
                key: "VOLUME",
                label: "Volume",
            },
            Row::Setting {
                key: "RUMBLE_STRENGTH",
                label: "Rumble",
            },
            Row::Setting {
                key: "RUMBLE_CURVE",
                label: "Rumble curve",
            },
            Row::Setting {
                key: "RUMBLE_TRIGGERS",
                label: "Trigger rumble",
            },
            Row::Setting {
                key: "RUMBLE_HD",
                label: "HD rumble",
            },
            Row::Action {
                action: Action::Continue,
                label: "Continue",
            },
            Row::Action {
                action: Action::Quit,
                label: "Quit",
            },
        ];
        const CONTROLS: &[Row] = &[
            Row::Setting {
                key: "PAD_LAYOUT",
                label: "Pad layout",
            },
            Row::Setting {
                key: "STICK_DEADZONE",
                label: "Deadzone",
            },
            Row::Setting {
                key: "MOUSE_SENS",
                label: "Mouse",
            },
            Row::Setting {
                key: "MOTION",
                label: "Motion",
            },
            Row::Action {
                action: Action::Continue,
                label: "Continue",
            },
            Row::Action {
                action: Action::Quit,
                label: "Quit",
            },
        ];
        const LOG: &[Row] = &[
            Row::Action {
                action: Action::PerfStart,
                label: "Start performance log",
            },
            Row::Action {
                action: Action::PerfStop,
                label: "Stop and save log",
            },
            Row::Action {
                action: Action::Continue,
                label: "Continue",
            },
            Row::Action {
                action: Action::Quit,
                label: "Quit",
            },
        ];
        [SCREEN, GAME, SOUND, CONTROLS, LOG][self.tab.min(4)]
    }

    pub fn clamp_cursor(&mut self) {
        let len = self.rows().len();
        if len == 0 {
            self.cursor = 0;
        } else if self.cursor >= len {
            self.cursor = len - 1;
        }
    }
}
