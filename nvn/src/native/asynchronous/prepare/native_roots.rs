//! Resolve proven CB64 candidates while their CPU generation is still queued.
//! Candidates do not prove execution, and GPU-only opaque pointers stay opaque.
use super::*;
use crate::native::{
    asynchronous::snapshots::{NativeRoot, NativeRootProof},
    replay::Range,
};
use shader::native as n;
mod pointers;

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
    roots: [[[u32; 64]; 8]; 8],
}
impl Default for NativeRootInputs {
    fn default() -> Self {
        Self {
            roots: [[[0; 64]; 8]; 8],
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
        cursor: usize,
        groups: Option<[u32; 3]>,
        stages: &[usize],
        programs: &[Option<u64>; 8],
        uniforms: &[[Range; 18]; 8],
        storage: &[[Range; 16]; 8],
        inputs: &NativeRootInputs,
        captured: &mut Vec<NativeRoot>,
        ranges: &mut Vec<Range>,
    ) -> Result<(), Error> {
        let mut receipt_count = 0;
        for &stage in stages {
            let Some(serial) = programs[stage] else {
                continue;
            };
            let Some(source) = self.native_preparation_source(serial, stage)? else {
                continue;
            };
            let selected = crate::native::asynchronous::root_receipt::selected(source.identity());
            // Unsupported source decoding is reported by the native compiler
            // after remembering the exact original, not by queue preparation.
            let Ok(analysis) = source.analysis() else {
                continue;
            };
            let mut roots = analysis.global_roots.clone();
            for indexed in &analysis.indexed_global_roots {
                if indexed.stride == 0 || indexed.byte >= indexed.stride {
                    return Err(Error::Argument.context("native indexed root congruence"));
                }
                let bytes = match indexed.bank {
                    0 if analysis.program.stage == n::Stage::Compute => 0x800,
                    0 => 0x1000,
                    1 => u64::from(analysis.program.constants_bytes),
                    17 if stage != 2 => 256,
                    3..=17 => uniforms[stage][usize::from(indexed.bank) - 3].size,
                    _ => 0,
                };
                let mut byte = u64::from(indexed.byte);
                let mut expanded = false;
                while byte.checked_add(8).is_some_and(|end| end <= bytes) {
                    expanded = true;
                    roots.push(n::GlobalRoot {
                        instruction: indexed.instruction,
                        bank: indexed.bank,
                        byte: u32::try_from(byte).map_err(|_| Error::Argument)?,
                        access: indexed.access,
                        path: indexed.path,
                        extent: indexed.extent.clone(),
                    });
                    byte = byte
                        .checked_add(u64::from(indexed.stride))
                        .ok_or(Error::Argument)?;
                }
                if !expanded {
                    let mut missing =
                        NativeRoot::unresolved(serial, stage, cursor, groups, indexed.access);
                    if selected {
                        let mut evidence = crate::native::asynchronous::root_receipt::Receipt::new(
                            &n::GlobalRoot {
                                instruction: indexed.instruction,
                                bank: indexed.bank,
                                byte: indexed.byte,
                                access: indexed.access,
                                path: indexed.path,
                                extent: indexed.extent.clone(),
                            },
                        );
                        evidence.capture = "indexed-bank-has-no-complete-candidate";
                        missing.receipt = receipt(&Some(evidence), &mut receipt_count);
                    }
                    captured.push(missing);
                }
            }
            roots.sort_unstable_by_key(|root| {
                (
                    root.instruction,
                    root.bank,
                    root.byte,
                    root.access,
                    root.path.depth,
                    root.path.offsets,
                )
            });
            roots.dedup();
            for root in &roots {
                let mut evidence =
                    selected.then(|| crate::native::asynchronous::root_receipt::Receipt::new(root));
                let unresolved = || {
                    let mut missing =
                        NativeRoot::unresolved(serial, stage, cursor, groups, root.access);
                    missing.deferred = (root.path.depth != 0).then(|| root.clone());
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
                        let Ok(span) = self.gpu_contiguous(pointer) else {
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
                    let Ok(pool) = self.gpu_pool(range.address) else {
                        if let Some(evidence) = &mut evidence {
                            evidence.capture = "pool-unavailable";
                        }
                        break;
                    };
                    let cpu = pool.cpu_base.is_some() && pool.flags & 0x309 == 0;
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
                        deferred: (hop == depth && depth != 0).then(|| root.clone()),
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
