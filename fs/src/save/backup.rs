//! Backup directory names and rotation. The newest [`BACKUPS_KEPT`] stay.

use std::path::Path;

use crate::CallError;
use crate::disk::{self, NodeKind};

use super::{MOVE_TRIES, SaveTransaction, journal};

/// Committed saves retained under `save-backup`.
pub const BACKUPS_KEPT: usize = 3;

pub(crate) fn rotate_backup(tx: &mut SaveTransaction) -> Result<(), CallError> {
    if disk::kind(&tx.layout.retired).map_err(journal)? == NodeKind::Missing {
        return Ok(());
    }
    disk::ensure_dir_all(&tx.layout.backup_root).map_err(journal)?;
    let stamp_ns = tx.backup_now();
    let mut names = backup_names(&tx.layout.backup_root).map_err(journal)?;
    names.sort();
    let name = next_backup_name(&names, stamp_ns);
    let destination = tx.layout.backup_root.join(name);
    if disk::move_dir(&tx.layout.retired, &destination, MOVE_TRIES).is_err() {
        let _ = disk::remove_tree(&tx.layout.retired);
    }
    let mut names = backup_names(&tx.layout.backup_root).map_err(journal)?;
    names.sort();
    if names.len() > BACKUPS_KEPT {
        let drop_count = names.len() - BACKUPS_KEPT;
        for name in names.into_iter().take(drop_count) {
            let _ = disk::remove_tree(&tx.layout.backup_root.join(name));
        }
    }
    Ok(())
}

pub(crate) fn backup_stamp(ns: u64) -> String {
    let seconds = ns / 1_000_000_000;
    let millis = ((ns / 1_000_000) % 1000) as u32;
    let days = (seconds / 86_400) as i64;
    let time_of_day = (seconds % 86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    let hour = time_of_day / 3600;
    let minute = (time_of_day % 3600) / 60;
    let second = time_of_day % 60;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}-{millis:03}")
}

fn backup_names(root: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for item in disk::list_or_empty(root)? {
        if item.kind != NodeKind::Dir {
            continue;
        }
        let digit = item
            .name
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_digit());
        if digit && item.name.len() < 48 && names.len() < 64 {
            names.push(item.name);
        }
    }
    Ok(names)
}

fn next_backup_name(sorted_names: &[String], ns: u64) -> String {
    let stamp = backup_stamp(ns);
    let len = stamp.len();
    let newest = sorted_names.last().map(String::as_str).unwrap_or("");
    if stamp.as_str() > newest || newest.len() < len {
        return stamp;
    }
    let mut suffix = 0u32;
    if let Some(rest) = newest.get(len..) {
        if let Some(digits) = rest.strip_prefix('-') {
            let number: String = digits.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !number.is_empty() {
                suffix = number.parse().unwrap_or(0);
            }
        }
    }
    loop {
        suffix = suffix.saturating_add(1);
        let prefix = &newest[..len.min(newest.len())];
        let candidate = format!("{prefix}-{suffix:03}");
        if candidate.as_str() > newest || suffix >= 100_000 {
            return candidate;
        }
    }
}

fn civil_from_days(mut z: i64) -> (i32, u32, u32) {
    z += 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year as i32, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_match_utc() {
        assert_eq!(backup_stamp(0), "19700101-000000-000");
        assert_eq!(backup_stamp(946_684_800_000_000_000), "20000101-000000-000");
    }

    #[test]
    fn a_repeated_millisecond_gets_a_later_suffix() {
        let names = vec!["19700101-000000-000".to_owned()];
        assert_eq!(next_backup_name(&names, 0), "19700101-000000-000-001");
        let names = vec![
            "19700101-000000-000".to_owned(),
            "19700101-000000-000-001".to_owned(),
        ];
        assert_eq!(next_backup_name(&names, 0), "19700101-000000-000-002");
    }

    #[test]
    fn a_clock_step_backward_sorts_after_the_newest_backup() {
        let names = vec!["20200101-000000-000".to_owned()];
        assert_eq!(next_backup_name(&names, 0), "20200101-000000-000-001");
    }
}
