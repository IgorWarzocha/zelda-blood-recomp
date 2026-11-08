//! Menu rows, part of the `CfgMeta` table in C order.

use super::{Apply, SettingMeta};

pub(crate) const ROWS: &[SettingMeta] = &[
    SettingMeta {
        key: "CLOTH_REALTIME",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "HIGHFPS_FIX",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "LANG",
        default_value: "",
        values: Some(
            "ja|en-US|fr|de|it|es|zh-CN|ko|nl|pt|ru|zh-TW|en-GB|fr-CA|es-419|zh-Hans|zh-Hant|pt-BR",
        ),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "OPERATION_MODE",
        default_value: "docked",
        values: Some("docked|handheld"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "ASSUME_FOCUS",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "VOLUME",
        default_value: "100",
        values: Some("0..100"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "MOTION",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "RUMBLE_STRENGTH",
        default_value: "130",
        values: Some("0..300"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "RUMBLE_CURVE",
        default_value: "0.6",
        values: Some("0.2..1.5"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "RUMBLE_TRIGGERS",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "PAD_LAYOUT",
        default_value: "auto",
        values: Some("auto|nintendo|xbox|xbox_prompts"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "STICK_DEADZONE",
        default_value: "8",
        values: Some("0..50"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "MOUSE_SENS",
        default_value: "1",
        values: Some("0..10"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "MENU_LANG",
        default_value: "",
        values: Some("en|ru"),
        apply: Apply::Live,
    },
    SettingMeta {
        key: "ASYNC_PREEMPT",
        default_value: "1",
        values: Some("0|1|2"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "REPLAY_ASYNC",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "FREE_CORES",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "TIMER_1MS",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "PIPE_WAIT",
        default_value: "default",
        values: Some("default|draw"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "PIPE_SKIP",
        default_value: "fullscreen",
        values: Some("strict|any|fullscreen"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "LIB_PREBUILD",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
];
