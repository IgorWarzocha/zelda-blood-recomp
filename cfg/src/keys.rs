//! Environment and file lookup for one `TOTK_` name.
//!
//! `DKB_X` wins over `TOTK_X`. A name without the prefix is read from the
//! environment only. File keys are stored upper case; the lookup is ASCII
//! case-insensitive. An empty environment value is set.

use crate::state::Inner;

pub(crate) fn norm_key(raw: &str) -> String {
    let truncated: String = raw.chars().take(63).collect();
    let upper = truncated.to_ascii_uppercase();
    upper.strip_prefix("TOTK_").unwrap_or(&upper).to_string()
}

pub(crate) fn prefixed(key: &str) -> String {
    let mut name = String::from("TOTK_");
    for ch in key.chars().take(74) {
        name.push(ch);
    }
    name
}

fn dkb_name(name: &str) -> Option<String> {
    let suffix = name.strip_prefix("TOTK_")?;
    if name.len() >= 95 {
        return None;
    }
    Some(format!("DKB_{suffix}"))
}

impl Inner {
    pub(crate) fn env_of(&self, name: &str) -> Option<String> {
        if let Some(alias) = dkb_name(name) {
            if let Some(value) = self.getenv(&alias) {
                return Some(value);
            }
        }
        self.getenv(name)
    }

    pub(crate) fn raw_get(&self, name: &str) -> Option<String> {
        if let Some(value) = self.env_of(name) {
            return Some(value);
        }
        let suffix = name.strip_prefix("TOTK_")?;
        let table = self.lock();
        table
            .slots
            .iter()
            .find(|slot| slot.key.eq_ignore_ascii_case(suffix))
            .and_then(|slot| slot.value.clone())
    }
}
