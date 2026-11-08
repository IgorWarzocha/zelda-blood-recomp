use super::{
    aftermath, Recorder, RingCapacity, Sample, Trigger, AT_FRAME_CAP, DEFAULT_SPIKE, SPIKE_GAP,
};
use crate::perf::{CountKind, PerfCounts, WAIT_KINDS};
use crate::{Error, HostNanos, PresentFrame};

fn sample(frame: u64, at: u64, interval: u64) -> Sample {
    Sample {
        frame: PresentFrame::new(frame),
        at: HostNanos::new(at),
        interval: HostNanos::new(interval),
        blocked: [HostNanos::new(frame); WAIT_KINDS],
        submits: frame as u32,
        passes: 1,
        draws: 2,
        draws_seen: 3,
        clears: 4,
        copies: 5,
        dispatches: 6,
        shaders_translated: 7,
        counts: PerfCounts::new().set(CountKind::TextureUploads, frame),
    }
}

fn quiet() -> Recorder {
    let mut recorder = Recorder::new(RingCapacity::new(64).unwrap());
    recorder.set_spike(HostNanos::new(0));
    recorder
}

fn finish(recorder: &mut Recorder, frame: &mut u64, at: u64) {
    let end = *frame + aftermath(recorder.capacity());
    while *frame < end {
        *frame += 1;
        recorder.record(sample(*frame, at, 1_000_000));
    }
}

#[test]
fn operator_beats_a_spike_and_a_held_key_does_not_repeat() {
    let mut recorder = Recorder::new(RingCapacity::new(64).unwrap());
    recorder.set_spike(DEFAULT_SPIKE);
    let mut frame = 0_u64;
    for _ in 0..30 {
        frame += 1;
        recorder.record(sample(frame, 1_000, 1_000_000));
    }
    recorder.set_operator_key(true);
    frame += 1;
    let slow = DEFAULT_SPIKE.get() + 1;
    recorder.record(sample(frame, 1_000, slow));
    assert_eq!(recorder.pending_trigger(), Some(Trigger::Operator));
    finish(&mut recorder, &mut frame, 1_000);
    let dump = recorder.take_dump().unwrap();
    assert_eq!(dump.why, Trigger::Operator);
    assert_eq!(dump.trigger_frame.get(), 31);
    assert_eq!(dump.trigger_interval.get(), slow);
    assert_eq!(dump.samples.first().unwrap().frame.get(), 1);
    assert_eq!(dump.samples.last().unwrap().frame.get(), frame);
    assert!(dump.samples.iter().any(|sample| sample.frame.get() == 31));

    recorder.record(sample(frame + 1, 1_000, slow));
    assert_eq!(
        recorder.pending_trigger(),
        Some(Trigger::Spike {
            interval: HostNanos::new(slow)
        })
    );

    let mut later = quiet();
    later.set_operator_key(true);
    later.record(sample(1, 0, 1));
    later.record(sample(2, 0, 1));
    assert_eq!(later.pending_trigger(), Some(Trigger::Operator));
    let mut held = 1_u64;
    finish(&mut later, &mut held, 0);
    assert!(later.take_dump().is_some());
    later.record(sample(held + 1, 0, 1));
    assert!(later.pending_trigger().is_none());
    later.set_operator_key(false);
    later.record(sample(held + 2, 0, 1));
    later.set_operator_key(true);
    later.record(sample(held + 3, 0, 1));
    assert_eq!(later.pending_trigger(), Some(Trigger::Operator));
}

#[test]
fn spikes_wait_for_thirty_records_a_strict_threshold_and_the_gap() {
    let mut recorder = Recorder::new(RingCapacity::new(64).unwrap());
    let threshold = HostNanos::new(50_000_000);
    recorder.set_spike(threshold);
    let mut frame = 0_u64;
    for _ in 0..30 {
        frame += 1;
        recorder.record(sample(frame, 0, threshold.get() + 1));
    }
    assert!(recorder.pending_trigger().is_none());
    frame += 1;
    recorder.record(sample(frame, 0, threshold.get()));
    assert!(recorder.pending_trigger().is_none());
    frame += 1;
    recorder.record(sample(frame, 0, threshold.get() + 1));
    assert!(matches!(
        recorder.pending_trigger(),
        Some(Trigger::Spike { .. })
    ));
    finish(&mut recorder, &mut frame, 0);
    assert!(recorder.take_dump().is_some());

    frame += 1;
    recorder.record(sample(frame, SPIKE_GAP.get() - 1, threshold.get() + 1));
    assert!(recorder.pending_trigger().is_none());
    frame += 1;
    recorder.record(sample(frame, SPIKE_GAP.get(), threshold.get() + 1));
    assert!(matches!(
        recorder.pending_trigger(),
        Some(Trigger::Spike { .. })
    ));
}

#[test]
fn an_at_frame_arms_once_and_the_list_stops_at_sixteen() {
    let mut recorder = quiet();
    for frame in 10..(10 + AT_FRAME_CAP as u64) {
        recorder.add_at_frame(PresentFrame::new(frame)).unwrap();
    }
    assert_eq!(
        recorder.add_at_frame(PresentFrame::new(10 + AT_FRAME_CAP as u64)),
        Err(Error::AtListFull)
    );
    for frame in 1..10 {
        recorder.record(sample(frame, frame, 1));
        assert!(recorder.pending_trigger().is_none());
    }
    recorder.record(sample(10, 10, 1));
    assert_eq!(
        recorder.pending_trigger(),
        Some(Trigger::AtFrame(PresentFrame::new(10)))
    );
    recorder.record(sample(11, 11, 1));
    assert_eq!(
        recorder.pending_trigger(),
        Some(Trigger::AtFrame(PresentFrame::new(10)))
    );
}

#[test]
fn the_dump_queue_keeps_the_four_newest_snapshots() {
    let mut recorder = Recorder::new(RingCapacity::new(64).unwrap());
    recorder.set_spike(DEFAULT_SPIKE);
    let mut frame = 0_u64;
    for _ in 0..30 {
        frame += 1;
        recorder.record(sample(frame, 0, 1_000_000));
    }
    let mut at = 0_u64;
    for _ in 0..5 {
        frame += 1;
        recorder.record(sample(frame, at, DEFAULT_SPIKE.get() + 1));
        finish(&mut recorder, &mut frame, at);
        at += SPIKE_GAP.get();
    }
    assert_eq!(recorder.take_dump().unwrap().trigger_frame.get(), 48);
    assert_eq!(recorder.take_dump().unwrap().trigger_frame.get(), 65);
    assert_eq!(recorder.take_dump().unwrap().trigger_frame.get(), 82);
    assert_eq!(recorder.take_dump().unwrap().trigger_frame.get(), 99);
    assert!(recorder.take_dump().is_none());
}
