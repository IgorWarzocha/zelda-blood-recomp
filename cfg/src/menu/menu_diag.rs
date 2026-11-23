//! Defaults for settings consumed by the Rust runtime.

use super::{Apply, SettingMeta};

pub(crate) const ROWS: &[SettingMeta] = &[SettingMeta {
    key: "INPUT_RECORD",
    default_value: "",
    values: None,
    apply: Apply::Restart,
}];
