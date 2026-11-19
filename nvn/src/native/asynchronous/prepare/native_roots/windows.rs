//! Narrow original root allocations only with complete compiler address bounds.
use super::*;
use crate::native::DeviceSession;
use crate::native::virtual_pool::PoolInfo;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub(super) struct Windows<'a> {
    source: &'a n::Source,
    info: n::ProgramInfo,
    groups: Option<[u32; 3]>,
    unresolved: u32,
    evaluator: Option<n::ScalarEvaluator>,
}

impl<'a> Windows<'a> {
    pub(super) fn new(
        source: &'a n::Source,
        analysis: &n::Analysis,
        groups: Option<[u32; 3]>,
    ) -> Self {
        Self {
            source,
            info: analysis.program,
            groups,
            unresolved: analysis.unresolved_global_access,
            evaluator: None,
        }
    }

    pub(super) fn select(
        &mut self,
        root: &n::GlobalRoot,
        hop: Option<i32>,
        pointer: u64,
        object: Range,
        runtime: &DeviceSession,
        pool: PoolInfo,
    ) -> Range {
        let window = if let Some(offset) = hop {
            // PointerPath offsets describe the exact 64-bit word used for
            // discovery. The original shader load also has its own consumer
            // fact, including any bytes outside this pair (e.g. LDG.128).
            if self.unresolved & n::ACCESS_READ == 0 {
                contained(object, pointer, i64::from(offset), i64::from(offset), 8)
            } else {
                None
            }
        } else {
            self.leaf(root, pointer, object)
        };
        let constant_leaf = hop.is_none()
            && root
                .extent
                .displacement
                .as_ref()
                .is_some_and(|d| d.terms.is_empty());
        // Preserve failure of the original allocation and its full mapping
        // before changing an admission. Only the old constant-leaf route
        // already performs its (narrower) historical mapping check.
        let selected = window
            .filter(|window| {
                window.size < object.size && (constant_leaf || full_mapping(runtime, pool, object))
            })
            .unwrap_or(object);
        if object.size >= 32 * 1024 * 1024 {
            self.observe(root, hop, object, selected);
        }
        selected
    }

    fn leaf(&mut self, root: &n::GlobalRoot, pointer: u64, object: Range) -> Option<Range> {
        let displacement = root.extent.displacement.as_ref()?;
        let width = root.extent.bytes;
        if width == 0 {
            return None;
        }
        if displacement.terms.is_empty() {
            return contained(
                object,
                pointer,
                displacement.constant,
                displacement.constant,
                width,
            );
        }
        // Bound additional scalar proof work to large captured objects.
        if self.unresolved & root.access != 0 || object.size < 64 * 1024 {
            return None;
        }
        let compute = self.info.stage == n::Stage::Compute;
        let groups = self.groups;
        let info = self.info;
        let source = self.source;
        let evaluator = self.evaluator.get_or_insert_with(|| {
            let domain = if compute {
                // An indirect grid is opaque here. Enclose its full U32
                // domain, never sample a guessed launch size. Overflow in a
                // global-ID bound rejects this proof in the evaluator.
                groups.unwrap_or([u32::MAX; 3])
            } else {
                // No dispatch builtins have a known graphics domain.
                [0; 3]
            };
            n::ScalarEvaluator::new(domain, info.local_size)
        });
        let bounds = displacement.evaluate_with(|expression| {
            evaluator.enclosing(expression, &mut |bank, byte| {
                match bank {
                    0 if compute && (4..16).contains(&byte) && byte.is_multiple_of(4) => {
                        groups.map(|groups| groups[(byte as usize - 4) / 4])
                    }
                    1 if byte.is_multiple_of(4)
                        && byte
                            .checked_add(4)
                            .is_some_and(|end| end <= info.constants_bytes) =>
                    {
                        let start = info.constants_offset as usize + byte as usize;
                        Some(u32::from_le_bytes(
                            source.code().get(start..start + 4)?.try_into().ok()?,
                        ))
                    }
                    // This capture never validates a displacement by reading
                    // mutable driver words or a later canonical UBO image.
                    _ => None,
                }
            })
        })?;
        contained(object, pointer, bounds.min, bounds.max, width)
    }

    fn observe(&self, root: &n::GlobalRoot, hop: Option<i32>, object: Range, selected: Range) {
        if !platform::frame_trace::active() {
            return;
        }
        static SAMPLES: AtomicUsize = AtomicUsize::new(0);
        if SAMPLES.fetch_add(1, Relaxed) >= 64 {
            return;
        }
        eprintln!(
            "nvn.root_capture_window source={:02x?} stage={:?} instruction={:#x} bank={} path_depth={} prefix={} terms={:?} compiler_unresolved={:#x} object_bytes={} selected_bytes={}",
            self.source.identity(),
            self.info.stage,
            root.instruction,
            root.bank,
            root.path.depth,
            hop.is_some(),
            root.extent
                .displacement
                .as_ref()
                .map(|displacement| displacement.terms.len()),
            self.unresolved,
            object.size,
            selected.size,
        );
    }
}

fn contained(object: Range, pointer: u64, min: i64, max: i64, width: u32) -> Option<Range> {
    let start = pointer.checked_add_signed(min)?;
    let end = pointer
        .checked_add_signed(max)?
        .checked_add(u64::from(width))?;
    let limit = object.address.checked_add(object.size)?;
    (start < end && start >= object.address && end <= limit).then(|| Range {
        address: start,
        size: end - start,
    })
}

fn full_mapping(runtime: &DeviceSession, pool: PoolInfo, object: Range) -> bool {
    let Ok(catalog) = runtime.pool_catalog() else {
        return false;
    };
    let Ok(mapped) = catalog.resolve_range(object.address, object.size) else {
        return false;
    };
    let current = mapped.info();
    current.serial == pool.serial
        && current.generation == pool.generation
        && mapped
            .single_span()
            .is_some_and(|span| span.size == object.size && span.cpu_address.is_some())
}
