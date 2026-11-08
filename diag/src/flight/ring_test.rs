use super::{Recorder, RingCapacity, Sample, THUMB_RGBA_BYTES};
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

fn recorder() -> Recorder {
    let mut recorder = Recorder::new(RingCapacity::new(64).unwrap());
    recorder.set_spike(HostNanos::new(0));
    recorder
}

#[test]
fn the_ring_keeps_the_newest_capacity_and_returns_the_stored_sample() {
    let mut recorder = recorder();
    let first = sample(1, 10, 16_000_000);
    recorder.record(first);
    assert_eq!(recorder.get(0), Some(&first));
    assert_eq!(
        recorder.get(0).unwrap().counts.get(CountKind::TextureUploads),
        1
    );
    for frame in 2..=65 {
        recorder.record(sample(frame, frame * 16_000_000, 16_000_000));
    }
    assert_eq!(recorder.len(), 64);
    assert_eq!(recorder.recorded(), 65);
    assert_eq!(recorder.get(0).unwrap().frame.get(), 2);
    assert_eq!(recorder.get(63).unwrap().frame.get(), 65);
    assert!(recorder.pending_trigger().is_none());
}

fn paint(buf: &mut [u8], seed: u8) {
    for (index, byte) in buf.iter_mut().enumerate() {
        *byte = seed.wrapping_add(index as u8);
    }
}

#[test]
fn thumbnails_round_trip_until_the_present_leaves_the_ring() {
    let mut recorder = recorder();
    recorder.record(sample(1, 0, 1));
    let mut rgba = vec![0_u8; THUMB_RGBA_BYTES];
    paint(&mut rgba, 9);
    assert_eq!(
        recorder.store_thumbnail(PresentFrame::new(2), &rgba),
        Err(Error::ThumbnailMissing)
    );
    recorder
        .store_thumbnail(PresentFrame::new(1), &rgba)
        .unwrap();
    let mut short = [0_u8; 4];
    assert_eq!(
        recorder.read_thumbnail(PresentFrame::new(1), &mut short),
        Err(Error::ThumbnailSize)
    );
    let mut out = vec![0_u8; THUMB_RGBA_BYTES];
    recorder
        .read_thumbnail(PresentFrame::new(1), &mut out)
        .unwrap();
    assert_eq!(out, rgba);

    paint(&mut rgba, 4);
    assert_eq!(
        recorder.store_thumbnail(PresentFrame::new(1), &rgba[..rgba.len() - 1]),
        Err(Error::ThumbnailSize)
    );
    recorder
        .store_thumbnail(PresentFrame::new(1), &rgba)
        .unwrap();
    recorder
        .read_thumbnail(PresentFrame::new(1), &mut out)
        .unwrap();
    assert_eq!(out, rgba);

    for frame in 2..=65 {
        recorder.record(sample(frame, frame, 1));
    }
    assert_eq!(
        recorder.read_thumbnail(PresentFrame::new(1), &mut out),
        Err(Error::ThumbnailMissing)
    );
}
