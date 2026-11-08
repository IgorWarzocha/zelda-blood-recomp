use super::{
    CountKind, FrameWaits, Overlay, Timing, WaitKind, BINS, BIN_NS, OVER_100_NS, OVER_25_NS,
    OVER_50_NS, PERIOD_NS, WAIT_KINDS,
};
use crate::{HostNanos, PresentFrame};

fn present(frame: u64, interval: u64) -> FrameWaits {
    FrameWaits {
        frame: PresentFrame::new(frame),
        interval: HostNanos::new(interval),
        waits: [HostNanos::new(0); WAIT_KINDS],
        replay: HostNanos::new(0),
    }
}

fn arm(timing: &mut Timing) {
    timing.note_present(present(0, 0));
}

#[test]
fn first_present_starts_the_period_and_is_not_a_frame() {
    let mut timing = Timing::new(Overlay::Full);
    timing.note_present(present(1, 5_000_000));
    timing.note_present(present(2, 10_000_000));
    let summary = timing.summary();
    assert_eq!(summary.frames, 1);
    assert_eq!(summary.mean_interval.get(), 10_000_000);
    assert_eq!(timing.last_frame().unwrap().frame.get(), 2);
    assert_eq!(timing.overlay(), Overlay::Full);
}

#[test]
fn histogram_edges_and_one_percent_low_follow_ft_report() {
    let mut fast = Timing::new(Overlay::Off);
    arm(&mut fast);
    fast.note_present(present(1, BIN_NS - 1));
    assert_eq!(fast.summary().low_1pct.get(), BIN_NS);

    let mut next = Timing::new(Overlay::Off);
    arm(&mut next);
    next.note_present(present(1, BIN_NS));
    assert_eq!(next.summary().low_1pct.get(), BIN_NS * 2);

    let mut top = Timing::new(Overlay::Off);
    arm(&mut top);
    top.note_present(present(1, (BINS as u64 - 1) * BIN_NS));
    assert_eq!(top.summary().low_1pct.get(), (BINS as u64) * BIN_NS);

    let mut below = Timing::new(Overlay::Off);
    arm(&mut below);
    below.note_present(present(1, (BINS as u64 - 1) * BIN_NS - 1));
    assert_eq!(below.summary().low_1pct.get(), (BINS as u64 - 1) * BIN_NS);

    let mut mixed = Timing::new(Overlay::Off);
    arm(&mut mixed);
    for frame in 1..=100 {
        mixed.note_present(present(frame, 1));
    }
    mixed.note_present(present(101, (BINS as u64) * BIN_NS));
    assert_eq!(mixed.summary().frames, 101);
    assert_eq!(mixed.summary().low_1pct.get(), BIN_NS);
}

#[test]
fn slow_thresholds_are_strict_and_worst_keeps_five_descending() {
    let mut timing = Timing::new(Overlay::Off);
    arm(&mut timing);
    timing.note_present(present(1, OVER_25_NS));
    assert_eq!(timing.summary().over_25ms, 0);
    assert!(timing.summary().worst[0].is_none());

    timing.note_present(present(2, OVER_25_NS + 1));
    timing.note_present(present(3, OVER_50_NS + 1));
    timing.note_present(present(4, OVER_100_NS + 1));
    let summary = timing.summary();
    assert_eq!(summary.over_25ms, 3);
    assert_eq!(summary.over_50ms, 2);
    assert_eq!(summary.over_100ms, 1);
    assert_eq!(
        summary.mean_interval.get(),
        (OVER_25_NS + (OVER_25_NS + 1) + (OVER_50_NS + 1) + (OVER_100_NS + 1)) / 4
    );

    let mut worst = Timing::new(Overlay::Off);
    arm(&mut worst);
    let intervals = [
        30_000_000,
        80_000_000,
        40_000_000,
        90_000_000,
        26_000_000,
        70_000_000,
        OVER_25_NS,
    ];
    for (index, interval) in intervals.iter().copied().enumerate() {
        worst.note_present(present((index + 1) as u64, interval));
    }
    let kept: Vec<_> = worst
        .summary()
        .worst
        .iter()
        .map(|frame| frame.map(|frame| frame.frame.get()))
        .collect();
    assert_eq!(kept, vec![Some(4), Some(2), Some(6), Some(3), Some(1)]);

    let mut ties = Timing::new(Overlay::Off);
    arm(&mut ties);
    for frame in 1..=6 {
        ties.note_present(present(frame, 40_000_000));
    }
    let tied: Vec<_> = ties
        .summary()
        .worst
        .iter()
        .map(|frame| frame.map(|frame| frame.frame.get()))
        .collect();
    assert_eq!(tied, vec![Some(1), Some(2), Some(3), Some(4), Some(5)]);
}

#[test]
fn waits_follow_add_wait_until_the_present_and_counts_ignore_overlay() {
    let mut timing = Timing::new(Overlay::Off);
    timing.add_wait(WaitKind::Pace, HostNanos::new(5_000_000));
    timing.note_present(present(1, 0));
    assert_eq!(timing.open_waits()[WaitKind::Pace.index()].get(), 0);

    timing.add_wait(WaitKind::Texture, HostNanos::new(7_000_000));
    timing.add_wait(WaitKind::Fence, HostNanos::new(1_000_000));
    let mut sample = present(2, 30_000_000);
    sample.waits[WaitKind::Fence.index()] = HostNanos::new(2_000_000);
    sample.replay = HostNanos::new(4_000_000);
    timing.note_present(sample);
    let recorded = timing.summary().worst[0].unwrap();
    assert_eq!(recorded.waits[WaitKind::Texture.index()].get(), 7_000_000);
    assert_eq!(recorded.waits[WaitKind::Fence.index()].get(), 3_000_000);
    assert_eq!(recorded.waits[WaitKind::Pace.index()].get(), 0);
    assert_eq!(recorded.replay.get(), 4_000_000);
    assert_eq!(timing.open_waits()[WaitKind::Texture.index()].get(), 0);

    timing.add_count(CountKind::TextureUploads);
    timing.add_count(CountKind::TextureUploads);
    timing.add_count(CountKind::WritebacksSkipped);
    assert_eq!(timing.counts().get(CountKind::TextureUploads), 2);
    assert_eq!(timing.counts().get(CountKind::WritebacksSkipped), 1);
    assert_eq!(timing.counts().get(CountKind::TextureReuploads), 0);
}

#[test]
fn a_sixty_second_period_closes_without_dropping_the_crossing_frame() {
    let mut timing = Timing::new(Overlay::Off);
    arm(&mut timing);
    timing.note_present(present(1, PERIOD_NS / 2));
    assert!(timing.closed_summary().is_none());
    timing.note_present(present(2, PERIOD_NS / 2));
    let closed = timing.closed_summary().unwrap();
    assert_eq!(closed.frames, 2);
    assert_eq!(closed.mean_interval.get(), PERIOD_NS / 2);
    assert_eq!(closed.worst[0].unwrap().frame.get(), 1);
    assert_eq!(timing.summary().frames, 0);

    timing.note_present(present(3, PERIOD_NS));
    assert_eq!(timing.closed_summary().unwrap().frames, 1);
    assert_eq!(
        timing.closed_summary().unwrap().worst[0].unwrap().frame.get(),
        3
    );
    assert_eq!(timing.summary().frames, 0);
    assert_eq!(timing.last_frame().unwrap().frame.get(), 3);
}
