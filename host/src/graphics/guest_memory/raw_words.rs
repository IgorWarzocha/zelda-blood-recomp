//! Optional byte values at the native queue cut, not CPU memory authority.
//! Unknown writes shadow the accepted plane until their submission commits.
use super::residency::Intervals;
use crate::map::SharedSpace;
use memory::{CpuSourceStamp, GuestAddr};
use nvn::{RawProducer, UploadWitness};
use std::{
    ops::Range,
    sync::{Arc, Mutex, Weak},
};

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Words(Intervals<Option<View>>);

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
    },
}

struct CpuSeed {
    space: Weak<Mutex<memory::AddressSpace>>,
    start: u64,
    stamp: Arc<CpuSourceStamp>,
}

impl CpuSeed {
    fn read(&self, offset: u64, out: &mut [u8]) -> Option<()> {
        let owner = self.space.upgrade()?;
        let mut space = owner.try_lock().ok()?;
        let address = GuestAddr::new(self.start.checked_add(offset)?);
        let size = out.len() as u64;
        // Guest stores bypass the AddressSpace lock. Harvest independently
        // on both sides, against the *original* captured upload's witness.
        let mut before = space.cpu_write_observation();
        if !space
            .cpu_source_unchanged_range_observed(&self.stamp, address, size, &mut before)
            .ok()?
        {
            return None;
        }
        space.canonical_read(address, out).ok()?;
        let mut after = space.cpu_write_observation();
        space
            .cpu_source_unchanged_range_observed(&self.stamp, address, size, &mut after)
            .ok()?
            .then_some(())
    }
}

impl View {
    fn new(source: Source, start: u64) -> Self {
        Self {
            source: Arc::new(source),
            delta: 0u64.wrapping_sub(start),
        }
    }

    fn read(&self, address: u64, out: &mut [u8]) -> Option<()> {
        let offset = address.wrapping_add(self.delta);
        match &*self.source {
            Source::Repeat(bytes) => {
                for (i, byte) in out.iter_mut().enumerate() {
                    *byte = bytes[((offset as usize & 3) + i) % 4];
                }
                Some(())
            }
            Source::Bytes { upload, original } => upload
                .as_ref()
                .and_then(|u| u.read(offset, out))
                .or_else(|| original.as_ref()?.read(offset, out)),
        }
    }
}

pub(in crate::graphics::guest_memory) struct SeedRange {
    pub range: Range<u64>,
    start: u64,
    space: Weak<Mutex<memory::AddressSpace>>,
    upload: Option<UploadWitness>,
    proofs: Vec<(Range<u64>, Arc<CpuSourceStamp>)>,
}

impl SeedRange {
    pub fn new(
        range: Range<u64>,
        cpu_start: u64,
        space: &SharedSpace,
        upload: Option<UploadWitness>,
        proofs: Vec<(Range<u64>, Arc<CpuSourceStamp>)>,
    ) -> Self {
        Self {
            range,
            start: cpu_start,
            space: Arc::downgrade(space),
            upload,
            proofs,
        }
    }
}

impl Words {
    pub fn read(&self, pending: &Self, bda: u64) -> Option<u32> {
        let end = bda.checked_add(4)?;
        let mut at = bda;
        let mut bytes = [0; 4];
        let mut whole = true;
        self.0.visible(&pending.0, bda..end, |span, view| {
            if !whole || span.start != at {
                whole = false;
                return;
            }
            at = span.end;
            whole = view
                .as_ref()
                .and_then(|view| {
                    view.read(
                        span.start,
                        &mut bytes[(span.start - bda) as usize..(span.end - bda) as usize],
                    )
                })
                .is_some();
        });
        (whole && at == end).then(|| u32::from_le_bytes(bytes))
    }

    pub fn seed(&mut self, seed: &SeedRange) {
        self.0.set(
            seed.range.clone(),
            seed.upload.clone().map(|upload| {
                View::new(
                    Source::Bytes {
                        upload: Some(upload),
                        original: None,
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
