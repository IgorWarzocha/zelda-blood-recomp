//! Menu rows, part of the `CfgMeta` table in C order.

use super::{Apply, SettingMeta};

pub(crate) const ROWS: &[SettingMeta] = &[
    SettingMeta {
        key: "SHADER_MEMO",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "PIPE_MEMO",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "TEX_MEMO",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "DESC_TEMPLATE",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "PUSH_SKIP",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "SPLIT_DRAWS",
        default_value: "64",
        values: Some("0..1000"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "SPLIT_US",
        default_value: "1000",
        values: Some("0..20000"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "VK_VALIDATION",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "VK_DYN_VERTEX",
        default_value: "",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "VK_DYN_A2C",
        default_value: "",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "VK_SUBGROUP_PIN",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "TRACE",
        default_value: "",
        values: None,
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "FLIGHT",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "FLIGHT_SPIKE_MS",
        default_value: "100",
        values: Some("0..60000"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "WB_FENCE_LIMIT",
        default_value: "65536",
        values: Some("0..1073741824"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "WB_EXACT",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "NX2_READ_NOWAIT",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "NVN2_MODE_TRACE",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "NVN2_MODE_TRACE_START_MS",
        default_value: "0",
        values: Some("0..600000"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "NVN2_MODE_TRACE_DURATION_MS",
        default_value: "0",
        values: Some("0..600000"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "INPUT_RECORD",
        default_value: "",
        values: None,
        apply: Apply::Restart,
    },
];
