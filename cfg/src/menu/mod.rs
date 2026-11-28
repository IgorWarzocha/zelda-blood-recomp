//! Menu rows (`CfgMeta`). Consumers read these defaults through `cfg_value`.

/// One menu row (`CfgMeta`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SettingMeta {
    pub key: &'static str,
    /// What the consumer uses when the key is unset. Empty means no fixed default.
    pub default_value: &'static str,
    /// `0|1`, `mailbox|fifo|immediate`, a range `0..300`, or `None` for free text.
    pub values: Option<&'static str>,
    pub apply: Apply,
}

/// When a menu setting is read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Apply {
    /// The menu can change it while the game runs.
    Live,
    /// Read at start.
    Restart,
}

mod menu_play;
mod menu_screen;

const RUNTIME_ROWS: &[SettingMeta] = &[SettingMeta {
    key: "INPUT_RECORD",
    default_value: "",
    values: None,
    apply: Apply::Restart,
}];

const PARTS: &[&[SettingMeta]] = &[menu_screen::ROWS, menu_play::ROWS, RUNTIME_ROWS];

pub(crate) fn by_key(key: &str) -> Option<&'static SettingMeta> {
    PARTS
        .iter()
        .flat_map(|rows| rows.iter())
        .find(|meta| meta.key == key)
}

pub(crate) fn at(index: usize) -> Option<&'static SettingMeta> {
    let mut rest = index;
    for rows in PARTS {
        if rest < rows.len() {
            return Some(&rows[rest]);
        }
        rest -= rows.len();
    }
    None
}
