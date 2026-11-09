//! A commit either swaps in changed bytes or leaves the previous save.

use crate::save::{CommitProgress, CommitStop, RecoveredCommit};

use super::test_support::journal;

fn write(path: &std::path::Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn stopping_after_staging_rolls_back() {
    let mut journal = journal();
    let committed = journal.save.layout().committed.join("a");
    write(&committed, b"old");
    journal.save.create_working_copy().unwrap();
    write(&journal.save.layout().working_copy.join("a"), b"new");
    journal.save.note_change(0);
    assert_eq!(
        journal
            .save
            .commit_stopping(CommitStop::AfterStage)
            .unwrap(),
        CommitProgress::Stopped(CommitStop::AfterStage)
    );
    assert!(journal.save.layout().staging.is_dir());
    let events = journal.save.recover().unwrap();
    assert!(events.contains(&RecoveredCommit::RolledBackStaging));
    assert!(events.contains(&RecoveredCommit::DiscardedWorkingCopy));
    assert_eq!(std::fs::read(committed).unwrap(), b"old");
    assert!(!journal.save.layout().staging.exists());
}
