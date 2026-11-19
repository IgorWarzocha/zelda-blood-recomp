//! Opt-in counts of actual typed view attempts and their recorded source feeds.
use std::{
    cell::Cell,
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Reason {
    NoProof,
    NoFacts,
    StageGlobalWrite,
    StageImageWrite,
    NoCommand,
    NoCut,
    AttachmentMapping,
    AttachmentRemapped,
    StaleProof,
    InputMapping,
    AttachmentAlias,
    ScalarUnavailable,
    NonSingleton,
    UnsupportedLoad,
    Displacement,
    PointerUnavailable,
    InvalidAddress,
    WordUnavailable,
    Conflict,
    RevisionChanged,
    Resolved,
}

#[derive(Clone, Copy, Default, Debug)]
struct Work {
    // Order: known-only, opaque-only, shared, unmatched helper.
    views: [u64; 4],
    feeds: [u64; 4],
    bytes: [u64; 4],
    cpu_bytes: [u64; 4],
}

impl Work {
    fn add(&mut self, other: Self) {
        for i in 0..4 {
            self.views[i] += other.views[i];
            self.feeds[i] += other.feeds[i];
            self.bytes[i] += other.bytes[i];
            self.cpu_bytes[i] += other.cpu_bytes[i];
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Active {
    target: Option<(u64, usize)>,
    work: Work,
}

thread_local! {
    static ACTIVE: Cell<Option<Active>> = const { Cell::new(None) };
}

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ZELDA_IMAGE_LOAD_RECEIPTS").as_deref() == Ok("1"))
}

pub(super) struct Scope {
    previous: Option<Active>,
    // An active source scope belongs to this synchronous replay call/thread.
    _thread: std::marker::PhantomData<*mut ()>,
}

impl Scope {
    pub(super) fn begin() -> Option<Self> {
        enabled().then(|| Self {
            previous: ACTIVE.replace(Some(Active::default())),
            _thread: std::marker::PhantomData,
        })
    }

    pub(super) fn view(&self, serial: u64, origins: u8) {
        update(|active| {
            let i = match origins {
                1 => 0,
                2 => 1,
                3 => 2,
                _ => 3,
            };
            active.target = Some((serial, i));
            active.work.views[i] += 1;
        });
    }

    pub(super) fn end_view(&self) {
        update(|active| active.target = None);
    }

    pub(super) fn report(
        self,
        command: Option<(u64, u64, usize)>,
        source: [u8; 32],
        stage: shader::native::Stage,
        reason: Reason,
        image_candidates: usize,
        ok: bool,
    ) {
        let Some(active) = ACTIVE.get() else { return };
        let now_ns = platform::frame_trace::now_ns();
        observe(Sample {
            now_ns,
            command,
            source,
            stage,
            reason,
            image_candidates,
            ok,
            work: active.work,
        });
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.set(self.previous);
    }
}

fn update(f: impl FnOnce(&mut Active)) {
    if let Some(mut active) = ACTIVE.get() {
        f(&mut active);
        ACTIVE.set(Some(active));
    }
}

pub(super) fn recorded_feed(serial: u64, bytes: u64, cpu_staged: bool) {
    if enabled() {
        update(|active| {
            let i = active
                .target
                .filter(|(target, _)| *target == serial)
                .map_or(3, |(_, i)| i);
            active.work.feeds[i] += 1;
            active.work.bytes[i] += bytes;
            if cpu_staged {
                active.work.cpu_bytes[i] += bytes;
            }
        });
    }
}

#[derive(Clone, Copy)]
struct Sample {
    now_ns: u64,
    command: Option<(u64, u64, usize)>,
    source: [u8; 32],
    stage: shader::native::Stage,
    reason: Reason,
    image_candidates: usize,
    ok: bool,
    work: Work,
}

impl Sample {
    fn report(self, rank: &str) {
        let Self {
            now_ns,
            command,
            source,
            stage,
            reason,
            image_candidates,
            ok,
            work,
        } = self;
        eprintln!(
            "nvn.image_load_example rank={rank} end_ns={now_ns} command={command:?} source={source:02x?} stage={stage:?} recovery={reason:?} image_candidates={image_candidates} resources_ok={ok} work={work:?}",
        );
    }
}

#[derive(Default)]
struct Bucket {
    second: u64,
    attempts: u64,
    unsuccessful: u64,
    reasons: BTreeMap<Reason, u64>,
    work: Work,
    most_opaque_views: Option<Sample>,
    most_opaque_bytes: Option<Sample>,
}

impl Bucket {
    fn add(&mut self, sample: Sample) {
        self.attempts += 1;
        self.unsuccessful += u64::from(!sample.ok);
        *self.reasons.entry(sample.reason).or_default() += 1;
        self.work.add(sample.work);
        let opaque_views = |s: Sample| s.work.views[1];
        let opaque_bytes = |s: Sample| s.work.bytes[1];
        if opaque_views(sample) > self.most_opaque_views.map_or(0, opaque_views) {
            self.most_opaque_views = Some(sample);
        }
        if opaque_bytes(sample) > self.most_opaque_bytes.map_or(0, opaque_bytes) {
            self.most_opaque_bytes = Some(sample);
        }
    }

    fn report(&self) {
        eprintln!(
            "nvn.image_load_second end_second={} attempts={} unsuccessful={} recovery={:?} work={:?}",
            self.second, self.attempts, self.unsuccessful, self.reasons, self.work,
        );
        if let Some(sample) = self.most_opaque_views {
            sample.report("opaque_views");
        }
        if let Some(sample) = self.most_opaque_bytes {
            sample.report("opaque_bytes");
        }
    }
}

fn observe(sample: Sample) {
    const MAX_BUCKETS: u64 = 600;
    static STATE: Mutex<(u64, Bucket)> = Mutex::new((
        0,
        Bucket {
            second: 0,
            attempts: 0,
            unsuccessful: 0,
            reasons: BTreeMap::new(),
            work: Work {
                views: [0; 4],
                feeds: [0; 4],
                bytes: [0; 4],
                cpu_bytes: [0; 4],
            },
            most_opaque_views: None,
            most_opaque_bytes: None,
        },
    ));
    let (emitted, bucket) = &mut *STATE.lock().unwrap();
    if *emitted == MAX_BUCKETS {
        return;
    }
    let second = sample.now_ns / 1_000_000_000;
    if bucket.attempts != 0 && second > bucket.second {
        bucket.report();
        *emitted += 1;
        if *emitted == MAX_BUCKETS {
            eprintln!("nvn.image_load_receipts closed after {MAX_BUCKETS} buckets");
            return;
        }
        *bucket = Bucket::default();
    }
    bucket.second = bucket.second.max(second);
    bucket.add(sample);
}
