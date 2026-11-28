//! Source-static access shape. Invocation reads keep exact original range authority.
use super::*;
use crate::graphics::guest_shaders::banks::{BufferOwners, program::Shape};
use std::sync::OnceLock;

enum Bound {
    Uniform(usize, u32),
    Storage(usize, u32),
}
struct Root {
    index: usize,
    permission: u32,
    span: Result<(usize, usize), Failure>,
    extent: ExtentPlan,
}

fn compile_extent(
    root: &n::IndexedGlobalRoot,
    immutable_banks: u32,
    compute: bool,
) -> ExtentPlan {
    let Some(displacement) = root.extent.displacement.as_ref() else {
        return ExtentPlan::Fail;
    };
    let read_only = root.access & ACCESS == n::ACCESS_READ;
    let mut plans = Vec::with_capacity(displacement.terms.len());
    let mut all_static = true;
    for (term, _) in displacement.terms.scaled() {
        let (cbuf_mask, has_builtin) = term.dependency_shape();
        if cbuf_mask & !immutable_banks != 0 {
            if !read_only {
                return ExtentPlan::Fail;
            }
            plans.push(TermPlan::Static {
                bounds: term.static_range().unwrap_or((0, u32::MAX)),
                opaque: true,
            });
        } else if cbuf_mask == 0 && (!compute || !has_builtin) {
            let enclosing =
                n::ScalarEvaluator::new([0; 3], [0; 3]).enclosing(term, &mut |_, _| None);
            if let Some(bounds) = enclosing {
                plans.push(TermPlan::Static {
                    bounds,
                    opaque: false,
                });
            } else if read_only {
                plans.push(TermPlan::Static {
                    bounds: term.static_range().unwrap_or((0, u32::MAX)),
                    opaque: true,
                });
            } else {
                return ExtentPlan::Fail;
            }
        } else {
            all_static = false;
            plans.push(TermPlan::Dynamic {
                fallback: read_only.then(|| term.static_range().unwrap_or((0, u32::MAX))),
            });
        }
    }
    if all_static {
        let mut opaque = false;
        let mut index = 0usize;
        match displacement.evaluate_with(|_| {
            let TermPlan::Static {
                bounds,
                opaque: term_opaque,
            } = plans[index]
            else {
                unreachable!()
            };
            index += 1;
            opaque |= term_opaque;
            Some(bounds)
        }) {
            Some(extent) => ExtentPlan::Static { extent, opaque },
            None => ExtentPlan::Fail,
        }
    } else {
        ExtentPlan::Dynamic(plans.into_boxed_slice())
    }
}

pub(in crate::graphics::guest_shaders) struct Program {
    bounds: Box<[Bound]>,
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
    pub fn new(analysis: &n::Analysis, banks: &[Shape; n::CBUF_COUNT]) -> Self {
        let access = analysis.global_access & ACCESS;
        let bounds: Box<[_]> = (0..usize::from(analysis.program.driver.uniform_buffers))
            .filter(|_| access & n::ACCESS_READ != 0)
            .map(|i| Bound::Uniform(i, n::ACCESS_READ))
            .chain(
                (0..usize::from(analysis.program.driver.storage_buffers))
                    .filter(|_| access != 0)
                    .map(|i| Bound::Storage(i, access)),
            )
            .collect();
        let immutable_banks = banks
            .iter()
            .enumerate()
            .fold(0u32, |mask, (slot, shape)| {
                if matches!(shape, Shape::Immutable(_)) {
                    mask | (1u32 << slot)
                } else {
                    mask
                }
            });
        let compute = analysis.program.stage == n::Stage::Compute;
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
                } else if let Some(Shape::Immutable(len)) = banks.get(usize::from(root.bank)) {
                    let byte = root.byte as usize;
                    if root.stride == 0 || !byte.is_multiple_of(4) || *len < 8 || byte > *len - 8 {
                        Err(Failure::Boundary)
                    } else {
                        Ok((byte, *len))
                    }
                } else {
                    Err(Failure::Authority)
                };
                let extent = if span.is_ok() {
                    compile_extent(root, immutable_banks, compute)
                } else {
                    ExtentPlan::Fail
                };
                Some(Root {
                    index,
                    permission,
                    span,
                    extent,
                })
            })
            .collect();
        let source_unknown = (analysis.unresolved_global_access | access & !represented) & access;
        let bound_access = bounds.iter().fold(ACCESS, |access, bound| {
            access
                & match *bound {
                    Bound::Uniform(_, permission) | Bound::Storage(_, permission) => permission,
                }
        });
        let mask = bounds.iter().fold(0, |mask, bound| {
            mask | match *bound {
                Bound::Uniform(i, _) => BufferOwners::uniform_bit(i),
                Bound::Storage(i, _) => BufferOwners::storage_bit(i),
            }
        });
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
            mask,
            roots: roots.into_boxed_slice(),
            source_unknown,
            covered: counts.covered,
            candidates: candidates::Program::new(analysis, banks),
        }
    }

    pub fn owner_mask(&self) -> u64 {
        self.mask
    }

    pub fn uses_graphics_launch(&self, analysis: &n::Analysis) -> bool {
        if analysis.program.stage == n::Stage::Compute || analysis.global_access & ACCESS == 0 {
            return false;
        }
        const LAUNCH: [usize; 6] = [0x644, 0x648, 0x8e0, 0x8e4, 0x8e8, 0x8f0];
        let hits = |byte: usize, len: usize| {
            LAUNCH
                .iter()
                .any(|&at| byte < at + 4 && at < byte.saturating_add(len))
        };
        for root in &self.roots {
            let indexed = &analysis.indexed_global_roots[root.index];
            if indexed.bank == 0
                && let Ok((byte, len)) = root.span
                && (byte..=len - 8)
                    .step_by(indexed.stride as usize)
                    .any(|at| hits(at, 8))
            {
                return true;
            }
        }
        analysis
            .global_roots
            .iter()
            .any(|root| root.bank == 0 && hits(root.byte as usize, 8))
    }

    pub fn capture_bounds(&self, input: &dyn BindingRead) -> Result<Bounds, BootFault> {
        let mut bound = Vec::with_capacity(self.bounds.len());
        for read in &self.bounds {
            let (range, access) = match *read {
                Bound::Uniform(i, access) => (input.uniform(i)?, access),
                Bound::Storage(i, access) => (input.storage(i)?, access),
            };
            if range.address != 0 && range.size != 0 {
                bound.push(Window { range, access });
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
        let mut windows = Vec::with_capacity(bound.len());
        let mut enclosed = Vec::with_capacity(bound.len());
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
                    &root.extent,
                    banks,
                    source,
                    launch,
                    bound,
                    program,
                    (groups, local),
                    &mut evaluator,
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
            + std::mem::size_of_val(self.bounds.as_ref())
            + std::mem::size_of_val(self.roots.as_ref())
            + self
                .roots
                .iter()
                .map(|root| match &root.extent {
                    ExtentPlan::Dynamic(terms) => std::mem::size_of_val(terms.as_ref()),
                    _ => 0,
                })
                .sum::<usize>()
            + self.candidates.retained_bytes()
    }
}
