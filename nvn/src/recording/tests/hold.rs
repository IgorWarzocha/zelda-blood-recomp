use super::support::{bind_word, guest, record, sync_state, with_control, Mem};
use crate::command::CommandBuffer;
use crate::record::{encoded_len, Error};
use crate::recording::Recordings;
use std::sync::Arc;

#[test]
fn cpu_wait_resolves_a_private_copy_made_before_the_source_can_be_released() {
    let recordings = Arc::new({
        let (recordings, _) = with_control(0x8000, 4096);
        recordings
    });
    let mut cmd = CommandBuffer::new();
    cmd.initialize(guest(1));
    cmd.add_command_memory(Some(guest(1)), 0, 1 << 20);
    cmd.add_control_memory(&recordings, guest(0x8000), 4096);
    let handle = record(&mut cmd, &recordings, |cmd| {
        cmd.wait_sync(guest(0x20));
        cmd.bind_textures_deferred(0, 0, guest(0x100), &[1]);
    });
    let mut io = Mem::new();
    io.syncs.insert(0x20, sync_state(1, 8));
    io.handles.insert(0x100, vec![4]);
    let recordings_for_wait = Arc::clone(&recordings);
    io.on_wait = Some(Box::new(move || {
        let mut other = CommandBuffer::new();
        other.add_control_memory(&recordings_for_wait, guest(0x8000), 1);
        Ok(())
    }));
    let replay = recordings.submit_prepare_async(&[handle], &mut io).unwrap();
    assert_ne!(replay[0], handle);
    assert!(!recordings.handle_live(handle));
    assert_eq!(recordings.recording(handle), Err(Error::NotLive));
    assert!(!recordings.handle_live(replay[0]));
    assert_eq!(bind_word(&recordings.recording(replay[0]).unwrap()), 4);
    assert_eq!(io.log[0], "read-sync");
    assert!(
        io.log.iter().position(|entry| entry == "wait 8")
            < io.log.iter().position(|entry| entry == "read-handles")
    );
}

#[test]
fn private_copy_is_inserted_after_the_sweep_and_freed_by_the_next_one() {
    let recordings = Arc::new({
        let (recordings, _) = with_control(0x8000, 4096);
        recordings
    });
    let mut cmd = CommandBuffer::new();
    cmd.initialize(guest(1));
    cmd.add_command_memory(Some(guest(1)), 0, 1 << 20);
    cmd.add_control_memory(&recordings, guest(0x8000), 4096);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.wait_sync(guest(0x20)));
    let mut io = Mem::new();
    io.syncs.insert(0x20, sync_state(1, 3));
    let during_wait = Arc::clone(&recordings);
    io.on_wait = Some(Box::new(move || {
        during_wait.note_replayed(u64::MAX);
        Ok(())
    }));
    let replay = recordings.submit_prepare_async(&[handle], &mut io).unwrap();
    assert!(recordings.recording(replay[0]).is_ok());
    recordings
        .submit_prepare_async(&[], &mut Mem::new())
        .unwrap();
    assert_eq!(recordings.recording(replay[0]), Err(Error::NotLive));
}

#[test]
fn failed_visibility_wait_does_not_assign_a_submit_number() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.wait_sync(guest(0x20)));
    let mut io = Mem::new();
    io.syncs.insert(0x20, sync_state(1, 3));
    io.fail_wait = true;
    assert_eq!(
        recordings.submit_prepare_async(&[handle], &mut io),
        Err(Error::FenceWait)
    );
    assert_eq!(recordings.submit_count(), 0);
    assert!(recordings.handle_live(handle));
    assert_eq!(
        recordings.handle_bytes(handle),
        recordings
            .recording(handle)
            .map(|records| { records.iter().map(encoded_len).sum() })
            .unwrap()
    );
}

#[test]
fn asynchronous_prepare_cannot_reenter_while_a_wait_is_running() {
    let recordings = Arc::new(Recordings::new());
    let mut cmd = CommandBuffer::new();
    cmd.initialize(guest(1));
    cmd.add_command_memory(Some(guest(1)), 0, 1000);
    cmd.add_control_memory(&recordings, guest(0x8000), 256);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.wait_sync(guest(0x20)));
    let mut io = Mem::new();
    io.syncs.insert(0x20, sync_state(1, 3));
    let nested = Arc::clone(&recordings);
    io.on_wait = Some(Box::new(move || {
        let mut quiet = Mem::new();
        nested.submit_prepare_async(&[], &mut quiet).map(|_| ())
    }));
    assert_eq!(
        recordings.submit_prepare_async(&[handle], &mut io),
        Err(Error::RecursivePrepare)
    );
    assert_eq!(recordings.submit_count(), 0);
}
