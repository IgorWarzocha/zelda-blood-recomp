//! Resolve proven CB64 candidates while their CPU generation is still queued.
//! Candidates do not prove execution, and GPU-only opaque pointers stay opaque.
use super::*;
use crate::native::{
    asynchronous::snapshots::{NativeRoot, NativeRootProof},
    replay::Range,
};
use shader::native as n;
mod pointers;
mod recipes;
pub(super) use recipes::Recipes;

#[derive(Default)]
pub(in crate::native::asynchronous) struct CapturedRoots {
    entries: Vec<NativeRoot>,
    deferred: Vec<usize>,
    inputs: std::collections::HashMap<(u64, usize, usize), GlobalInputs>,
}

pub(in crate::native::asynchronous) struct GlobalInputs {
    pub source: [u8; 32],
    pub analysis: std::sync::Arc<n::Analysis>,
    pub bounds: Box<[Range]>,
}

impl CapturedRoots {
    pub(in crate::native::asynchronous) fn push(&mut self, root: NativeRoot) {
        if root.deferred.is_some() {
            self.deferred.push(self.entries.len());
        }
        self.entries.push(root);
    }

    pub(in crate::native::asynchronous) fn closure_parts(
        &mut self,
    ) -> (&mut [NativeRoot], &[usize]) {
        // Closure may fill proofs and ranges, but not change recipes or order.
        (&mut self.entries, &self.deferred)
    }

    pub(in crate::native::asynchronous) fn into_packet_parts(
        self,
    ) -> (
        Vec<NativeRoot>,
        bool,
        std::collections::HashMap<(u64, usize, usize), GlobalInputs>,
    ) {
        (self.entries, !self.deferred.is_empty(), self.inputs)
    }
}

fn constant_leaf_range(root: &n::GlobalRoot, pointer: u64, allocation: Range) -> Option<Range> {
    let displacement = root.extent.displacement.as_ref()?;
    if !displacement.terms.is_empty() || root.extent.bytes == 0 {
        return None;
    }
    let address = pointer.checked_add_signed(displacement.constant)?;
    let size = u64::from(root.extent.bytes);
    let end = address.checked_add(size)?;
    let limit = allocation.address.checked_add(allocation.size)?;
    (address >= allocation.address && end <= limit).then_some(Range { address, size })
}

fn receipt(
    value: &Option<crate::native::asynchronous::root_receipt::Receipt>,
    count: &mut usize,
) -> Option<crate::native::asynchronous::root_receipt::Receipt> {
    if value.is_some() && *count < crate::native::asynchronous::root_receipt::LIMIT {
        *count += 1;
        value.clone()
    } else {
        None
    }
}

#[derive(Clone)]
pub(in crate::native::asynchronous) struct NativeRootInputs {
    // Capture clones values; committing the finished queue state moves its owner.
    roots: Box<[[[u32; 64]; 8]; 8]>,
}
impl Default for NativeRootInputs {
    fn default() -> Self {
        Self {
            roots: crate::native::replay::binding_arrays::filled([[0; 64]; 8]),
        }
    }
}
impl NativeRootInputs {
    pub(super) fn push(&mut self, target: crate::recording::RootTarget, words: &[u32; 64]) {
        let crate::recording::RootTarget {
            compute,
            table,
            first,
            count,
        } = target;
        let stages: &[usize] = if compute {
            &[5]
        } else {
            &[0, 1, 2, 3, 4, 6, 7]
        };
        for &stage in stages {
            self.roots[stage][table][first..first + count].copy_from_slice(&words[..count]);
        }
    }
}

impl Runtime {
    pub(super) fn native_preparation_source(
        &self,
        serial: u64,
        stage: usize,
    ) -> Result<Option<std::sync::Arc<n::Source>>, Error> {
        let program = self.programs.get(&serial).ok_or(Error::Object(serial))?;
        Ok(program
            .stages
            .iter()
            .filter_map(|s| s.native.as_ref())
            .find(|source| {
                source
                    .info()
                    .is_ok_and(|info| info.stage.nvn_index() == stage)
            })
            .cloned())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn capture_native_roots(
        &self,
        recipes: &mut Recipes,
        cursor: usize,
        groups: Option<[u32; 3]>,
        stages: &[usize],
        programs: &[Option<u64>; 8],
        uniforms: &[[Range; 18]; 8],
        storage: &[[Range; 16]; 8],
        inputs: &NativeRootInputs,
        uniform_capture: &mut super::uniforms::Uniforms,
        captured: &mut CapturedRoots,
        ranges: &mut Vec<Range>,
    ) -> Result<(), Error> {
        let mut receipt_count = 0;
        for &stage in stages {
            let Some(serial) = programs[stage] else {
                continue;
            };
            let Some(source) = self.native_preparation_source(serial, stage)? else {
                uniform_capture.require(stage, None);
                continue;
            };
            let selected = crate::native::asynchronous::root_receipt::selected(source.identity());
            // Unsupported source decoding is reported by the native compiler
            // after remembering the exact original, not by queue preparation.
            let Ok(analysis) = source.analysis() else {
                uniform_capture.require(stage, None);
                continue;
            };
            uniform_capture.require(stage, Some(&analysis));
            if analysis.global_access != 0
                && let Some(storage) =
                    storage[stage].get(..usize::from(analysis.program.driver.storage_buffers))
                && let Some(uniforms) =
                    uniforms[stage].get(..usize::from(analysis.program.driver.uniform_buffers))
            {
                // These are this exact consumer's inherited bindings, before
                // later commands can change the capture facade's queue state.
                captured.inputs.insert(
                    (serial, stage, cursor),
                    GlobalInputs {
                        source: source.identity(),
                        analysis: analysis.clone(),
                        bounds: storage.iter().chain(uniforms).copied().collect(),
                    },
                );
            }
            let expanded = recipes.get(&source, stage, &uniforms[stage])?;
            for indexed in &expanded.missing {
                let mut missing =
                    NativeRoot::unresolved(serial, stage, cursor, groups, indexed.access);
                if selected {
                    let mut evidence =
                        crate::native::asynchronous::root_receipt::Receipt::new(indexed);
                    evidence.capture = "indexed-bank-has-no-complete-candidate";
                    missing.receipt = receipt(&Some(evidence), &mut receipt_count);
                }
                captured.push(missing);
            }
            for root in &expanded.roots {
                let mut evidence =
                    selected.then(|| crate::native::asynchronous::root_receipt::Receipt::new(root));
                // Guest constant banks can select an unavailable or changed
                // leaf at replay even without another pointer-table hop. Keep
                // its recipe; the consumer still requires the original queued
                // target generation, mapping and complete source coverage.
                let deferred = root.path.depth != 0
                    || matches!(root.bank, 3..=16)
                    || root.bank == 17 && analysis.program.stage == n::Stage::Geometry;
                let unresolved = || {
                    let mut missing =
                        NativeRoot::unresolved(serial, stage, cursor, groups, root.access);
                    missing.deferred = deferred.then(|| root.clone());
                    missing
                };
                let depth = usize::from(root.path.depth);
                let Some(offsets) = root.path.offsets.get(..depth) else {
                    return Err(Error::Argument.context("native pointer path depth"));
                };
                let (pointer, reason) = self.native_root_pointer(
                    &source,
                    analysis.program,
                    root,
                    inputs,
                    &uniforms[stage],
                    &storage[stage],
                )?;
                let Some((mut pointer, mut declared)) = pointer else {
                    if let Some(evidence) = &mut evidence {
                        evidence.capture = reason;
                    }
                    let mut missing = unresolved();
                    missing.receipt = receipt(&evidence, &mut receipt_count);
                    captured.push(missing);
                    continue;
                };
                let mut complete = false;
                for hop in 0..=depth {
                    if let Some(evidence) = &mut evidence {
                        evidence.hop = hop as u8;
                        evidence.access = if hop == depth {
                            root.access
                        } else {
                            n::ACCESS_READ
                        };
                        evidence.width = if hop == depth { root.extent.bytes } else { 8 };
                        evidence.pointer = Some(pointer);
                        evidence.range = None;
                        evidence.pool = None;
                        evidence.declared = false;
                        evidence.captured_cpu = false;
                    }
                    if pointer == 0 {
                        if let Some(evidence) = &mut evidence {
                            evidence.capture = "null-pointer";
                        }
                        break;
                    }
                    let known = declared.take().or_else(|| {
                        uniforms[stage]
                            .iter()
                            .chain(&storage[stage])
                            .copied()
                            .filter(|range| {
                                pointer >= range.address
                                    && pointer
                                        .checked_sub(range.address)
                                        .is_some_and(|offset| offset < range.size)
                            })
                            .min_by_key(|range| range.size)
                    });
                    let (range, declared) = if let Some(range) = known {
                        (range, true)
                    } else {
                        let Ok(Some(span)) = self.probe_gpu_contiguous(pointer) else {
                            if let Some(evidence) = &mut evidence {
                                evidence.capture = "no-contiguous-mapping";
                            }
                            break;
                        };
                        (
                            Range {
                                address: pointer,
                                size: span.size,
                            },
                            false,
                        )
                    };
                    let Ok(Some(pool)) = self.probe_gpu_pool(range.address) else {
                        if let Some(evidence) = &mut evidence {
                            evidence.capture = "pool-unavailable";
                        }
                        break;
                    };
                    let cpu = pool.cpu_base.is_some() && pool.flags & 0x309 == 0;
                    // Prefixes still need their pointer-table bytes. Only a
                    // complete constant leaf window can narrow the first capture.
                    let range = if cpu && hop == depth {
                        constant_leaf_range(root, pointer, range).unwrap_or(range)
                    } else {
                        range
                    };
                    if let Some(evidence) = &mut evidence {
                        evidence.range = Some((range.address, range.size));
                        evidence.pool = Some(pool);
                        evidence.declared = declared;
                        evidence.captured_cpu = cpu;
                        evidence.capture = "mapped";
                    }
                    if cpu {
                        ranges.push(range);
                    }
                    captured.push(NativeRoot {
                        program: serial,
                        stage,
                        cursor,
                        groups,
                        range: Some(range),
                        access: if hop == depth {
                            root.access
                        } else {
                            n::ACCESS_READ
                        },
                        captured_cpu: cpu,
                        declared,
                        ordered_gpu: false,
                        deferred: (hop == depth && deferred).then(|| root.clone()),
                        proof: Some(NativeRootProof {
                            origin: {
                                let mut origin = root.clone();
                                origin.path.depth = hop as u8;
                                origin
                            },
                            pointer,
                            leaf: hop == depth,
                            pool,
                        }),
                        receipt: receipt(&evidence, &mut receipt_count),
                    });
                    let Some(&offset) = offsets.get(hop) else {
                        complete = declared;
                        if !complete {
                            if let Some(evidence) = &mut evidence {
                                evidence.capture = "mapped-undeclared-leaf";
                            }
                        }
                        break;
                    };
                    let Some(address) = pointer.checked_add_signed(i64::from(offset)) else {
                        if let Some(evidence) = &mut evidence {
                            evidence.capture = "pointer-overflow";
                        }
                        break;
                    };
                    let (next, reason) = self.native_pointer_word(range, address)?;
                    let Some(next) = next else {
                        if let Some(evidence) = &mut evidence {
                            evidence.capture = reason;
                        }
                        break;
                    };
                    pointer = next;
                }
                if !complete {
                    let mut missing = unresolved();
                    missing.receipt = receipt(&evidence, &mut receipt_count);
                    captured.push(missing);
                }
            }
        }
        Ok(())
    }
}
