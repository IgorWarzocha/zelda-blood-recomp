//! Source-static access shape. Invocation reads keep exact original range authority.
use super::*;
use crate::graphics::guest_shaders::banks::{
    Bank, BindingTable, BufferOwners,
    program::{Program as BankProgram, Shape},
};
use std::sync::OnceLock;

struct TableBounds {
    table: BindingTable,
    count: u8,
    access: u32,
    run: Option<usize>,
}

impl TableBounds {
    fn mask(&self) -> u64 {
        let first = match self.table {
            BindingTable::Uniform => BufferOwners::uniform_bit(0),
            BindingTable::Storage => BufferOwners::storage_bit(0),
            _ => unreachable!("declared buffer table"),
        };
        ((1u64 << self.count) - 1) * first
    }
}

struct Root {
    index: usize,
    permission: u32,
    span: Result<(usize, usize), Failure>,
}

pub(in crate::graphics::guest_shaders) struct Program {
    bounds: [TableBounds; 2],
    pub fallback_mask: u64,
    mask: u64,
    roots: Box<[Root]>,
    source_unknown: u32,
    covered: [u64; 2],
    candidates: candidates::Program,
}

pub(in crate::graphics::guest_shaders) struct Bounds {
    original: Box<[Window]>,
    common_access: u32,
    fallback: [OnceLock<Arc<[Window]>>; 4],
}

impl Bounds {
    pub fn empty() -> Arc<Self> {
        static EMPTY: OnceLock<Arc<Bounds>> = OnceLock::new();
        EMPTY
            .get_or_init(|| {
                Arc::new(Bounds {
                    original: Box::default(),
                    common_access: ACCESS,
                    fallback: Default::default(),
                })
            })
            .clone()
    }

    pub fn same(&self, other: &Self) -> bool {
        self.original == other.original
    }

    fn masked(&self, fallback: u32) -> impl Iterator<Item = Window> + '_ {
        self.original.iter().filter_map(move |window| {
            let access = window.access & fallback;
            (access != 0).then_some(Window { access, ..*window })
        })
    }

    fn canonical(&self, fallback: u32) -> Arc<[Window]> {
        let read = usize::from(fallback & n::ACCESS_READ != 0);
        let write = usize::from(fallback & n::ACCESS_WRITE != 0);
        self.fallback[read | write << 1]
            .get_or_init(|| coalesce(self.masked(fallback).collect()).into())
            .clone()
    }
}

impl Program {
    pub fn new(analysis: &n::Analysis, banks: &BankProgram) -> Self {
        let access = analysis.global_access & ACCESS;
        let layout = analysis.program.driver;
        let bounds = [
            (
                BindingTable::Uniform,
                layout.uniform_buffers,
                access & n::ACCESS_READ,
            ),
            (BindingTable::Storage, layout.storage_buffers, access),
        ]
        .map(|(table, count, access)| {
            let count = if access == 0 { 0 } else { count };
            TableBounds {
                table,
                count,
                access,
                run: banks.driver_run(table, count),
            }
        });
        let mut represented = analysis.unresolved_global_access & ACCESS;
        let mut roots: Vec<_> = analysis
            .indexed_global_roots
            .iter()
            .enumerate()
            .filter_map(|(index, root)| {
                let permission = root.access & access;
                if permission == 0 {
                    return None;
                }
                represented |= permission;
                let span = if root.path.depth != 0 {
                    Err(Failure::Authority)
                } else if let Some(Shape::Immutable(len)) = banks.shapes.get(usize::from(root.bank))
                {
                    let byte = root.byte as usize;
                    if root.stride == 0 || !byte.is_multiple_of(4) || *len < 8 || byte > *len - 8 {
                        Err(Failure::Boundary)
                    } else {
                        Ok((byte, *len))
                    }
                } else {
                    Err(Failure::Authority)
                };
                Some(Root {
                    index,
                    permission,
                    span,
                })
            })
            .collect();
        let source_unknown = (analysis.unresolved_global_access | access & !represented) & access;
        let bound_access = bounds
            .iter()
            .filter(|b| b.count != 0)
            .fold(ACCESS, |access, b| access & b.access);
        let mask = bounds.iter().fold(0, |mask, b| mask | b.mask());
        let fallback_mask = bounds
            .iter()
            .filter(|b| b.run.is_none())
            .fold(0, |mask, b| mask | b.mask());
        let mut counts = Counts::default();
        roots.retain(|root| {
            let emitted = analysis.indexed_global_roots[root.index].access & ACCESS;
            if emitted & !(source_unknown & bound_access) == 0 {
                counts.covered(root.permission);
                false
            } else {
                true
            }
        });
        Self {
            bounds,
            fallback_mask,
            mask,
            roots: roots.into_boxed_slice(),
            source_unknown,
            covered: counts.covered,
            candidates: candidates::Program::new(analysis, &banks.shapes),
        }
    }

    pub fn owner_mask(&self) -> u64 {
        self.mask
    }

    pub fn same_captured_bounds(&self, prior: &Banks, current: &Banks) -> bool {
        match (&prior.banks[0], &current.banks[0]) {
            (Bank::Private(old), Bank::Private(now)) => {
                Arc::ptr_eq(old, now)
                    || self
                        .bounds
                        .iter()
                        .filter_map(|b| b.run)
                        .all(|i| now.same_run_owner(old, i))
            }
            _ => self.bounds.iter().all(|b| b.run.is_none()),
        }
    }

    pub fn capture_bounds(
        &self,
        input: &dyn BindingRead,
        banks: &Banks,
    ) -> Result<Bounds, BootFault> {
        let mut bound = Vec::new();
        for table in &self.bounds {
            let mut admit = |range: Range| {
                if range.address != 0 && range.size != 0 {
                    bound.push(Window {
                        range,
                        access: table.access,
                    });
                }
            };
            if let Some(run) = table.run {
                let Bank::Private(driver) = &banks.banks[0] else {
                    unreachable!("captured declared buffer run")
                };
                for &(address, size) in driver.buffer_ranges(run) {
                    admit(Range {
                        address,
                        size: u64::from(size),
                    });
                }
            } else {
                for i in 0..usize::from(table.count) {
                    admit(match table.table {
                        BindingTable::Uniform => input.uniform(i)?,
                        BindingTable::Storage => input.storage(i)?,
                        _ => unreachable!("declared buffer table"),
                    });
                }
            }
        }
        Ok(Bounds {
            common_access: common_bound_access(&bound),
            original: bound.into_boxed_slice(),
            fallback: Default::default(),
        })
    }

    pub fn capture(
        &self,
        analysis: &n::Analysis,
        bounds: &Bounds,
        banks: &Banks,
        source: &n::Source,
        launch: Launch,
        program: &n::ScalarProgram,
    ) -> Arc<[Window]> {
        if analysis.global_access & ACCESS == 0 {
            return Arc::default();
        }
        let bound = &bounds.original;
        let (groups, local) = match launch {
            Launch::Compute(groups) => (groups, analysis.program.local_size),
            _ => ([0; 3], [0; 3]),
        };
        let mut evaluator = None;
        let mut windows = Vec::new();
        let mut enclosed = Vec::new();
        let mut counts = Counts {
            covered: self.covered,
            ..Default::default()
        };
        let bound_access = bounds.common_access;
        for root in &self.roots {
            let emitted = analysis.indexed_global_roots[root.index].access & ACCESS;
            if emitted & !((self.source_unknown | counts.fallback()) & bound_access) == 0 {
                counts.covered(root.permission);
                continue;
            }
            let result = root.span.and_then(|span| {
                admit_range(
                    &analysis.indexed_global_roots[root.index],
                    span,
                    banks,
                    source,
                    launch,
                    bound,
                    evaluator.get_or_insert_with(|| program.evaluator(groups, local)),
                    &mut windows,
                    &mut enclosed,
                )
            });
            match result {
                Ok(Precision::EnclosedRead) => counts.enclosed_reads += 1,
                Ok(Precision::Exact) => {
                    for (i, bit) in [n::ACCESS_READ, n::ACCESS_WRITE].into_iter().enumerate() {
                        counts.exact[i] += u64::from(root.permission & bit != 0);
                    }
                }
                Err(failure) => counts.failed(failure, root.permission),
            }
        }
        let fallback = self.source_unknown | counts.fallback();
        if fallback & n::ACCESS_READ == 0 {
            windows.append(&mut enclosed);
        }
        let candidate_start = windows.len();
        self.candidates.append(
            analysis,
            banks,
            source,
            launch,
            program,
            (bound, fallback),
            &mut windows,
        );
        let windows = if windows.is_empty() {
            // Bound-only invocations use their original canonical union even
            // if unrelated C0 payload or launch values changed.
            bounds.canonical(fallback)
        } else {
            // Keep original declaration order on the overflow/fault path.
            windows.splice(candidate_start..candidate_start, bounds.masked(fallback));
            coalesce(windows).into()
        };
        trace(
            source,
            self.source_unknown,
            fallback,
            &counts,
            bound,
            &windows,
        );
        windows
    }

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + std::mem::size_of_val(self.roots.as_ref())
            + self.candidates.retained_bytes()
    }
}
