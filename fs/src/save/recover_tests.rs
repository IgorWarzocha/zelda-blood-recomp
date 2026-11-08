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

#[test]
fn a_crash_after_swap_keeps_the_new_save_and_archives_the_old_one() {
    let mut journal = journal();
    let layout = journal.save.layout().clone();
    write(&layout.committed.join("a"), b"old");
    journal.save.create_working_copy().unwrap();
    write(&layout.working_copy.join("a"), b"new");
    journal.save.note_change(0);
    assert_eq!(
        journal.save.commit_stopping(CommitStop::AfterSwap).unwrap(),
        CommitProgress::Stopped(CommitStop::AfterSwap)
    );
    assert_eq!(std::fs::read(layout.committed.join("a")).unwrap(), b"new");
    assert!(layout.retired.is_dir());
    journal.save.recover().unwrap();
    assert_eq!(std::fs::read(layout.committed.join("a")).unwrap(), b"new");
    assert!(!layout.retired.exists());
}

#[test]
fn the_highest_ready_commit_replaces_older_ready_directories() {
    let mut journal = journal();
    let layout = journal.save.layout().clone();
    write(&layout.committed.join("a"), b"base");
    write(&layout.ready(1).join("a"), b"old");
    write(&layout.ready(2).join("a"), b"new");
    let events = journal.save.recover().unwrap();
    assert!(events.contains(&RecoveredCommit::RolledForward));
    assert_eq!(std::fs::read(layout.committed.join("a")).unwrap(), b"new");
    assert!(!layout.ready(1).exists());
    assert!(!layout.ready(2).exists());
}

#[test]
fn an_unfinished_staging_copy_does_not_replace_a_finished_commit() {
    let mut journal = journal();
    let layout = journal.save.layout().clone();
    write(&layout.committed.join("a"), b"old");
    write(&layout.staging.join("a"), b"partial");
    write(&layout.ready(1).join("a"), b"new");
    journal.save.recover().unwrap();
    assert_eq!(std::fs::read(layout.committed.join("a")).unwrap(), b"new");
    assert!(!layout.staging.exists());
}

#[test]
fn a_finished_staging_copy_wins_over_the_retired_save() {
    let mut journal = journal();
    let layout = journal.save.layout().clone();
    std::fs::remove_dir_all(&layout.committed).unwrap();
    write(&layout.staging.join("a"), b"finished");
    write(&layout.retired.join("a"), b"previous");
    let events = journal.save.recover().unwrap();
    assert!(events.contains(&RecoveredCommit::AdoptedStaging));
    assert!(events.contains(&RecoveredCommit::ArchivedRetired));
    assert!(!events.contains(&RecoveredCommit::RestoredRetired));
    assert_eq!(
        std::fs::read(layout.committed.join("a")).unwrap(),
        b"finished"
    );
    assert!(!layout.retired.exists());
    let saved = std::fs::read_dir(&layout.backup_root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("a");
    assert_eq!(std::fs::read(saved).unwrap(), b"previous");
}

#[test]
fn recovery_drops_the_busy_window_of_the_crashed_process() {
    let mut journal = journal();
    let layout = journal.save.layout().clone();
    write(&layout.committed.join("a"), b"old");
    journal.save.create_working_copy().unwrap();
    write(&layout.working_copy.join("a"), b"new");
    journal.save.begin_writer(50);
    journal
        .save
        .commit_stopping(CommitStop::AfterStage)
        .unwrap();
    assert!(journal.save.is_busy(50));
    assert_eq!(journal.save.activity().writers, 1);
    let events = journal.save.recover().unwrap();
    assert!(events.contains(&RecoveredCommit::RolledBackStaging));
    assert!(!journal.save.is_busy(50));
    assert_eq!(journal.save.activity().writers, 0);
    assert!(!journal.save.activity().dirty);
    assert_eq!(std::fs::read(layout.committed.join("a")).unwrap(), b"old");
}
