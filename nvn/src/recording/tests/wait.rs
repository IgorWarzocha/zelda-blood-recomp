use super::support::{Mem, bind_word, guest, record, sync_state, with_control};
use crate::record::{Error, SYNC_MAGIC, SyncState};

#[test]
fn sync_prepare_waits_before_it_reads_deferred_operands() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| {
        cmd.wait_sync(guest(0x20));
        cmd.bind_textures_deferred(0, 0, guest(0x100), &[0]);
    });
    let mut io = Mem::new();
    io.syncs.insert(0x20, sync_state(1, 5));
    io.handles.insert(0x100, vec![3]);
    recordings.submit_prepare(&[handle], &mut io).unwrap();
    assert_eq!(
        io.log,
        [
            "read-sync".to_string(),
            "defer".to_string(),
            "wait 5".to_string(),
            "read-handles".to_string()
        ]
    );
    assert_eq!(bind_word(&recordings.recording(handle).unwrap()), 3);
}

#[test]
fn unfenced_and_zero_producer_values_do_not_wait() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let unfenced = record(&mut cmd, &recordings, |cmd| cmd.wait_sync(guest(0x21)));
    let zero = record(&mut cmd, &recordings, |cmd| cmd.wait_sync(guest(0x22)));
    let mut io = Mem::new();
    io.syncs.insert(0x21, sync_state(0, 9));
    io.syncs.insert(0x22, sync_state(1, 0));
    recordings
        .submit_prepare(&[unfenced, zero], &mut io)
        .unwrap();
    assert_eq!(io.log, ["read-sync".to_string(), "read-sync".to_string()]);
    assert!(io.waits.is_empty());
}

#[test]
fn invalid_sync_rejects_the_submit_before_deferred_reads() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| {
        cmd.wait_sync(guest(0x20));
        cmd.bind_textures_deferred(0, 0, guest(0x100), &[1]);
    });
    let mut io = Mem::new();
    io.syncs.insert(
        0x20,
        SyncState {
            magic: 0,
            fenced: 1,
            fence: 4,
        },
    );
    io.handles.insert(0x100, vec![1]);
    assert_eq!(
        recordings.submit_prepare(&[handle], &mut io),
        Err(Error::InvalidSync)
    );
    assert_eq!(recordings.submit_count(), 1);
    assert_eq!(io.log, ["read-sync".to_string()]);
    io.syncs.insert(0x20, sync_state(2, 4));
    assert_eq!(
        recordings.submit_prepare(&[handle], &mut io),
        Err(Error::InvalidSync)
    );
    io.syncs.insert(
        0x20,
        SyncState {
            magic: SYNC_MAGIC,
            fenced: 1,
            fence: 4,
        },
    );
    let null_sync = record(&mut cmd, &recordings, |cmd| cmd.wait_sync(guest(0)));
    assert_eq!(
        recordings.submit_prepare(&[null_sync], &mut io),
        Err(Error::InvalidSync)
    );
}

#[test]
fn async_prepare_dedupes_fences_and_sync_prepare_waits_each_time() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let distinct = record(&mut cmd, &recordings, |cmd| {
        cmd.wait_sync(guest(0x31));
        cmd.wait_sync(guest(0x32));
    });
    let mut io = Mem::new();
    io.syncs.insert(0x31, sync_state(3, 4));
    io.syncs.insert(0x32, sync_state(1, 9));
    recordings
        .submit_prepare_async(&[distinct], &mut io)
        .unwrap();
    assert_eq!(io.waits, vec![4, 9]);

    let repeated = record(&mut cmd, &recordings, |cmd| {
        cmd.wait_sync(guest(0x31));
        cmd.wait_sync(guest(0x31));
    });
    io.waits.clear();
    recordings
        .submit_prepare_async(&[repeated], &mut io)
        .unwrap();
    assert_eq!(io.waits, vec![4]);

    io.waits.clear();
    recordings.submit_prepare(&[repeated], &mut io).unwrap();
    assert_eq!(io.waits, vec![4, 4]);
}

#[test]
fn satisfied_or_deferred_fences_do_not_take_a_private_copy() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.wait_sync(guest(0x20)));
    let mut io = Mem::new();
    io.syncs.insert(0x20, sync_state(1, 5));
    io.done = 5;
    assert_eq!(
        recordings.submit_prepare_async(&[handle], &mut io).unwrap(),
        vec![handle]
    );
    assert!(io.waits.is_empty());
    assert!(io.log.iter().any(|entry| entry == "defer"));

    io.defer = true;
    io.done = 0;
    io.log.clear();
    let again = record(&mut cmd, &recordings, |cmd| cmd.wait_sync(guest(0x20)));
    assert_eq!(
        recordings.submit_prepare_async(&[again], &mut io).unwrap(),
        vec![again]
    );
    assert!(io.waits.is_empty());
    assert!(io.log.iter().any(|entry| entry == "defer"));
    assert!(io.log.iter().all(|entry| !entry.starts_with("wait")));
}
