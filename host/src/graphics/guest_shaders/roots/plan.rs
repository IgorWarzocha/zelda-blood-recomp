//! Replace whole-binding access with exhaustive, immutable consumer ranges.
//! Unknown source alternatives and failed queued resolution retain their own
//! access classes. Candidate discovery never establishes completeness.
use super::*;
use crate::graphics::guest_shaders::banks::PointerVisitError;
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

/// Refinement cannot add an interval when fallback already covers every bound
/// it is allowed to choose, with all of the permissions it would emit. Uniform
/// READ bounds must not cover a WRITE refinement merely by containing its bytes.
fn common_bound_access(bound: &[Window]) -> u32 {
    bound
        .iter()
        .fold(ACCESS, |access, window| access & window.access)
}

enum Precision {
    Exact,
    EnclosedRead,
}

enum TermPlan {
    Static { bounds: (u32, u32), opaque: bool },
    Dynamic { fallback: Option<(u32, u32)> },
}

enum ExtentPlan {
    Static {
        extent: n::OffsetRange,
        opaque: bool,
    },
    Fail,
    Dynamic(Box<[TermPlan]>),
}

fn admit_range(
    root: &n::IndexedGlobalRoot,
    (byte, len): (usize, usize),
    extent_plan: &ExtentPlan,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    bound: &[Window],
    program: &n::ScalarProgram,
    (groups, local): ([u32; 3], [u32; 3]),
    evaluator: &mut Option<n::ScalarEvaluator>,
    windows: &mut Vec<Window>,
    enclosed: &mut smallvec::SmallVec<[Window; 16]>,
) -> Result<Precision, Failure> {
    let shape = &root.extent;
    let read_only = root.access & ACCESS == n::ACCESS_READ;
    let (extent, opaque) = match extent_plan {
        ExtentPlan::Static { extent, opaque } => (*extent, *opaque),
        ExtentPlan::Fail => return Err(Failure::Expression),
        ExtentPlan::Dynamic(terms) => {
            let displacement = shape.displacement.as_ref().ok_or(Failure::Expression)?;
            let mut word = |bank, byte| banks.word(source, launch, bank, byte);
            let mut opaque = false;
            let mut index = 0usize;
            let evaluator = evaluator.get_or_insert_with(|| program.evaluator(groups, local));
            let extent = displacement
                .evaluate_with(|term| {
                    let plan = &terms[index];
                    index += 1;
                    match *plan {
                        TermPlan::Static {
                            bounds,
                            opaque: term_opaque,
                        } => {
                            opaque |= term_opaque;
                            Some(bounds)
                        }
                        TermPlan::Dynamic { fallback } => {
                            evaluator.enclosing(term, &mut word).or_else(|| {
                                opaque = true;
                                fallback
                            })
                        }
                    }
                })
                .ok_or(Failure::Expression)?;
            (extent, opaque)
        }
    };
    if opaque {
        // A mutable selector still contributes a zero-extended U32 word.
        // Admit only intersections with the original bound permissions.
        clip_enclosure(
            root,
            (byte, len),
            extent,
            banks,
            source,
            launch,
            bound,
            enclosed,
        )?;
        return Ok(Precision::EnclosedRead);
    }
    // Driver/source/root banks fault on an out-of-range word. The guest
    // uniform banks that can instead return partial zeros were excluded above.
    let can_clip = read_only && extent.min != extent.max;
    let windows_watermark = windows.len();
    let enclosed_watermark = enclosed.len();
    let mut clipping = false;
    let result = banks.visit_pointers(
        source,
        launch,
        root.bank,
        byte,
        len,
        root.stride as usize,
        |pointer| {
            let (start, end) = pointer
                .checked_add_signed(extent.min)
                .zip(
                    pointer
                        .checked_add_signed(extent.max)
                        .and_then(|end| end.checked_add(u64::from(shape.bytes))),
                )
                .filter(|(start, end)| start < end)
                .ok_or(Failure::Boundary)?;
            if !clipping {
                // A complete consumer range must fit a queued logical binding. The
                // resident owner resolves its actual mappings, preserving sparse holes
                // and mapping incarnations. Unbound nominees retain ordinary fallback.
                if bound.iter().any(|window| {
                    window.range.address <= start
                        && window
                            .range
                            .address
                            .checked_add(window.range.size)
                            .is_some_and(|bound| end <= bound)
                }) {
                    windows.push(Window {
                        range: Range {
                            address: start,
                            size: end - start,
                        },
                        access: root.access & ACCESS,
                    });
                    return Ok(());
                }
                // A proved interval can cover several declarations or include
                // inaccessible holes. Narrow fallback without changing either.
                if !can_clip {
                    return Err(Failure::Boundary);
                }
                // Keep declaration overflow on its original mapping/fault path.
                if bound
                    .iter()
                    .any(|w| w.range.address.checked_add(w.range.size).is_none())
                {
                    return Err(Failure::Boundary);
                }
                enclosed.extend(windows.drain(windows_watermark..));
                clipping = true;
            }
            push_clipped(bound, start, end, enclosed);
            Ok(())
        },
    );
    match result {
        Ok(()) => Ok(if clipping {
            Precision::EnclosedRead
        } else {
            Precision::Exact
        }),
        Err(err) => {
            if clipping {
                enclosed.truncate(enclosed_watermark);
            }
            Err(match err {
                PointerVisitError::Authority => Failure::Authority,
                PointerVisitError::Boundary => Failure::Boundary,
                PointerVisitError::Visitor(failure) => failure,
            })
        }
    }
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
    let first_access = windows[0].access & ACCESS;
    if windows.iter().all(|w| (w.access & ACCESS) == first_access) {
        windows.sort_unstable_by_key(|w| w.range.address);
        let mut write = 0;
        windows[0].access = first_access;
        for read in 1..windows.len() {
            let cur_end = windows[write].range.address + windows[write].range.size;
            let next = windows[read].range;
            if next.address <= cur_end {
                let new_end = cur_end.max(next.address + next.size);
                windows[write].range.size = new_end - windows[write].range.address;
            } else {
                write += 1;
                windows[write] = Window {
                    range: next,
                    access: first_access,
                };
            }
        }
        windows.truncate(write + 1);
        return windows;
    }
    let mut edges: smallvec::SmallVec<[(u64, u32, i32); 32]> =
        smallvec::SmallVec::with_capacity(windows.len() * 2);
    for window in &windows {
        let end = window.range.address + window.range.size;
        edges.push((window.range.address, window.access, 1i32));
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

fn push_clipped(
    bound: &[Window],
    start: u64,
    end: u64,
    output: &mut smallvec::SmallVec<[Window; 16]>,
) {
    output.extend(bound.iter().filter_map(|window| {
        let lo = start.max(window.range.address);
        let hi = end.min(window.range.address + window.range.size);
        (lo < hi && window.access & n::ACCESS_READ != 0).then(|| Window {
            range: Range {
                address: lo,
                size: hi - lo,
            },
            access: n::ACCESS_READ,
        })
    }));
}

/// A proved unsigned addend can narrow fallback without observing its value.
fn clip_enclosure(
    root: &n::IndexedGlobalRoot,
    (byte, len): (usize, usize),
    extent: n::OffsetRange,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    bound: &[Window],
    output: &mut smallvec::SmallVec<[Window; 16]>,
) -> Result<(), Failure> {
    // Keep declaration overflow on its original mapping/fault path.
    if bound
        .iter()
        .any(|w| w.range.address.checked_add(w.range.size).is_none())
    {
        return Err(Failure::Boundary);
    }
    let watermark = output.len();
    let result = banks.visit_pointers(
        source,
        launch,
        root.bank,
        byte,
        len,
        root.stride as usize,
        |pointer| {
            let start = pointer
                .checked_add_signed(extent.min)
                .ok_or(Failure::Boundary)?;
            let end = pointer
                .checked_add_signed(extent.max)
                .and_then(|end| end.checked_add(u64::from(root.extent.bytes)))
                .ok_or(Failure::Boundary)?;
            push_clipped(bound, start, end, output);
            Ok(())
        },
    );
    if let Err(err) = result {
        output.truncate(watermark);
        return Err(match err {
            PointerVisitError::Authority => Failure::Authority,
            PointerVisitError::Boundary => Failure::Boundary,
            PointerVisitError::Visitor(failure) => failure,
        });
    }
    Ok(())
}
