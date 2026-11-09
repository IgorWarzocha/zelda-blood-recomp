use super::{Call, EndOwner, Place, Recorder};
use crate::Error;

#[test]
fn another_buffer_drains_the_live_buffer_first() {
    let mut recorder = Recorder::with_capacity(32);
    let live = recorder.begin().unwrap();
    recorder.record(live, Call::Draw(1)).unwrap();
    recorder.record(live + 1, Call::Draw(2)).unwrap();
    let executed = recorder.executed();
    assert_eq!(&executed[0].call, &Call::Draw(1));
    assert_eq!(executed[0].place, Place::Recorder);
    assert_eq!(&executed[1].call, &Call::Draw(2));
    assert_eq!(executed[1].place, Place::Caller);
}

#[test]
fn a_wrapping_packet_is_preceded_by_a_pad() {
    let mut recorder = Recorder::with_capacity(32);
    let live = recorder.begin().unwrap();
    for id in 0..7 {
        recorder.record_sized(live, Call::Marker(id), 3).unwrap();
    }
    recorder.end().unwrap();
    let live = recorder.begin().unwrap();
    recorder.record_sized(live, Call::Marker(99), 4).unwrap();
    recorder.end().unwrap();
    assert_eq!(recorder.pads(), 1);
    assert_eq!(recorder.pad_words(), 4);
    let markers: Vec<_> = recorder
        .executed()
        .iter()
        .filter_map(|item| match &item.call {
            Call::Marker(id) => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(markers, vec![0, 1, 2, 3, 4, 5, 6, 99]);
}

#[test]
fn the_ring_refuses_an_oversized_packet_and_a_full_ring() {
    let mut recorder = Recorder::with_capacity(32);
    let live = recorder.begin().unwrap();
    assert_eq!(
        recorder.record_sized(live, Call::Marker(1), 8),
        Err(Error::PacketTooLarge)
    );
    for _ in 0..4 {
        recorder.record_sized(live, Call::Marker(2), 7).unwrap();
    }
    assert_eq!(
        recorder.record_sized(live, Call::Marker(3), 7),
        Err(Error::RingFull)
    );
}

#[test]
fn the_recorder_ends_its_own_buffer_and_the_caller_ends_any_other() {
    let mut recorder = Recorder::with_capacity(32);
    let live = recorder.begin().unwrap();
    recorder.record(live, Call::Marker(1)).unwrap();
    assert_eq!(recorder.end_command_buffer(live, 7), Ok(EndOwner::Recorder));
    assert_eq!(
        recorder
            .executed()
            .iter()
            .map(|item| item.call.clone())
            .collect::<Vec<_>>(),
        vec![Call::Marker(1), Call::Crumb(7), Call::End { crumb: 0 }]
    );
    assert!(
        recorder
            .executed()
            .iter()
            .all(|item| item.place == Place::Recorder)
    );

    recorder.set_recorder_ends(false);
    let live = recorder.begin().unwrap();
    recorder.record(live, Call::Marker(2)).unwrap();
    assert_eq!(recorder.end_command_buffer(live, 4), Ok(EndOwner::Caller));
    let executed = recorder.executed();
    let tail = &executed[executed.len() - 2..];
    assert_eq!(&tail[0].call, &Call::Marker(2));
    assert_eq!(&tail[1].call, &Call::Crumb(4));
    assert_eq!(tail[1].place, Place::Caller);
}
