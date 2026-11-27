//! One opted-in dispatch's byte image at its original device execution cut.
use super::*;
use crate::{Recorder, ShaderPacket, commands::Op};
use std::{
    fs::DirBuilder,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{
        LazyLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const MAX_BYTES: u64 = 32 << 20;
const MAX_RANGES: usize = 512;

struct CaptureTarget {
    trigger: Option<PathBuf>,
    claims: AtomicUsize,
    limit: usize,
}

impl CaptureTarget {
    fn new(env: &str, limit: usize) -> Self {
        Self {
            trigger: std::env::var_os(env).map(PathBuf::from),
            claims: AtomicUsize::new(0),
            limit,
        }
    }

    fn active(&self) -> bool {
        self.claims.load(Ordering::Relaxed) < self.limit
            && self.trigger.as_ref().is_some_and(|p| p.is_file())
    }
}

static PASS12: LazyLock<CaptureTarget> =
    LazyLock::new(|| CaptureTarget::new("ZELDA_NVN_PASS12_TRIGGER", 1));
static PASS13: LazyLock<CaptureTarget> =
    LazyLock::new(|| CaptureTarget::new("ZELDA_NVN_PASS13_TRIGGER", 2));

#[derive(Clone, Copy, PartialEq)]
pub enum DispatchTarget {
    Pass12,
    Pass13,
}

impl DispatchTarget {
    fn state(self) -> &'static CaptureTarget {
        match self {
            Self::Pass12 => &PASS12,
            Self::Pass13 => &PASS13,
        }
    }

    pub fn active(self) -> bool {
        self.state().active()
    }

    pub(crate) fn armed(self) -> bool {
        self.state().trigger.as_ref().is_some_and(|p| p.is_file())
    }

    fn label(self) -> &'static str {
        match self {
            Self::Pass12 => "pass12",
            Self::Pass13 => "pass13",
        }
    }
}

pub(super) fn enabled() -> bool {
    PASS12.trigger.is_some() || PASS13.trigger.is_some()
}

pub fn dispatch_capture_active() -> bool {
    PASS12.active() || PASS13.active()
}

pub struct DispatchCapture {
    snapshot: DispatchSnapshot,
    after: Vec<(u64, PhysicalSlice)>,
}

pub(crate) struct DispatchSnapshot {
    pub span: Span,
    output: PathBuf,
    target: DispatchTarget,
    meta: String,
    push: [u64; 8],
    rows: Vec<Row>,
    reported: AtomicBool,
}

struct Row {
    phase: String,
    bda: u64,
    guest: Option<u64>,
    physical_offset: u64,
    allocation: usize,
    offset: u64,
    bytes: u64,
}

impl DispatchCapture {
    /// `outputs` identify named guest ranges. Every byte must be covered by the
    /// original admitted writable packet. No second address lookup is used.
    pub fn begin(
        recorder: &mut Recorder<'_>,
        target: DispatchTarget,
        packet: &ShaderPacket,
        indirect: &PhysicalSlice,
        driver: Option<&PhysicalSlice>,
        outputs: &[(usize, u64, u64)],
        mut meta: String,
    ) -> Option<Self> {
        let state = target.state();
        let trigger = state.trigger.as_ref().filter(|p| p.is_file())?;
        let occurrence = state
            .claims
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                (n < state.limit).then_some(n + 1)
            })
            .ok()?;
        let output = match target {
            DispatchTarget::Pass12 => trigger.with_extension("pass12"),
            DispatchTarget::Pass13 => trigger.with_extension(format!("pass13-{occurrence}")),
        };
        let label = target.label();
        for &(slot, guest, bytes) in outputs {
            use std::fmt::Write;
            let _ = writeln!(meta, "output-{slot}\t{guest:x}\t{bytes}");
        }
        match Self::prepare(
            recorder, packet, indirect, driver, outputs, meta, target, output,
        ) {
            Ok(capture) => Some(capture),
            Err(error) => {
                eprintln!("nvn.{label}_capture unavailable phase=before reason={error:?}");
                None
            }
        }
    }

    fn prepare(
        recorder: &mut Recorder<'_>,
        packet: &ShaderPacket,
        indirect: &PhysicalSlice,
        driver: Option<&PhysicalSlice>,
        outputs: &[(usize, u64, u64)],
        meta: String,
        target: DispatchTarget,
        output: PathBuf,
    ) -> Result<Self, Error> {
        if indirect.size() != 12 || outputs.is_empty() || packet.uses.len() > MAX_RANGES {
            return Err(Error::Invalid("dispatch capture closure count or grid"));
        }
        let driver = driver
            .filter(|r| r.size() == 12 && r.is_private_data())
            .ok_or(Error::Invalid("dispatch capture missing indirect C0 patch"))?;
        let root = packet
            .roots
            .iter()
            .find_map(|(stage, root)| match root {
                crate::StageRoot::Physical(slice) if *stage == 5 => Some(slice.address()),
                _ => None,
            })
            .ok_or(Error::Invalid(
                "dispatch capture missing placed compute root",
            ))?;
        if root == 0
            || !packet.uses.iter().any(|u| {
                u.range.address() == root && u.range.is_private_data() && u.range.size() >= 352
            })
        {
            return Err(Error::Invalid("dispatch capture missing compute root"));
        }
        let mut before: Vec<_> = packet.uses.iter().map(|u| u.range.clone()).collect();
        before.sort_unstable_by_key(|r| (r.address(), std::cmp::Reverse(r.size())));
        let mut ranges = vec![
            ("grid".to_owned(), indirect.clone()),
            ("driver-grid".to_owned(), driver.clone()),
        ];
        let mut prior_end = 0;
        for range in before {
            let start = range.address();
            let end = end(start, range.size())?;
            if end > prior_end {
                let first = prior_end.max(start);
                ranges.push(("before".into(), range.slice(first - start, end - first)?));
                prior_end = end;
            }
        }
        let first_after = ranges.len();
        for &(slot, guest, size) in outputs {
            if size < 12 || guest == 0 {
                eprintln!(
                    "nvn.{}_capture missing_storage slot={slot} bytes={size}",
                    target.label()
                );
                return Err(Error::Invalid("dispatch capture missing output binding"));
            }
            let limit = end(guest, size)?;
            let mut cursor = guest;
            let mut pieces: Vec<_> = packet
                .uses
                .iter()
                .filter(|u| u.write)
                .filter_map(|u| u.range.diagnostic_guest_address().map(|va| (va, &u.range)))
                .collect();
            pieces.sort_unstable_by_key(|(va, r)| (*va, std::cmp::Reverse(r.size())));
            for (base, range) in pieces {
                let last = limit.min(end(base, range.size())?);
                if last <= cursor || base > cursor {
                    continue;
                }
                let phase = format!("after-{slot}-{:x}", cursor - guest);
                ranges.push((phase, range.slice(cursor - base, last - cursor)?));
                cursor = last;
                if cursor == limit {
                    break;
                }
            }
            if cursor != limit {
                eprintln!(
                    "nvn.{}_capture missing_storage slot={slot} offset={} bytes={}",
                    target.label(),
                    cursor - guest,
                    size
                );
                return Err(Error::Invalid(
                    "dispatch output is not fully covered by admitted storage",
                ));
            }
        }
        if ranges.len() > MAX_RANGES {
            return Err(Error::Invalid("dispatch capture range limit"));
        }
        let mut rows = Vec::with_capacity(ranges.len());
        let mut total = 0;
        for (phase, range) in &ranges {
            if !range.size().is_multiple_of(4) {
                return Err(Error::Invalid("dispatch capture unaligned extent"));
            }
            rows.push(Row {
                phase: phase.clone(),
                bda: range.address(),
                guest: range.diagnostic_guest_address(),
                physical_offset: range.span.offset,
                allocation: range.allocation_witness().identity(),
                offset: total,
                bytes: range.size(),
            });
            total = end(total, range.size())?;
            if total > MAX_BYTES {
                return Err(Error::Invalid("dispatch capture exceeds 32 MiB byte limit"));
            }
        }
        if !output.is_absolute() {
            return Err(Error::Invalid("dispatch capture trigger must be absolute"));
        }
        if output.exists() {
            return Err(Error::Invalid("dispatch capture output already exists"));
        }
        let span = Span {
            buffer: Buffer::new(recorder.ctx, total, false)?,
            offset: 0,
            len: total,
        };
        let after = ranges[first_after..]
            .iter()
            .zip(&rows[first_after..])
            .map(|((_, range), row)| (row.offset, range.clone()))
            .collect();
        let capture = Self {
            snapshot: DispatchSnapshot {
                span,
                output,
                target,
                meta,
                push: packet.root_addresses()?,
                rows,
                reported: AtomicBool::new(false),
            },
            after,
        };
        for ((_, range), row) in ranges[..first_after].iter().zip(&capture.snapshot.rows) {
            copy(recorder, &capture.snapshot.span, range, row.offset)?;
        }
        Ok(capture)
    }

    pub fn finish(self, recorder: &mut Recorder<'_>) {
        let label = self.snapshot.target.label();
        for (offset, range) in self.after {
            if let Err(error) = copy(recorder, &self.snapshot.span, &range, offset) {
                eprintln!("nvn.{label}_capture unavailable phase=after reason={error:?}");
                return;
            }
        }
        eprintln!(
            "nvn.{label}_capture recorded bytes={} ranges={} dir={}",
            self.snapshot.span.len,
            self.snapshot.rows.len(),
            self.snapshot.output.display()
        );
        recorder
            .ops
            .push(Op::HostRead(Release::Dispatch(Arc::new(self.snapshot))));
    }
}

fn end(start: u64, bytes: u64) -> Result<u64, Error> {
    start
        .checked_add(bytes)
        .ok_or(Error::Invalid("dispatch capture range overflow"))
}

fn copy(
    recorder: &mut Recorder<'_>,
    span: &Span,
    range: &PhysicalSlice,
    offset: u64,
) -> Result<(), Error> {
    let target = PhysicalSlice::private(span.slice(offset, range.size()), true);
    recorder.copy_physical(range, &target, range.size())
}

impl DispatchSnapshot {
    pub(crate) fn is_foliage_pair(&self) -> bool {
        self.target == DispatchTarget::Pass13
    }

    pub(crate) fn report(&self, producer: u64, occurrences: usize, clean: bool, bytes: &[u8]) {
        if self.reported.swap(true, Ordering::AcqRel) {
            return;
        }
        let label = self.target.label();
        if !clean || occurrences != 1 {
            eprintln!(
                "nvn.{label}_capture unavailable producer={producer} clean={clean} occurrences={occurrences}"
            );
            return;
        }
        let publish = || -> std::io::Result<()> {
            DirBuilder::new().mode(0o700).create(&self.output)?;
            let mut manifest = format!("version\t1\nproducer\t{producer}\n{}", self.meta);
            let mut push = std::fs::File::create(self.output.join("push.bin"))?;
            for word in self.push {
                push.write_all(&word.to_le_bytes())?;
            }
            for (i, row) in self.rows.iter().enumerate() {
                let file = format!("range-{i}.bin");
                let at = row.offset as usize;
                std::fs::write(self.output.join(&file), &bytes[at..at + row.bytes as usize])?;
                let guest = row.guest.map_or("-".into(), |va| format!("{va:x}"));
                manifest.push_str(&format!(
                    "row\t{}\t{:x}\t{}\t{guest}\t{:x}\t{:x}\t{file}\n",
                    row.phase, row.bda, row.bytes, row.physical_offset, row.allocation
                ));
            }
            std::fs::write(self.output.join("receipt.pending"), manifest)?;
            std::fs::rename(
                self.output.join("receipt.pending"),
                self.output.join("receipt.tsv"),
            )
        };
        match publish() {
            Ok(()) => eprintln!(
                "nvn.{label}_capture complete producer={producer} dir={}",
                self.output.display()
            ),
            Err(error) => eprintln!(
                "nvn.{label}_capture unavailable phase=publish producer={producer} reason={error}"
            ),
        }
    }
}
