use super::support::{barrier, guest, record, with_control, Mem};
use crate::command::{CommandBuffer, MemoryKind, MIN_COMMAND_MEMORY, MIN_CONTROL_MEMORY};
use crate::record::{Body, CommandHandle, Error, Operand};
use crate::recording::Recordings;

#[test]
fn finished_handle_outlives_finalize_and_reinitialize() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    assert!(recordings.handle_live(handle));
    cmd.finalize();
    assert_eq!(cmd.magic(), 0);
    assert!(recordings.handle_live(handle));
    cmd.initialize(guest(4));
    assert_eq!(cmd.device(), guest(4));
    assert!(recordings.handle_live(handle));
    assert!(recordings.handle_bytes(handle) > 16);
}

#[test]
fn finalize_while_recording_keeps_the_flag_and_drops_the_buffer() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    cmd.begin_recording(|_, _| {});
    cmd.finalize();
    assert!(cmd.is_recording());
    assert_eq!(
        cmd.end_recording(&recordings, |_, _| {}),
        Err(Error::NotRecording)
    );
}

#[test]
fn adding_control_memory_again_drops_only_overlapping_copies() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    cmd.add_control_memory(&recordings, guest(0x9000), 128);
    assert!(recordings.handle_live(handle));
    cmd.add_control_memory(&recordings, guest(0x8000), 128);
    assert!(!recordings.handle_live(handle));
    assert_eq!(recordings.recording(handle), Err(Error::NotLive));
}

#[test]
fn in_flight_copy_stays_readable_until_a_later_async_prepare_sweeps_it() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    let mut io = Mem::new();
    recordings.submit_prepare_async(&[handle], &mut io).unwrap();
    cmd.add_control_memory(&recordings, guest(0x8000), 128);
    assert!(!recordings.handle_live(handle));
    assert!(recordings.recording(handle).is_ok());
    recordings.note_replayed(1);
    let other = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    recordings.submit_prepare(&[other], &mut io).unwrap();
    assert!(recordings.recording(handle).is_ok());
    recordings.submit_prepare_async(&[], &mut io).unwrap();
    assert_eq!(recordings.recording(handle), Err(Error::NotLive));
}

#[test]
fn release_stops_at_the_last_byte_of_the_range() {
    let (recordings, mut cmd) = with_control(0x1_0000, 64);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    cmd.add_control_memory(&recordings, guest(0), 0x1_0000);
    assert!(recordings.handle_live(handle));
    cmd.add_control_memory(&recordings, guest(0x1_0000), 1);
    assert!(!recordings.handle_live(handle));
}

#[test]
fn copy_recorded_with_no_control_memory_is_not_in_a_releasable_range() {
    let recordings = Recordings::new();
    let mut cmd = CommandBuffer::new();
    cmd.initialize(guest(1));
    cmd.add_command_memory(Some(guest(1)), 0, 1000);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    cmd.add_control_memory(&recordings, guest(0), 0x1000);
    assert!(recordings.handle_live(handle));
    assert!(recordings.handle_bytes(handle) > 0);
}

#[test]
fn recordings_past_the_control_budget_share_its_first_byte() {
    let (recordings, mut cmd) = with_control(0x4000, 256);
    let mut handles = Vec::new();
    for _ in 0..5 {
        handles.push(record(&mut cmd, &recordings, |cmd| cmd.emit(barrier())));
    }
    assert_eq!(cmd.control_memory_used(), 256);
    assert_eq!(cmd.control_memory_free(), 0);
    cmd.add_control_memory(&recordings, guest(0x4000 + 64), 1);
    assert!(recordings.handle_live(handles[0]));
    assert!(!recordings.handle_live(handles[1]));
    assert!(recordings.handle_live(handles[4]));
    cmd.add_control_memory(&recordings, guest(0x4000), 1);
    assert!(!recordings.handle_live(handles[0]));
    assert!(!recordings.handle_live(handles[4]));
}

#[test]
fn control_callback_tags_the_copy_with_the_memory_it_adds() {
    let recordings = Recordings::new();
    let mut cmd = CommandBuffer::new();
    cmd.initialize(guest(1));
    cmd.add_command_memory(Some(guest(1)), 0, 1000);
    cmd.set_memory_callback(Some(guest(0x50)));
    cmd.begin_recording(|_, _| {});
    cmd.emit(barrier());
    let handle = cmd
        .end_recording(&recordings, |cmd, request| {
            assert_eq!(request.kind, MemoryKind::Control);
            assert_eq!(request.min_size, MIN_CONTROL_MEMORY);
            cmd.add_control_memory(&recordings, guest(0x8000), 256);
        })
        .unwrap();
    cmd.add_control_memory(&recordings, guest(0x9000), 64);
    assert!(recordings.handle_live(handle));
    cmd.add_control_memory(&recordings, guest(0x8000), 64);
    assert!(!recordings.handle_live(handle));
}

#[test]
fn finalize_reenables_a_disabled_memory_callback() {
    let mut cmd = CommandBuffer::new();
    cmd.initialize(guest(1));
    cmd.set_memory_callback(Some(guest(9)));
    cmd.set_command_memory_callback_enabled(false);
    let mut calls = 0;
    cmd.begin_recording(|_, _| calls += 1);
    assert_eq!(calls, 0);
    cmd.finalize();
    assert_eq!(cmd.memory_callback(), Some(guest(9)));
    cmd.begin_recording(|cmd, request| {
        calls += 1;
        assert_eq!(request.kind, MemoryKind::Command);
        assert_eq!(request.min_size, MIN_COMMAND_MEMORY);
        cmd.add_command_memory(Some(guest(1)), 0, 1000);
    });
    assert_eq!(calls, 1);
    assert_eq!(cmd.command_memory_size(), 1000);
}

#[test]
fn inline_keeps_deferred_binds_after_the_source_handle_is_released() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let source = record(&mut cmd, &recordings, |cmd| {
        cmd.bind_textures_deferred(1, 2, guest(0x100), &[7]);
    });
    cmd.begin_recording(|_, _| {});
    cmd.copy_commands(&recordings, &[source]).unwrap();
    let caller = cmd.end_recording(&recordings, |_, _| {}).unwrap();
    cmd.add_control_memory(&recordings, guest(0x8000), 1);
    assert!(!recordings.handle_live(source));
    assert!(recordings.handle_live(caller));
    let mut io = Mem::new();
    io.handles.insert(0x100, vec![9]);
    recordings.submit_prepare(&[caller], &mut io).unwrap();
    let records = recordings.recording(caller).unwrap();
    match &records[1] {
        Body::BindTex(bind) => match &bind.handles {
            Operand::Deferred { source, captured } => {
                assert_eq!(source, &guest(0x100));
                assert_eq!(captured[0], 9);
                assert_eq!(bind.stage, 1);
                assert_eq!(bind.first, 2);
            }
            Operand::Immediate(_) => panic!("deferred source was cleared"),
        },
        other => panic!("inlined bind missing: {other:?}"),
    }
}

#[test]
fn empty_inline_still_marks_the_source_used_by_the_current_submit() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let empty = record(&mut cmd, &recordings, |_| {});
    let kept = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    let mut io = Mem::new();
    recordings.submit_prepare_async(&[kept], &mut io).unwrap();
    cmd.begin_recording(|_, _| {});
    cmd.call_commands(&recordings, &[empty]).unwrap();
    cmd.add_control_memory(&recordings, guest(0x8000), 1);
    assert!(!recordings.handle_live(empty));
    assert!(recordings.recording(empty).is_ok());
}

#[test]
fn null_call_is_rejected_and_a_dead_handle_consumes_a_sync_submit_only() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    cmd.begin_recording(|_, _| {});
    let dead = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    assert_eq!(
        cmd.call_commands(&recordings, &[CommandHandle::new(0)]),
        Err(Error::NullHandle)
    );
    cmd.add_control_memory(&recordings, guest(0x8000), 4096);
    assert!(!recordings.handle_live(dead));
    let mut io = Mem::new();
    assert_eq!(
        recordings.submit_prepare_async(&[dead], &mut io),
        Err(Error::NotLive)
    );
    assert_eq!(recordings.submit_count(), 0);
    assert_eq!(
        recordings.submit_prepare(&[dead], &mut io),
        Err(Error::NotLive)
    );
    assert_eq!(recordings.submit_count(), 1);
}
