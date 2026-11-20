//! Optional byte values at the native queue cut, not CPU memory authority.
//! Unknown writes shadow the accepted plane until their submission commits.
use super::residency::Intervals;
use crate::map::SharedSpace;
use memory::{CpuSourceStamp, CpuSourceStatus, GuestAddr};
use nvn::{RawProducer, UploadMiss, UploadWitness};
use std::{
    cell::RefCell,
    fmt,
    ops::Range,
    sync::{Arc, Mutex, Weak},
};

mod loan;
mod memo;
mod projection;
mod small;
pub(in crate::graphics::guest_memory) use loan::WordLoan;
use memo::Memo;
pub(in crate::graphics::guest_memory) use small::{SmallSeed, SmallSeeds};

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Words(Intervals<Option<View>>, RefCell<Memo>);

#[derive(Clone)]
struct View {
    source: Arc<Source>,
    // Translate a physical destination back into the original producer.
    delta: u64,
}

impl PartialEq for View {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.delta == other.delta
    }
}

enum Source {
    Repeat([u8; 4]),
    Bytes {
        upload: Option<UploadWitness>,
        original: Option<CpuSeed>,
        small: SmallSeed,
    },
}

struct CpuSeed {
    space: Weak<Mutex<memory::AddressSpace>>,
    start: u64,
    stamp: Arc<CpuSourceStamp>,
}

impl CpuSeed {
    fn read(&self, loan: &mut WordLoan<'_>, offset: u64, out: &mut [u8]) -> Result<(), CpuMiss> {
        let space = loan.borrow(&self.space)?;
        let address = GuestAddr::new(self.start.checked_add(offset).ok_or(CpuMiss::Overflow)?);
        let size = out.len() as u64;
        // Guest stores bypass the AddressSpace lock. Harvest independently
        // on both sides, against the *original* captured upload's witness.
        let mut before = space.cpu_write_observation();
        let status = space
            .cpu_source_status_observed(&self.stamp, address, size, &mut before)
            .map_err(|_| CpuMiss::Watch)?;
        if status != CpuSourceStatus::Unchanged {
            return Err(CpuMiss::Before(status));
        }
        space
            .canonical_read(address, out)
            .map_err(|_| CpuMiss::Unreadable)?;
        let mut after = space.cpu_write_observation();
        let status = space
            .cpu_source_status_observed(&self.stamp, address, size, &mut after)
            .map_err(|_| CpuMiss::Watch)?;
        if status != CpuSourceStatus::Unchanged {
            return Err(CpuMiss::After(status));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum CpuMiss {
    NoLoan,
    WrongSpace,
    ProjectionBudget,
    Locked,
    Poisoned,
    Overflow,
    Watch,
    Unreadable,
    Before(CpuSourceStatus),
    After(CpuSourceStatus),
}

impl fmt::Display for CpuMiss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLoan => f.write_str("no_loan_owner"),
            Self::WrongSpace => f.write_str("different_address_space"),
            Self::ProjectionBudget => f.write_str("projection_budget"),
            Self::Locked => f.write_str("locked"),
            Self::Poisoned => f.write_str("poisoned"),
            Self::Overflow => f.write_str("overflow"),
            Self::Watch => f.write_str("watch_error"),
            Self::Unreadable => f.write_str("canonical_unreadable"),
            Self::Before(status) => write!(f, "before:{status:?}"),
            Self::After(status) => write!(f, "after:{status:?}"),
        }
    }
}

struct SourceMiss {
    offset: u64,
    upload: Option<(u64, UploadMiss)>,
    cpu: Option<(u64, Range<u64>, CpuMiss)>,
    small: &'static str,
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct WordMiss {
    fragment: Range<u64>,
    pending: bool,
    unknown_write: bool,
    source: Option<SourceMiss>,
}

impl fmt::Display for WordMiss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "fragment={:#x?} pending={} unknown_write={}",
            self.fragment, self.pending, self.unknown_write
        )?;
        if let Some(source) = &self.source {
            write!(
                f,
                " original_offset={:#x} small_snapshot={}",
                source.offset, source.small
            )?;
            if let Some((at, failure)) = &source.upload {
                write!(f, " upload_bda={at:#x} upload_status={failure:?}")?;
            } else {
                f.write_str(" upload=absent")?;
            }
            if let Some((at, coverage, fault)) = &source.cpu {
                write!(
                    f,
                    " cpu={at:#x} cpu_stamp={coverage:#x?} cpu_status={fault}"
                )?;
            } else {
                f.write_str(" cpu_stamp=absent")?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct RetainedProof {
    pub memo: bool,
    pub small_seed: bool,
    pub projected: bool,
}

impl View {
    fn new(source: Source, start: u64) -> Self {
        Self {
            source: Arc::new(source),
            delta: 0u64.wrapping_sub(start),
        }
    }

    fn read(
        &self,
        memo: &RefCell<Memo>,
        loan: &mut WordLoan<'_>,
        address: u64,
        out: &mut [u8],
        proof: &mut RetainedProof,
    ) -> Result<(), SourceMiss> {
        let offset = address.wrapping_add(self.delta);
        match &*self.source {
            Source::Repeat(bytes) => {
                for (i, byte) in out.iter_mut().enumerate() {
                    *byte = bytes[((offset as usize & 3) + i) % 4];
                }
                Ok(())
            }
            Source::Bytes {
                upload,
                original,
                small,
            } => {
                if loan.projected(&self.source, offset, out) {
                    proof.projected = true;
                    if !loan.remember(&self.source, offset, out) {
                        memo.borrow_mut().remember(&self.source, offset, out);
                    }
                    return Ok(());
                }
                if memo.borrow().read(&self.source, offset, out) {
                    proof.memo = true;
                    loan.remember(&self.source, offset, out);
                    return Ok(());
                }
                if small.read(offset, out).is_some() {
                    if !loan.remember(&self.source, offset, out) {
                        memo.borrow_mut().remember(&self.source, offset, out);
                    }
                    proof.small_seed = true;
                    return Ok(());
                }
                let upload = if let Some(upload) = upload {
                    match upload.read(offset, out) {
                        Ok(()) => {
                            if !loan.remember(&self.source, offset, out) {
                                memo.borrow_mut().remember(&self.source, offset, out);
                            }
                            return Ok(());
                        }
                        Err(fault) => Some((upload.source_address(), fault)),
                    }
                } else {
                    None
                };
                let mut miss = SourceMiss {
                    offset,
                    upload,
                    cpu: None,
                    small: small.status(),
                };
                if let Some(seed) = original {
                    match seed.read(loan, offset, out) {
                        Ok(()) => {
                            loan.completed_read();
                            if !loan.remember(&self.source, offset, out) {
                                memo.borrow_mut().remember(&self.source, offset, out);
                            }
                            return Ok(());
                        }
                        Err(fault) => {
                            let (start, size) = seed.stamp.range();
                            let start = start.get();
                            miss.cpu = Some((
                                seed.start.saturating_add(offset),
                                start..start + size,
                                fault,
                            ));
                        }
                    }
                }
                Err(miss)
            }
        }
    }
}

pub(in crate::graphics::guest_memory) struct SeedRange {
    pub range: Range<u64>,
    pub(super) start: u64,
    space: Weak<Mutex<memory::AddressSpace>>,
    upload: Option<UploadWitness>,
    proofs: Vec<(Range<u64>, Arc<CpuSourceStamp>)>,
    small: SmallSeed,
}

impl SeedRange {
    pub fn new(
        range: Range<u64>,
        cpu_start: u64,
        space: &SharedSpace,
        upload: Option<UploadWitness>,
        proofs: Vec<(Range<u64>, Arc<CpuSourceStamp>)>,
        small: SmallSeed,
    ) -> Self {
        Self {
            range,
            start: cpu_start,
            space: Arc::downgrade(space),
            upload,
            proofs,
            small,
        }
    }
}

impl Words {
    /// Lend known fragments from the accepted producer ledger. Unknown holes
    /// are never filled from current CPU RAM without its original witness.
    pub fn publication_bytes(
        &self,
        loan: &mut WordLoan<'_>,
        range: Range<u64>,
    ) -> Vec<(Range<u64>, Vec<u8>)> {
        let mut known = Vec::new();
        for (span, view) in self.0.overlaps(range) {
            let Some(view) = view else { continue };
            let mut data = vec![0; (span.end - span.start) as usize];
            if view
                .read(
                    &self.1,
                    loan,
                    span.start,
                    &mut data,
                    &mut RetainedProof::default(),
                )
                .is_ok()
            {
                known.push((span, data));
            }
        }
        known
    }

    pub fn read_checked(
        &self,
        pending: &Self,
        loan: &mut WordLoan<'_>,
        bda: u64,
    ) -> Result<(u32, RetainedProof), WordMiss> {
        let end = bda.checked_add(4).ok_or_else(|| WordMiss {
            fragment: bda..u64::MAX,
            ..Default::default()
        })?;
        let mut at = bda;
        let mut bytes = [0; 4];
        let mut proof = RetainedProof::default();
        let mut miss = None;
        self.0.visible(&pending.0, bda..end, |span, view| {
            if miss.is_some() {
                return;
            }
            if span.start != at {
                miss = Some(WordMiss {
                    fragment: at..span.start,
                    ..Default::default()
                });
                return;
            }
            at = span.end;
            let data = &mut bytes[(span.start - bda) as usize..(span.end - bda) as usize];
            let failure = match view {
                Some(view) => view
                    .read(&self.1, loan, span.start, data, &mut proof)
                    .map_err(Some),
                None => Err(None),
            };
            if let Err(source) = failure {
                miss = Some(WordMiss {
                    pending: pending.0.at(span.start).is_some(),
                    unknown_write: view.is_none(),
                    fragment: span,
                    source,
                });
            }
        });
        if let Some(miss) = miss {
            return Err(miss);
        }
        if at != end {
            return Err(WordMiss {
                fragment: at..end,
                ..Default::default()
            });
        }
        Ok((u32::from_le_bytes(bytes), proof))
    }

    pub fn seed(&mut self, seed: &SeedRange) {
        self.0.set(
            seed.range.clone(),
            (seed.upload.is_some() || seed.small.present()).then(|| {
                View::new(
                    Source::Bytes {
                        upload: seed.upload.clone(),
                        original: None,
                        small: seed.small.clone(),
                    },
                    seed.range.start,
                )
            }),
        );
        for (cpu, stamp) in &seed.proofs {
            let start = seed.range.start + (cpu.start - seed.start);
            let end = start + (cpu.end - cpu.start);
            self.0.set(
                start..end,
                Some(View::new(
                    Source::Bytes {
                        upload: seed.upload.clone(),
                        small: seed.small.clone(),
                        original: Some(CpuSeed {
                            space: seed.space.clone(),
                            start: seed.start,
                            stamp: stamp.clone(),
                        }),
                    },
                    seed.range.start,
                )),
            );
        }
    }

    pub fn invalidate(&mut self, range: Range<u64>) {
        self.0.set(range, None);
    }

    pub fn retire(&mut self, range: Range<u64>) {
        self.0.remove(range);
    }

    pub fn commit(&mut self, pending: Self) {
        for (span, view) in pending.0.into_ranges() {
            if let Some(view) = view {
                self.0.set(span, Some(view));
            } else {
                self.0.remove(span);
            }
        }
    }

    pub fn record(&mut self, accepted: &Self, receipt: &RawProducer, dst: Range<u64>) {
        let original = receipt.destination();
        let span = dst.start.max(original.start)..dst.end.min(original.end);
        if span.start >= span.end {
            return;
        }
        match receipt {
            RawProducer::Fill { word, .. } => self.0.set(
                span,
                Some(View::new(
                    Source::Repeat(word.to_le_bytes()),
                    original.start,
                )),
            ),
            RawProducer::Copy {
                src,
                upload: Some(upload),
                ..
            } => {
                debug_assert_eq!(src.end - src.start, original.end - original.start);
                self.0.set(
                    span,
                    Some(View::new(
                        Source::Bytes {
                            upload: Some(upload.clone()),
                            original: None,
                            small: SmallSeed::NotSmall,
                        },
                        original.start,
                    )),
                );
            }
            RawProducer::Copy { src, .. } => {
                let source = src.start + (span.start - original.start);
                let mut copies = Vec::new();
                accepted.0.visible(
                    &self.0,
                    source..source + (span.end - span.start),
                    |part, view| {
                        if let Some(view) = view {
                            let mut view = view.clone();
                            view.delta = view.delta.wrapping_add(source.wrapping_sub(span.start));
                            copies.push((
                                span.start + (part.start - source)
                                    ..span.start + (part.end - source),
                                Some(view),
                            ));
                        }
                    },
                );
                self.invalidate(span);
                for (dst, view) in copies {
                    self.0.set(dst, view);
                }
            }
        }
    }
}
