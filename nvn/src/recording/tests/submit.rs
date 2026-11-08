use super::support::{barrier, bind_word, guest, record, with_control, Mem};
use crate::record::{encoded_len, BindHandles, Body, Error, JumpTarget, Operand, PushConstants};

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
