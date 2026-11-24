//! Replace whole-binding access with exhaustive, immutable consumer ranges.
//! Unknown source alternatives and failed queued resolution retain their own
//! access classes. Candidate discovery never establishes completeness.
use super::*;
mod enclosure;
mod program;
pub(in crate::graphics::guest_shaders) use program::{Bounds, Program};

const ACCESS: u32 = n::ACCESS_READ | n::ACCESS_WRITE;

#[derive(Clone, Copy)]
enum Failure {
    Authority,
    Expression,
    Boundary,
}

#[derive(Default)]
struct Counts {
    exact: [u64; 2],
    covered: [u64; 2],
    authority: u32,
    expression: u32,
    boundary: u32,
    enclosed_reads: u64,
}

impl Counts {
    fn covered(&mut self, permission: u32) {
        for (i, bit) in [n::ACCESS_READ, n::ACCESS_WRITE].into_iter().enumerate() {
            self.covered[i] += u64::from(permission & bit != 0);
        }
    }

    fn failed(&mut self, failure: Failure, access: u32) {
        match failure {
            Failure::Authority => self.authority |= access,
            Failure::Expression => self.expression |= access,
            Failure::Boundary => self.boundary |= access,
        }
    }

    fn fallback(&self) -> u32 {
        self.authority | self.expression | self.boundary
    }
}

pub(in crate::graphics::guest_shaders) fn windows(
    analysis: &n::Analysis,
    bindings: &Bindings,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    program: &n::ScalarProgram,
) -> Vec<Window> {
    let access = analysis.global_access & ACCESS;
    if access == 0 {
        return Vec::new();
    }
    let info = analysis.program;
    let bound: Vec<_> = bindings.ubo[..usize::from(info.driver.uniform_buffers)]
        .iter()
        .map(|&range| Window {
            range,
            access: access & n::ACCESS_READ,
        })
        .chain(
            bindings.ssbo[..usize::from(info.driver.storage_buffers)]
                .iter()
                .map(|&range| Window { range, access }),
        )
        .filter(|w| w.range.address != 0 && w.range.size != 0 && w.access != 0)
        .collect();
    // Missing geometry does not invent one invocation. Constant expressions
    // and source-bounded scalar values still resolve without any builtin.
    let (groups, local) = match launch {
        Launch::Compute(groups) => (groups, info.local_size),
        _ => ([0; 3], [0; 3]),
    };
    let mut evaluator = None;
    let mut windows = Vec::new();
    let mut enclosed = Vec::new();
    let mut counts = Counts::default();
    let represented = analysis.indexed_global_roots.iter().fold(
        analysis.unresolved_global_access & ACCESS,
        |accesses, root| accesses | root.access & access,
    );
    let source_unknown = (analysis.unresolved_global_access | access & !represented) & access;
    let bound_access = common_bound_access(&bound);
    for root in &analysis.indexed_global_roots {
        let permission = root.access & access;
        if permission == 0 {
            continue;
        }
        if root.access & ACCESS & !((source_unknown | counts.fallback()) & bound_access) == 0 {
            counts.covered(permission);
            continue;
        }
        match admit(
            root,
            banks,
            source,
            launch,
            &bound,
            evaluator.get_or_insert_with(|| program.evaluator(groups, local)),
            &mut windows,
            &mut enclosed,
        ) {
            Ok(Precision::EnclosedRead) => counts.enclosed_reads += 1,
            Ok(Precision::Exact) => {
                for (i, bit) in [n::ACCESS_READ, n::ACCESS_WRITE].into_iter().enumerate() {
                    counts.exact[i] += u64::from(permission & bit != 0);
                }
            }
            Err(failure) => counts.failed(failure, permission),
        }
    }
    // Only the converged indexed analysis proves coverage. The older roots
    // are may-candidates, including consumers whose other producers are unknown.
    let fallback = source_unknown | counts.fallback();
    if fallback & n::ACCESS_READ == 0 {
        windows.append(&mut enclosed);
    }
    windows.extend(bound.iter().filter_map(|window| {
        let access = window.access & fallback;
        (access != 0).then_some(Window { access, ..*window })
    }));
    candidates::append(analysis, banks, source, launch, program, &mut windows);
    let windows = coalesce(windows);
    trace(source, source_unknown, fallback, &counts, &bound, &windows);
    windows
}

/// Refinement cannot add an interval when fallback already covers every bound
/// it is allowed to choose, with all of the permissions it would emit. Uniform
/// READ bounds must not cover a WRITE refinement merely by containing its bytes.
fn common_bound_access(bound: &[Window]) -> u32 {
    bound
        .iter()
        .fold(ACCESS, |access, window| access & window.access)
}

fn admit(
    root: &n::IndexedGlobalRoot,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    bound: &[Window],
    evaluator: &mut n::ScalarEvaluator,
    windows: &mut Vec<Window>,
    enclosed: &mut Vec<Window>,
) -> Result<Precision, Failure> {
    // GPU table loads and even currently CPU-readable guest bytes can change
    // in an earlier queued command. They need an original queued authority
    // witness, which candidate/history capture deliberately does not provide.
    if root.path.depth != 0 {
        return Err(Failure::Authority);
    }
    let len = match banks.banks.get(usize::from(root.bank)) {
        Some(Bank::Bytes(bytes)) => bytes.len(),
        Some(Bank::Source { len, .. }) => *len,
        _ => return Err(Failure::Authority),
    };
    let byte = root.byte as usize;
    if root.stride == 0 || !byte.is_multiple_of(4) || len < 8 || byte > len - 8 {
        return Err(Failure::Boundary);
    }
    admit_range(
        root,
        (byte, len),
        banks,
        source,
        launch,
        bound,
        evaluator,
        windows,
        enclosed,
    )
}

enum Precision {
    Exact,
    EnclosedRead,
}

fn admit_range(
    root: &n::IndexedGlobalRoot,
    (byte, len): (usize, usize),
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    bound: &[Window],
    evaluator: &mut n::ScalarEvaluator,
    windows: &mut Vec<Window>,
    enclosed: &mut Vec<Window>,
) -> Result<Precision, Failure> {
    let mut word = |bank, byte| banks.word(source, launch, bank, byte);
    let shape = &root.extent;
    let displacement = shape.displacement.as_ref().ok_or(Failure::Expression)?;
    let read_only = root.access & ACCESS == n::ACCESS_READ;
    let mut opaque = false;
    let extent = displacement
        .evaluate_with(|term| {
            evaluator.enclosing(term, &mut word).or_else(|| {
                opaque = true;
                read_only.then(|| term.static_range().unwrap_or((0, u32::MAX)))
            })
        })
        .ok_or(Failure::Expression)?;
    let mut clip = |word: &mut _| {
        enclosure::clip(root, (byte, len), extent, bound, word, enclosed)?;
        Ok(Precision::EnclosedRead)
    };
    if opaque {
        // A mutable selector still contributes a zero-extended U32 word.
        // Admit only intersections with the original bound permissions.
        return clip(&mut word);
    }
    // Driver/source/root banks fault on an out-of-range word. The guest
    // uniform banks that can instead return partial zeros were excluded above.
    for at in (byte..=len - 8).step_by(root.stride as usize) {
        let at = u32::try_from(at).map_err(|_| Failure::Boundary)?;
        let pointer = word(root.bank, at)
            .zip(at.checked_add(4).and_then(|at| word(root.bank, at)))
            .map(|(lo, hi)| u64::from(lo) | u64::from(hi) << 32)
            .ok_or(Failure::Authority)?;
        let (start, end) = pointer
            .checked_add_signed(extent.min)
            .zip(
                pointer
                    .checked_add_signed(extent.max)
                    .and_then(|end| end.checked_add(u64::from(shape.bytes))),
            )
            .filter(|(start, end)| start < end)
            .ok_or(Failure::Boundary)?;
        // A complete consumer range must fit a queued logical binding. The
        // resident owner resolves its actual mappings, preserving sparse holes
        // and mapping incarnations. Unbound nominees retain ordinary fallback.
        if !bound.iter().any(|window| {
            window.range.address <= start
                && window
                    .range
                    .address
                    .checked_add(window.range.size)
                    .is_some_and(|bound| end <= bound)
        }) {
            // A proved interval can cover several declarations or include
            // inaccessible holes. Narrow fallback without changing either.
            if read_only && extent.min != extent.max {
                return clip(&mut word);
            }
            return Err(Failure::Boundary);
        }
        windows.push(Window {
            range: Range {
                address: start,
                size: end - start,
            },
            access: root.access & ACCESS,
        });
    }
    Ok(Precision::Exact)
}

/// Coalesce logical declarations before acquiring physical owners. Interior
/// READ/WRITE boundaries and holes survive; publication proves each backing.
fn coalesce(mut windows: Vec<Window>) -> Vec<Window> {
    // Keep invalid declarations for the normal mapping fault path.
    if windows
        .iter()
        .any(|w| w.range.address.checked_add(w.range.size).is_none())
    {
        return windows;
    }
    windows.retain(|w| w.range.size != 0 && w.access & ACCESS != 0);
    if windows.len() <= 1 {
        return windows;
    }
    let mut edges = Vec::with_capacity(windows.len() * 2);
    for window in &windows {
        let end = window.range.address + window.range.size;
        edges.push((window.range.address, window.access, 1i64));
        edges.push((end, window.access, -1));
    }
    edges.sort_unstable_by_key(|edge| edge.0);
    windows.clear();
    let mut active = [0; 2];
    let mut previous = 0;
    for edges in edges.chunk_by(|a, b| a.0 == b.0) {
        let address = edges[0].0;
        let access = (if active[0] > 0 { n::ACCESS_READ } else { 0 })
            | (if active[1] > 0 { n::ACCESS_WRITE } else { 0 });
        if access != 0 {
            if let Some(last) = windows.last_mut().filter(|window| {
                window.access == access && window.range.address + window.range.size == previous
            }) {
                last.range.size += address - previous;
            } else {
                windows.push(Window {
                    range: Range {
                        address: previous,
                        size: address - previous,
                    },
                    access,
                });
            }
        }
        previous = address;
        for &(_, access, delta) in edges {
            for (i, bit) in [n::ACCESS_READ, n::ACCESS_WRITE].into_iter().enumerate() {
                if access & bit != 0 {
                    active[i] += delta;
                }
            }
        }
    }
    windows
}

fn trace(
    source: &n::Source,
    source_unknown: u32,
    fallback: u32,
    counts: &Counts,
    bound: &[Window],
    windows: &[Window],
) {
    if !platform::frame_trace::event_enabled("nvn_global_access_plan") {
        return;
    }
    let bytes = |windows: &[Window], bit| {
        windows
            .iter()
            .filter(|w| w.access & bit != 0)
            .fold(0u64, |n, w| n.saturating_add(w.range.size))
    };
    platform::frame_trace::event(
        "nvn_global_access_plan",
        format_args!(
            "scope=global_access_plan source={} exact_read_roots={} exact_write_roots={} enclosed_read_roots={} covered_read_roots={} covered_write_roots={} read_fallback={} write_fallback={} source_unknown_access={source_unknown} queued_authority_access={} queued_expression_access={} queued_boundary_access={} declared_read_bytes={} declared_write_bytes={} planned_read_bytes={} planned_write_bytes={} planned_windows={}",
            super::super::startup::hex(source.identity()),
            counts.exact[0],
            counts.exact[1],
            counts.enclosed_reads * u64::from(fallback & n::ACCESS_READ == 0),
            counts.covered[0],
            counts.covered[1],
            u8::from(fallback & n::ACCESS_READ != 0),
            u8::from(fallback & n::ACCESS_WRITE != 0),
            counts.authority,
            counts.expression,
            counts.boundary,
            bytes(bound, n::ACCESS_READ),
            bytes(bound, n::ACCESS_WRITE),
            bytes(windows, n::ACCESS_READ),
            bytes(windows, n::ACCESS_WRITE),
            windows.len(),
        ),
    );
}
