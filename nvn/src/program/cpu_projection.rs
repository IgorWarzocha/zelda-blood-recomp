//! The caller-coordinate footprint emits the final CPU inputs in the same
//! sweep. The registration lends geometry, not byte or submission authority.
use super::{Error, Program};
use crate::{BufferAccess, CpuPool, Device, map::Mapping};
use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, OnceLock, Weak},
};

#[derive(Clone, Copy)]
pub struct CpuAccess {
    pub pool: usize,
    pub caller: u64,
    pub address: u64,
    pub size: u64,
    pub read: bool,
    pub write: bool,
}

pub struct CpuRange {
    pub pool: usize,
    pub range: Range<u64>,
}

#[derive(Default)]
pub struct CpuInputs {
    owners: Vec<CpuPool>,
    reads: Vec<CpuRange>,
    writes: Vec<CpuRange>,
    lineage: Vec<CpuAccess>,
    fragments: usize,
}

impl CpuInputs {
    pub fn owners(&self) -> &[CpuPool] {
        &self.owners
    }

    pub fn reads(&self) -> &[CpuRange] {
        &self.reads
    }

    pub fn writes(&self) -> &[CpuRange] {
        &self.writes
    }

    pub fn lineage(&self) -> &[CpuAccess] {
        &self.lineage
    }

    pub fn fragments(&self) -> usize {
        self.fragments
    }

    pub(crate) fn project(
        accesses: impl Iterator<Item = BufferAccess>,
        mut mappings: &[Arc<Mapping>],
    ) -> Self {
        let mut product = Self::default();
        let mut owners = HashMap::new();
        let mut reads = Projected::default();
        let mut writes = Projected::default();
        // Positive rows lend their already-projected base and original owner.
        // Unregistered pools can acquire a CPU origin before this sealing cut.
        let mut active = None;
        let mut last_owner = None;
        static LINEAGE: OnceLock<bool> = OnceLock::new();
        let lineage = crate::input_authority_diagnostics()
            || *LINEAGE.get_or_init(|| std::env::var_os("ZELDA_NVN_INPUT_LINEAGE").is_some());
        for access in accesses {
            let end = access.address + access.size;
            while let [map, remaining @ ..] = mappings {
                if map.start >= end {
                    break;
                }
                if map.end() <= access.address {
                    mappings = remaining;
                    active = None;
                    continue;
                }
                let caller = access.address.max(map.start);
                let stop = end.min(map.end());
                let Some((pool, base, serial)) = active.or_else(|| {
                    let (origin, base) = map.cpu_origin()?;
                    let key = Arc::as_ptr(origin);
                    let pool = match last_owner {
                        Some((old, pool)) if old == key => pool,
                        _ => *owners.entry(key).or_insert_with(|| {
                            let index = product.owners.len();
                            product.owners.push(CpuPool(origin.clone()));
                            index
                        }),
                    };
                    last_owner = Some((key, pool));
                    Some((pool, base, product.owners[pool].serial()))
                }) else {
                    if stop == end {
                        break;
                    }
                    mappings = remaining;
                    continue;
                };
                active = Some((pool, base, serial));
                let address = base + (caller - map.start);
                let size = stop - caller;
                product.fragments += 1;
                if access.read {
                    reads.push(pool, address..address + size, serial);
                }
                if access.write {
                    writes.push(pool, address..address + size, 0);
                }
                if lineage {
                    product.note(CpuAccess {
                        pool,
                        caller,
                        address,
                        size,
                        read: access.read,
                        write: access.write,
                    });
                }
                if stop == end {
                    break;
                }
                mappings = remaining;
                active = None;
            }
        }
        product.reads = reads.finish(|span| product.owners[span.pool].serial());
        product.writes = writes.finish(|_| 0);
        product
    }

    fn note(&mut self, access: CpuAccess) {
        if let Some(previous) = self.lineage.last_mut()
            && previous.pool == access.pool
            && previous.caller + previous.size == access.caller
            && previous.address + previous.size == access.address
            && (previous.read, previous.write) == (access.read, access.write)
        {
            previous.size += access.size;
        } else {
            self.lineage.push(access);
        }
    }
}

#[derive(Default)]
struct Projected {
    spans: Vec<CpuRange>,
    last: (u64, u64),
    reorder: bool,
}

impl Projected {
    fn push(&mut self, pool: usize, range: Range<u64>, order: u64) {
        let key = (order, range.start);
        self.reorder |= key < self.last;
        self.last = key;
        if let Some(prev) = self.spans.last_mut()
            && prev.pool == pool
            && prev.range.start <= range.start
            && prev.range.end >= range.start
        {
            prev.range.end = prev.range.end.max(range.end);
        } else {
            self.spans.push(CpuRange { pool, range });
        }
    }

    fn finish(mut self, order: impl Fn(&CpuRange) -> u64) -> Vec<CpuRange> {
        // A virtual alias can reverse canonical order. Coalesce after
        // reordering only for that actual operand shape.
        if self.reorder {
            self.spans
                .sort_unstable_by_key(|span| (order(span), span.range.start));
            self.spans.dedup_by(|next, previous| {
                if next.pool == previous.pool && next.range.start <= previous.range.end {
                    previous.range.end = previous.range.end.max(next.range.end);
                    true
                } else {
                    false
                }
            });
        }
        self.spans
    }
}

impl Program {
    /// Source identity survives native linking and predicate wrappers. Physical
    /// encodings and current selections keep their independent lifetimes.
    pub fn source_lifetime_key(&self) -> (u64, Weak<dyn Send + Sync>) {
        let source = &self.0.source;
        (
            source.identity,
            Arc::downgrade(source) as Weak<dyn Send + Sync>,
        )
    }

    /// Requalify only removed Mapping owners before lending their projection.
    pub fn cpu_inputs(&self, device: &Device) -> Result<&CpuInputs, Error> {
        if !Arc::ptr_eq(&self.0.ctx, device.context()) {
            return Err(Error::WrongDevice);
        }
        self.0.validate(&device.maps)?;
        Ok(&self.0.source.metadata().cpu)
    }

    /// Geometry only. Ordered use must still qualify the original source.
    pub fn sealed_cpu_inputs(&self) -> Option<&CpuInputs> {
        Some(&self.0.source.sealed_metadata()?.cpu)
    }
}
