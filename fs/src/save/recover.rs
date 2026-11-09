//! Startup recovery for a journal left by a crash.

use crate::disk::{self, NodeKind};
use crate::{CallError, HostFault};

use super::MOVE_TRIES;
use super::SaveTransaction;
use super::backup::rotate_backup;
use super::swap::{SwapStatus, swap_in};

/// What startup did with a journal left behind by a crash.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveredCommit {
    RolledBackStaging,
    AdoptedStaging,
    RolledForward,
    RestoredRetired,
    ArchivedRetired,
    DiscardedWorkingCopy,
    /// `ready-<n>` is still the newest save because replacing the committed save failed.
    WaitingReady,
}

impl SaveTransaction {
    pub fn recover(&mut self) -> Result<Vec<RecoveredCommit>, CallError> {
        let mut events = Vec::new();
        ready_scan(self)?;
        let committed = self.layout.committed.clone();
        let staging = self.layout.staging.clone();
        let retired = self.layout.retired.clone();
        let work = self.layout.working_copy.clone();
        let mut has_save = present(&committed)?;
        if present(&staging)? && !has_save && self.ready.is_none() {
            move_or_fail(&staging, &committed)?;
            events.push(RecoveredCommit::AdoptedStaging);
            has_save = true;
        } else if present(&staging)? {
            disk::remove_tree(&staging).map_err(|_| CallError::Host(HostFault::SaveJournal))?;
            events.push(RecoveredCommit::RolledBackStaging);
        }
        if !has_save && self.ready.is_none() && present(&retired)? {
            move_or_fail(&retired, &committed)?;
            events.push(RecoveredCommit::RestoredRetired);
        } else if present(&retired)? {
            events.push(RecoveredCommit::ArchivedRetired);
        }
        // Same as swap: a backup problem must not skip installing `ready-<n>`.
        let _ = rotate_backup(self);
        if self.ready.is_some() {
            let event = match swap_in(self, None)? {
                SwapStatus::Waiting => RecoveredCommit::WaitingReady,
                _ => RecoveredCommit::RolledForward,
            };
            events.push(event);
        }
        if present(&work)? {
            disk::remove_tree(&work).map_err(|_| CallError::Host(HostFault::SaveJournal))?;
            events.push(RecoveredCommit::DiscardedWorkingCopy);
        }
        // A new process starts idle. The crashed run's writers and dirty bit are gone,
        // and the working copy was just deleted.
        self.activity = super::SaveActivity::default();
        self.commit_pending = false;
        Ok(events)
    }
}

fn ready_scan(tx: &mut SaveTransaction) -> Result<(), CallError> {
    let items = disk::list_or_empty(&tx.layout.transaction_root).map_err(super::journal)?;
    let mut best = 0u32;
    for item in &items {
        if item.kind == NodeKind::Dir {
            best = best.max(ready_number(&item.name));
        }
    }
    let mut best_path = None;
    for item in &items {
        if item.kind != NodeKind::Dir {
            continue;
        }
        let number = ready_number(&item.name);
        if number == 0 {
            continue;
        }
        let path = tx.layout.transaction_root.join(&item.name);
        if number == best {
            // Directory order can repeat a number. The last one is the one kept.
            best_path = Some(path);
        } else {
            let _ = disk::remove_tree(&path);
        }
    }
    tx.ready_seq = best;
    tx.ready = best_path;
    Ok(())
}

fn ready_number(name: &str) -> u32 {
    let Some(rest) = name.strip_prefix("ready-") else {
        return 0;
    };
    if rest.is_empty() || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
        return 0;
    }
    rest.parse().unwrap_or(0)
}

fn present(path: &std::path::Path) -> Result<bool, CallError> {
    Ok(disk::kind(path).map_err(super::journal)? != NodeKind::Missing)
}

fn move_or_fail(from: &std::path::Path, to: &std::path::Path) -> Result<(), CallError> {
    disk::move_dir(from, to, MOVE_TRIES).map_err(|_| CallError::Host(HostFault::SaveJournal))
}
