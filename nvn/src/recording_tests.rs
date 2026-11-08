use std::collections::HashMap;
use std::sync::Arc;

use super::Recordings;
use crate::command::{CommandBuffer, MemoryKind, MIN_COMMAND_MEMORY, MIN_CONTROL_MEMORY};
use crate::record::{
    encoded_len, Barrier, BindHandles, Body, CommandHandle, Error, GuestAddr, JumpTarget, Operand,
    PushConstants, SyncState, SYNC_MAGIC,
};
use crate::recording::SubmitIo;

fn guest(value: u64) -> GuestAddr {
    GuestAddr::new(value)
}

fn barrier() -> Body {
    Body::Barrier(Barrier { bits: 1 })
}

fn sync_state(fenced: u32, fence: u64) -> SyncState {
    SyncState {
        magic: SYNC_MAGIC,
        fenced,
        fence,
    }
}

fn record(
    cmd: &mut CommandBuffer,
    recordings: &Recordings,
    emit: impl FnOnce(&mut CommandBuffer),
) -> CommandHandle {
    cmd.begin_recording(|_, _| {});
    emit(cmd);
    cmd.end_recording(recordings, |_, _| {}).unwrap()
}

fn with_control(base: u64, size: u64) -> (Recordings, CommandBuffer) {
    let recordings = Recordings::new();
    let mut cmd = CommandBuffer::new();
    cmd.initialize(guest(1));
    cmd.add_command_memory(Some(guest(0x1000)), 0, 1 << 20);
    cmd.add_control_memory(&recordings, guest(base), size);
    (recordings, cmd)
}

fn bind_word(records: &[Body]) -> u64 {
    for record in records {
        if let Body::BindTex(bind) = record {
            return match &bind.handles {
                Operand::Deferred { captured, .. } | Operand::Immediate(captured) => captured[0],
            };
        }
    }
    panic!("recording has no texture bind");
}

struct Mem {
    log: Vec<String>,
    handles: HashMap<u64, Vec<u64>>,
    bytes: HashMap<u64, Vec<u8>>,
    syncs: HashMap<u64, SyncState>,
    done: u64,
    defer: bool,
    fail_wait: bool,
    waits: Vec<u64>,
    on_wait: Option<Box<dyn FnMut() -> Result<(), Error>>>,
}

impl Mem {
    fn new() -> Self {
        Self {
            log: Vec::new(),
            handles: HashMap::new(),
            bytes: HashMap::new(),
            syncs: HashMap::new(),
            done: 0,
            defer: false,
            fail_wait: false,
            waits: Vec::new(),
            on_wait: None,
        }
    }
}

impl SubmitIo for Mem {
    fn read_handles(&mut self, source: GuestAddr, count: usize) -> Result<Vec<u64>, Error> {
        self.log.push("read-handles".to_string());
        let values = self
            .handles
            .get(&source.value())
            .ok_or(Error::InvalidDeferred)?;
        if values.len() < count {
            return Err(Error::InvalidDeferred);
        }
        Ok(values[..count].to_vec())
    }

    fn read_bytes(&mut self, source: GuestAddr, len: usize) -> Result<Vec<u8>, Error> {
        self.log.push("read-bytes".to_string());
        let bytes = self
            .bytes
            .get(&source.value())
            .ok_or(Error::InvalidDeferred)?;
        if bytes.len() < len {
            return Err(Error::InvalidDeferred);
        }
        Ok(bytes[..len].to_vec())
    }

    fn read_sync(&mut self, sync: GuestAddr) -> Result<SyncState, Error> {
        self.log.push("read-sync".to_string());
        self.syncs
            .get(&sync.value())
            .copied()
            .ok_or(Error::InvalidSync)
    }

    fn fence_done(&mut self) -> u64 {
        self.done
    }

    fn wait_fence(&mut self, target: u64) -> Result<(), Error> {
        self.log.push(format!("wait {target}"));
        self.waits.push(target);
        if let Some(mut hook) = self.on_wait.take() {
            let result = hook();
            self.on_wait = Some(hook);
            result?;
        }
        if self.fail_wait {
            Err(Error::FenceWait)
        } else {
            Ok(())
        }
    }

    fn defer_wait(&mut self, _handles: &[CommandHandle], _target: u64) -> bool {
        self.log.push("defer".to_string());
        self.defer
    }
}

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
                assert_eq!(*source, guest(0x100));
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

#[test]
fn async_clone_preserves_values_already_resolved_for_an_in_flight_replay() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| {
        cmd.bind_textures_deferred(0, 0, guest(0x100), &[1]);
    });
    let mut io = Mem::new();
    io.handles.insert(0x100, vec![1]);
    assert_eq!(
        recordings.submit_prepare_async(&[handle], &mut io).unwrap(),
        vec![handle]
    );
    io.handles.insert(0x100, vec![2]);
    let cloned = recordings.submit_prepare_async(&[handle], &mut io).unwrap();
    assert_ne!(cloned[0], handle);
    assert!(!recordings.handle_live(cloned[0]));
    assert_eq!(bind_word(&recordings.recording(handle).unwrap()), 1);
    assert_eq!(bind_word(&recordings.recording(cloned[0]).unwrap()), 2);
}

#[test]
fn recording_without_deferred_operands_is_shared_while_it_is_in_flight() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| cmd.emit(barrier()));
    let mut io = Mem::new();
    recordings.submit_prepare_async(&[handle], &mut io).unwrap();
    assert_eq!(
        recordings.submit_prepare_async(&[handle], &mut io).unwrap(),
        vec![handle]
    );
    assert!(recordings.handle_live(handle));
}

#[test]
fn sync_prepare_leaves_deferred_unknown_so_a_later_async_submit_clones() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| {
        cmd.bind_textures_deferred(0, 0, guest(0x100), &[1]);
    });
    let mut io = Mem::new();
    io.handles.insert(0x100, vec![1]);
    recordings.submit_prepare(&[handle], &mut io).unwrap();
    io.handles.insert(0x100, vec![2]);
    let cloned = recordings.submit_prepare_async(&[handle], &mut io).unwrap();
    assert_ne!(cloned[0], handle);
    assert_eq!(bind_word(&recordings.recording(handle).unwrap()), 1);
    assert_eq!(bind_word(&recordings.recording(cloned[0]).unwrap()), 2);
}

#[test]
fn one_submit_clones_each_use_of_an_in_flight_deferred_recording() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| {
        cmd.bind_textures_deferred(0, 0, guest(0x100), &[1]);
    });
    let mut io = Mem::new();
    io.handles.insert(0x100, vec![1]);
    recordings.submit_prepare_async(&[handle], &mut io).unwrap();
    io.handles.insert(0x100, vec![2]);
    let cloned = recordings
        .submit_prepare_async(&[handle, handle], &mut io)
        .unwrap();
    assert_ne!(cloned[0], handle);
    assert_ne!(cloned[1], handle);
    assert_ne!(cloned[0], cloned[1]);
    assert_eq!(bind_word(&recordings.recording(handle).unwrap()), 1);
    assert_eq!(bind_word(&recordings.recording(cloned[0]).unwrap()), 2);
    assert_eq!(bind_word(&recordings.recording(cloned[1]).unwrap()), 2);
}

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

#[test]
fn call_depth_over_16_is_rejected_and_nested_deferred_operands_count() {
    let (recordings, mut cmd) = with_control(0x8000, 1 << 20);
    let mut handles = Vec::new();
    for _ in 0..18 {
        handles.push(record(&mut cmd, &recordings, |_| {}));
    }
    for index in 0..17 {
        recordings
            .testing_insert_before_end(
                handles[index],
                Body::Call(JumpTarget {
                    target: guest(handles[index + 1].value()),
                }),
            )
            .unwrap();
    }
    let mut io = Mem::new();
    assert_eq!(
        recordings.submit_prepare_async(&[handles[0]], &mut io),
        Err(Error::CallDepth)
    );
    assert_eq!(recordings.submit_count(), 0);

    let callee = record(&mut cmd, &recordings, |cmd| {
        cmd.bind_textures_deferred(0, 0, guest(0x100), &[1]);
    });
    let caller = record(&mut cmd, &recordings, |_| {});
    recordings
        .testing_insert_before_end(
            caller,
            Body::Call(JumpTarget {
                target: guest(callee.value()),
            }),
        )
        .unwrap();
    io.handles.insert(0x100, vec![6]);
    assert_eq!(
        recordings.submit_prepare_async(&[caller], &mut io).unwrap(),
        vec![caller]
    );
    assert_eq!(bind_word(&recordings.recording(callee).unwrap()), 6);
    io.handles.insert(0x100, vec![8]);
    let cloned = recordings.submit_prepare_async(&[caller], &mut io).unwrap();
    assert_ne!(cloned[0], caller);
    assert_eq!(bind_word(&recordings.recording(callee).unwrap()), 8);
}

#[test]
fn zero_count_deferred_bind_does_not_force_a_clone() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    let handle = record(&mut cmd, &recordings, |cmd| {
        cmd.emit(Body::BindTex(BindHandles {
            stage: 0,
            first: 0,
            count: 0,
            handles: Operand::Deferred {
                source: guest(0x100),
                captured: [0; 32],
            },
        }));
    });
    let mut io = Mem::new();
    io.handles.insert(0x100, vec![1]);
    recordings.submit_prepare_async(&[handle], &mut io).unwrap();
    assert_eq!(
        recordings.submit_prepare_async(&[handle], &mut io).unwrap(),
        vec![handle]
    );
    assert!(io.log.iter().all(|entry| entry != "read-handles"));
}

#[test]
fn deferred_push_keeps_the_source_and_ignores_record_time_bytes() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    cmd.begin_recording(|_, _| {});
    cmd.push_constants_deferred(false, 8, 0x104, guest(0x50), 6);
    cmd.push_constants(false, 0, 0x104, &[1, 0, 0, 0]);
    assert_eq!(cmd.recorded().len(), 2);
    let handle = cmd.end_recording(&recordings, |_, _| {}).unwrap();
    match &recordings.recording(handle).unwrap()[1] {
        Body::PushConst(push) => {
            assert_eq!(push.table, 0);
            assert_eq!(push.offset, 4);
            assert_eq!(push.bytes, 4);
            match &push.words {
                Operand::Deferred { source, captured } => {
                    assert_eq!(*source, guest(0x50));
                    assert_eq!(captured[0], 0);
                }
                Operand::Immediate(_) => panic!("push captured its bytes at record time"),
            }
        }
        other => panic!("{other:?}"),
    }
    let mut io = Mem::new();
    io.bytes.insert(0x50, vec![0x78, 0, 0, 0]);
    recordings.submit_prepare(&[handle], &mut io).unwrap();
    match &recordings.recording(handle).unwrap()[1] {
        Body::PushConst(PushConstants {
            words: Operand::Deferred { captured, .. },
            ..
        }) => {
            assert_eq!(captured[0], 0x78);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn hardware_usage_follows_the_driver_adjustment_and_inlining_uses_record_bytes() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    cmd.add_command_memory(Some(guest(1)), 0, 8);
    cmd.begin_recording(|_, _| {});
    assert_eq!(cmd.command_memory_used(), 0);
    cmd.push_constants(false, 0, 0, &[1, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(cmd.command_memory_used(), 8);
    assert_eq!(cmd.command_memory_free(), 0);
    cmd.add_command_memory(Some(guest(1)), 0, 1 << 20);
    cmd.begin_recording(|_, _| {});
    cmd.push_constants(false, 0, 0, &[1, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(cmd.command_memory_used(), 16);
    let push_bytes = encoded_len(&cmd.recorded()[1]);
    assert_eq!(push_bytes, 40);
    let source = cmd.end_recording(&recordings, |_, _| {}).unwrap();
    assert_eq!(cmd.command_memory_used(), 16);
    assert_eq!(recordings.handle_bytes(source), 8 + push_bytes + 8);

    cmd.add_command_memory(Some(guest(1)), 0, 1 << 20);
    cmd.begin_recording(|_, _| {});
    cmd.call_commands(&recordings, &[source]).unwrap();
    assert_eq!(cmd.command_memory_used(), push_bytes);
    cmd.wait_sync(guest(0x20));
    assert_eq!(cmd.command_memory_used(), push_bytes);
    cmd.bind_textures(0, 0, &[1, 2]);
    assert_eq!(cmd.command_memory_used(), push_bytes + 24);
    cmd.bind_images(0, 0, &[1, 2]);
    assert_eq!(cmd.command_memory_used(), push_bytes + 24 + 32);
    let before = cmd.recorded().len();
    cmd.bind_textures(0, 0, &[0; 33]);
    assert_eq!(cmd.recorded().len(), before);

    cmd.add_command_memory(Some(guest(1)), 0, 1 << 20);
    cmd.begin_recording(|_, _| {});
    cmd.push_constants(false, 0, 0, &[9, 0, 0, 0]);
    assert_eq!(cmd.command_memory_used(), 12);
    cmd.begin_recording(|_, _| {});
    assert_eq!(cmd.command_memory_used(), 12);
    let restarted = cmd.end_recording(&recordings, |_, _| {}).unwrap();
    assert_eq!(
        recordings.recording(restarted).unwrap(),
        vec![Body::Begin, Body::End]
    );
    assert_eq!(recordings.handle_bytes(restarted), 16);
}

#[test]
fn a_jump_left_in_the_recording_is_rejected() {
    let (recordings, mut cmd) = with_control(0x8000, 4096);
    cmd.begin_recording(|_, _| {});
    cmd.emit(Body::Jump(JumpTarget {
        target: guest(0x30),
    }));
    assert_eq!(
        cmd.end_recording(&recordings, |_, _| {}),
        Err(Error::Corrupt)
    );
}
