//! A commit either swaps in changed bytes or leaves the previous save.

use std::os::unix::fs::MetadataExt;

use crate::save::{CommitProgress, CommitStop, RecoveredCommit, BUSY_WINDOW_NS};

use super::test_support::journal;

fn write(path: &std::path::Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

fn inode(path: &std::path::Path) -> (u64, u64) {
    let meta = std::fs::metadata(path).unwrap();
    (meta.dev(), meta.ino())
}

#[test]
fn changed_bytes_become_the_committed_save_and_old_backups_are_capped() {
    let mut journal = journal();
    write(&journal.save.layout().committed.join("a"), b"0");
    journal.save.create_working_copy().unwrap();
    for step in 1..=4 {
        write(
            &journal.save.layout().working_copy.join("a"),
            step.to_string().as_bytes(),
        );
        journal.save.note_change(0);
        assert!(journal.save.commit().is_ok());
    }
    let text = std::fs::read(journal.save.layout().committed.join("a")).unwrap();
    assert_eq!(text, b"4");
    let mut backups: Vec<_> = std::fs::read_dir(&journal.save.layout().backup_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    backups.sort();
    assert_eq!(backups.len(), 3);
    assert!(!backups.iter().any(|name| name == "19700101-000000-000"));
}

#[test]
fn identical_bytes_do_not_replace_the_committed_file() {
    let mut journal = journal();
    let committed = journal.save.layout().committed.join("a");
    write(&committed, b"same");
    journal.save.create_working_copy().unwrap();
    write(&journal.save.layout().working_copy.join("a"), b"same");
    journal.save.note_change(0);
    journal.save.commit().unwrap();
    let before = inode(&committed);
    let backups = std::fs::read_dir(&journal.save.layout().backup_root)
        .unwrap()
        .count();
    journal.save.note_change(0);
    journal.save.commit().unwrap();
    assert_eq!(inode(&committed), before);
    assert_eq!(
        std::fs::read_dir(&journal.save.layout().backup_root)
            .unwrap()
            .count(),
        backups
    );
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

#[test]
fn an_unchanged_nested_file_stays_linked_to_the_save_it_replaces() {
    let mut journal = journal();
    let layout = journal.save.layout().clone();
    write(&layout.committed.join("a"), b"old");
    write(&layout.committed.join("dir").join("b"), b"keep");
    journal.save.create_working_copy().unwrap();
    write(&layout.working_copy.join("a"), b"new");
    journal.save.note_change(0);
    journal.save.commit().unwrap();
    let backup = std::fs::read_dir(&layout.backup_root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let kept = inode(&layout.committed.join("dir").join("b"));
    assert_eq!(kept, inode(&backup.join("dir").join("b")));
    assert_ne!(inode(&layout.committed.join("a")), inode(&backup.join("a")));
    assert_eq!(
        std::fs::metadata(&layout.committed.join("a"))
            .unwrap()
            .nlink(),
        1
    );
    assert!(
        std::fs::metadata(&layout.committed.join("dir").join("b"))
            .unwrap()
            .nlink()
            >= 2
    );
}

#[test]
fn an_open_writer_stays_busy_after_commit_and_close_restarts_the_window() {
    let mut journal = journal();
    journal.save.create_working_copy().unwrap();
    journal.save.begin_writer(1_000);
    journal.save.commit().unwrap();
    assert!(journal.save.is_busy(1_000));
    journal.save.end_writer(1_000);
    assert!(journal.save.is_busy(1_000 + BUSY_WINDOW_NS - 1));
    assert!(!journal.save.is_busy(1_000 + BUSY_WINDOW_NS));
}

#[test]
fn a_clean_journal_does_not_create_directories() {
    let layout = crate::save::SaveLayout::from_profile(
        std::path::Path::new("/profile"),
        crate::AccountUid { low: 0, high: 0 },
    );
    let mut save = crate::save::SaveTransaction::new(layout);
    assert!(save.commit().is_ok());
    assert!(save.flush().is_ok());
    assert!(save.recover().unwrap().is_empty());
    assert!(!save.commit_pending());
    assert!(!std::path::Path::new("/profile/save-tx/work").exists());
}
