//! A program's cached physical encodings, their exact key and retention charge.
use super::{observation::ReportSelection, ordered::LaunchMaterials};
use crate::{Error, Program};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
};

/// A logical program retains its recent exact physical selections after GPU
/// retirement. In-flight submissions keep independent owners across eviction.
#[derive(Default)]
pub(super) struct Encodings {
    populated: AtomicBool,
    variants: Mutex<VecDeque<Selection>>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Key {
    materials: Vec<usize>,
    report_cuts: Box<[ReportSelection]>,
}

impl Key {
    pub(super) fn owned_bytes(&self) -> usize {
        self.materials.capacity() * size_of::<usize>() + size_of_val(&*self.report_cuts)
    }
}

struct Selection {
    key: Key,
    program: Program,
    retention: Retention,
}

impl Encodings {
    pub(super) fn key(launches: &[LaunchMaterials], report_cuts: Box<[ReportSelection]>) -> Key {
        let materials = launches
            .iter()
            .flat_map(|launch| {
                launch
                    .bindings
                    .iter()
                    .map(|b| b.material().identity())
                    .chain(std::iter::once(0))
            })
            .collect();
        Key {
            materials,
            report_cuts,
        }
    }

    #[inline]
    pub(super) fn is_populated(&self) -> bool {
        self.populated.load(Acquire)
    }

    pub(super) fn lookup(&self, key: &Key) -> Result<Option<Program>, Error> {
        if !self.is_populated() {
            return Ok(None);
        }
        let mut variants = self
            .variants
            .lock()
            .map_err(|_| Error::Invalid("ordered encoding cache poisoned"))?;
        let Some(index) = variants.iter().position(|selected| &selected.key == key) else {
            return Ok(None);
        };
        let selected = variants.remove(index).unwrap();
        let program = selected.program.clone();
        variants.push_back(selected);
        Ok(Some(program))
    }

    pub(super) fn insert(&self, key: Key, program: &Program) -> Result<(), Error> {
        const RECENT_SELECTIONS: usize = 8;
        let retired = {
            let mut variants = self
                .variants
                .lock()
                .map_err(|_| Error::Invalid("ordered encoding cache poisoned"))?;
            let prior =
                if let Some(index) = variants.iter().position(|selected| selected.key == key) {
                    variants.remove(index)
                } else if variants.len() == RECENT_SELECTIONS {
                    variants.pop_front()
                } else {
                    None
                };
            let (retention, retired) = if let Some(prior) = prior {
                // Every variant has the same logical source command count.
                (prior.retention, Some(prior.program))
            } else if let Some(retention) = Retention::take(program) {
                (retention, None)
            } else {
                return Ok(());
            };
            variants.push_back(Selection {
                key,
                program: program.clone(),
                retention,
            });
            self.populated.store(true, Release);
            retired
        };
        // Releasing a retired physical recording can reset its command slot.
        // Do that outside the logical selection cache's lock.
        drop(retired);
        Ok(())
    }
}

const PROGRAMS: u64 = 16384;
const COMMANDS: u64 = 262144;
static RETAINED: AtomicU64 = AtomicU64::new(0);

struct Retention(u64);

impl Retention {
    fn take(program: &Program) -> Option<Self> {
        // Physical recordings and query scratch retain real storage, separate
        // from a logical owner's recent selection count. These are cache
        // bounds; an uncached valid program still executes normally.
        let commands = program.native_commands().max(1) as u64;
        if commands > COMMANDS {
            return None;
        }
        let charge = (1u64 << 32) | commands;
        RETAINED
            .try_update(Relaxed, Relaxed, |used| {
                ((used >> 32) < PROGRAMS && (used & u32::MAX as u64) + commands <= COMMANDS)
                    .then_some(used + charge)
            })
            .ok()
            .map(|_| Self(charge))
    }
}

impl Drop for Retention {
    fn drop(&mut self) {
        RETAINED.fetch_sub(self.0, Relaxed);
    }
}
