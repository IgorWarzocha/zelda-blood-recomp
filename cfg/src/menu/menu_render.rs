//! Menu rows, part of the `CfgMeta` table in C order.

use super::{Apply, SettingMeta};

pub(crate) const ROWS: &[SettingMeta] = &[
    SettingMeta {
        key: "LIB_PREBUILD_THREADS",
        default_value: "",
        values: Some("1..64"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "PIPE_PREBUILD",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "PREWARM_XLATE",
        default_value: "",
        values: Some("1..64"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "GPL",
        default_value: "",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "NATIVE_FRONTEND",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "ASTC",
        default_value: "auto",
        values: Some("auto|gpu|native|cpu"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "MEMORY",
        default_value: "auto",
        values: Some("auto|import|mirror|verify"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "READ_SNAPSHOT",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "TEX_ALIAS",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "TEX_VRAM_PRESSURE",
        default_value: "90",
        values: Some("0..100"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "ASTC_BC",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "ZSTD_NATIVE",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "ZSTD_CHECK",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "EXPERIMENTAL_GEOMETRY",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "NATIVE_GS",
        default_value: "0",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "LOD_GUARD",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "FIX_C0",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "FIX_INDIRECT_RESET",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "FIX_VS_FAULT",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "FIX_ZERO",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
    SettingMeta {
        key: "BIND_SKIP",
        default_value: "1",
        values: Some("0|1"),
        apply: Apply::Restart,
    },
];
