//! Menu rows, part of the `CfgMeta` table in C order.

use super::{Apply, SettingMeta};

pub(crate) const ROWS: &[SettingMeta] = &[
    SettingMeta {
        key: "FULLSCREEN",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "WINDOW_SIZE",
        default_value: "1920x1080",
        values: None,
        apply: Apply::Live,
    },
    SettingMeta {
        key: "VK_PRESENT",
        default_value: "mailbox",
        values: Some("mailbox|fifo|immediate"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "GPU_INDEX",
        default_value: "",
        values: None,
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "PERF_OVERLAY",
        default_value: "full",
        values: Some("off|fps|full"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "OUTPUT_RES",
        default_value: "1920x1080",
        values: None,
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "RENDER_SCALE",
        default_value: "game",
        values: Some("game|50|67|75|100|125|150|200"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "UPSCALER",
        default_value: "fsr",
        values: Some("fsr|bilinear"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "SHARPNESS",
        default_value: "80",
        values: Some("0..100"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "FSR411_PRESET",
        default_value: crate::FsrPreset::DEFAULT.name(),
        values: Some("off|quality|balanced|performance"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "ASPECT",
        default_value: "fit",
        values: Some("fit|stretch"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "FOV",
        default_value: "100",
        values: Some("70..140"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "COLOR_PRESET",
        default_value: "default",
        values: Some("default|vivid|clarity|custom"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "COLOR_BRIGHTNESS",
        default_value: "0",
        values: Some("-30..30"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "COLOR_CONTRAST",
        default_value: "100",
        values: Some("70..150"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "COLOR_SATURATION",
        default_value: "100",
        values: Some("50..200"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "COLOR_GAMMA",
        default_value: "1",
        values: Some("0.8..1.2"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "DEVICE_PROFILE",
        default_value: "auto",
        values: Some("auto|desktop|deck"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "FPS_LIMIT",
        default_value: "60",
        values: Some("30|40|45|60|90|120|144|display"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "FPS60",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "REALTIME",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
];
