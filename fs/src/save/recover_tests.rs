//! Recovery finishes a ready commit and restores a save that was only renamed aside.

use crate::save::{CommitProgress, CommitStop, RecoveredCommit};

use super::test_support::journal;

fn write(path: &std::path::Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn a_finished_commit_rolls_forward() {
    let mut journal = journal();
    write(&journal.save.layout().committed.join("a"), b"old");
    journal.save.create_working_copy().unwrap();
    write(&journal.save.layout().working_copy.join("a"), b"new");
    journal.save.note_change(0);
    assert_eq!(
        journal
            .save
            .commit_stopping(CommitStop::AfterFinish)
            .unwrap(),
        CommitProgress::Stopped(CommitStop::AfterFinish)
    );
    assert_eq!(
        std::fs::read(journal.save.layout().committed.join("a")).unwrap(),
        b"old"
    );
    let events = journal.save.recover().unwrap();
    assert!(events.contains(&RecoveredCommit::RolledForward));
    assert_eq!(
        std::fs::read(journal.save.layout().committed.join("a")).unwrap(),
        b"new"
    );
}

#[test]
fn retire_then_recover_still_installs_the_commit() {
    let mut journal = journal();
    write(&journal.save.layout().committed.join("a"), b"old");
    journal.save.create_working_copy().unwrap();
    write(&journal.save.layout().working_copy.join("a"), b"new");
    journal.save.note_change(0);
    journal
        .save
        .commit_stopping(CommitStop::AfterRetire)
        .unwrap();
    assert!(!journal.save.layout().committed.exists());
    journal.save.recover().unwrap();
    assert_eq!(
        std::fs::read(journal.save.layout().committed.join("a")).unwrap(),
        b"new"
    );
}

#[test]
fn an_orphaned_staging_copy_becomes_the_save_when_nothing_else_remains() {
    let mut journal = journal();
    std::fs::remove_dir_all(&journal.save.layout().committed).unwrap();
    write(&journal.save.layout().staging.join("a"), b"kept");
    let events = journal.save.recover().unwrap();
    assert!(events.contains(&RecoveredCommit::AdoptedStaging));
    assert_eq!(
        std::fs::read(journal.save.layout().committed.join("a")).unwrap(),
        b"kept"
    );
}

#[test]
fn a_retired_save_returns_when_no_commit_is_waiting() {
    let mut journal = journal();
    std::fs::remove_dir_all(&journal.save.layout().committed).unwrap();
    write(&journal.save.layout().retired.join("a"), b"back");
    let events = journal.save.recover().unwrap();
    assert!(events.contains(&RecoveredCommit::RestoredRetired));
    assert_eq!(
        std::fs::read(journal.save.layout().committed.join("a")).unwrap(),
        b"back"
    );
}
