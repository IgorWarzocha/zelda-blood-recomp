//! Swap a finished `ready-<n>` directory in for the committed save.

use crate::disk::{self, NodeKind};
use crate::CallError;

use super::backup::rotate_backup;
use super::{journal, CommitStop, SaveTransaction, MOVE_TRIES, SWAP_TRIES};

pub(crate) enum SwapStatus {
    Done,
    Waiting,
    Stopped(CommitStop),
}

pub(crate) fn swap_in(
    tx: &mut SaveTransaction,
    stop: Option<CommitStop>,
) -> Result<SwapStatus, CallError> {
    let Some(ready) = tx.ready.clone() else {
        return Ok(SwapStatus::Done);
    };
    rotate_backup(tx)?;
    let committed = tx.layout.committed.clone();
    let retired = tx.layout.retired.clone();
    let committed_exists = disk::kind(&committed).map_err(journal)? != NodeKind::Missing;
    if committed_exists && disk::move_dir(&committed, &retired, SWAP_TRIES).is_err() {
        return Ok(SwapStatus::Waiting);
    }
    if stop == Some(CommitStop::AfterRetire) {
        return Ok(SwapStatus::Stopped(CommitStop::AfterRetire));
    }
    if disk::move_dir(&ready, &committed, MOVE_TRIES).is_err() {
        let _ = disk::move_dir(&retired, &committed, MOVE_TRIES);
        return Ok(SwapStatus::Waiting);
    }
    tx.ready = None;
    if stop == Some(CommitStop::AfterSwap) {
        return Ok(SwapStatus::Stopped(CommitStop::AfterSwap));
    }
    rotate_backup(tx)?;
    Ok(SwapStatus::Done)
}
