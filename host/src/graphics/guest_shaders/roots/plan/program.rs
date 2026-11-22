//! Source-static access shape. Invocation reads keep exact original range authority.
use super::*;
use crate::graphics::guest_shaders::banks::program::Shape;

enum Bound {
    Uniform(usize, u32),
    Storage(usize, u32),
}
struct Root {
    index: usize,
    permission: u32,
    span: Result<(usize, usize), Failure>,
}

pub(in crate::graphics::guest_shaders) struct Program {
    bounds: Box<[Bound]>,
    roots: Box<[Root]>,
    source_unknown: u32,
    covered: [u64; 2],
    candidates: candidates::Program,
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
                Some(Root {
                    index,
                    permission,
                    span,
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
            roots: roots.into_boxed_slice(),
            source_unknown,
            covered: counts.covered,
            candidates: candidates::Program::new(analysis, banks),
        }
    }

    pub fn capture(
        &self,
        analysis: &n::Analysis,
        input: &dyn BindingRead,
        banks: &Banks,
        source: &n::Source,
        launch: Launch,
        program: &n::ScalarProgram,
    ) -> Result<Vec<Window>, BootFault> {
        if analysis.global_access & ACCESS == 0 {
            return Ok(Vec::new());
        }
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
        let (groups, local) = match launch {
            Launch::Compute(groups) => (groups, analysis.program.local_size),
            _ => ([0; 3], [0; 3]),
        };
        let mut evaluator = None;
        let mut windows = Vec::new();
        let mut counts = Counts {
            covered: self.covered,
            ..Default::default()
        };
        let bound_access = common_bound_access(&bound);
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
                    &bound,
                    evaluator.get_or_insert_with(|| program.evaluator(groups, local)),
                    &mut windows,
                )
            });
            match result {
                Ok(()) => {
                    for (i, bit) in [n::ACCESS_READ, n::ACCESS_WRITE].into_iter().enumerate() {
                        counts.exact[i] += u64::from(root.permission & bit != 0);
                    }
                }
                Err(failure) => counts.failed(failure, root.permission),
            }
        }
        let fallback = self.source_unknown | counts.fallback();
        windows.extend(bound.iter().filter_map(|window| {
            let access = window.access & fallback;
            (access != 0).then_some(Window { access, ..*window })
        }));
        self.candidates
            .append(analysis, banks, source, launch, program, &mut windows);
        let windows = coalesce(windows);
        trace(
            source,
            self.source_unknown,
            fallback,
            &counts,
            &bound,
            &windows,
        );
        Ok(windows)
    }

    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(self)
            + std::mem::size_of_val(self.bounds.as_ref())
            + std::mem::size_of_val(self.roots.as_ref())
            + self.candidates.retained_bytes()
    }
}
