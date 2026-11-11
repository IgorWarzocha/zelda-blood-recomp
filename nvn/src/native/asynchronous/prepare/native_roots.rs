//! Resolve proven CB64 candidates while their CPU generation is still queued.
//! Candidates do not prove execution, and GPU-only opaque pointers stay opaque.
use super::*;
use crate::native::{asynchronous::snapshots::NativeRoot, replay::Range};
use shader::native as n;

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
    pub(super) fn record(&mut self, command: &Body) -> Result<(), Error> {
        let Body::PushConst(push) = command else {
            return Ok(());
        };
        if push.offset < 0 || push.bytes < 0 || push.offset % 4 != 0 || push.bytes % 4 != 0 {
            return Err(Error::Argument);
        }
        let Operand::Immediate(words) = &push.words else {
            return Err(Error::Argument);
        };
        let table = usize::try_from(push.table).map_err(|_| Error::Argument)?;
        let first = push.offset as usize / 4;
        let count = push.bytes as usize / 4;
        let stages: &[usize] = if push.compute {
            &[5]
        } else {
            &[0, 1, 2, 3, 4, 6, 7]
        };
        for &stage in stages {
            self.roots[stage]
                .get_mut(table)
                .and_then(|root| root.get_mut(first..first + count))
                .ok_or(Error::Argument)?
                .copy_from_slice(words.get(..count).ok_or(Error::Argument)?);
        }
        Ok(())
    }
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn capture_native_roots(
        &self,
        command: &Body,
        programs: &[Option<u64>; 8],
        uniforms: &[[Range; 18]; 8],
        storage: &[[Range; 16]; 8],
        inputs: &NativeRootInputs,
        captured: &mut Vec<NativeRoot>,
        ranges: &mut Vec<Range>,
    ) -> Result<(), Error> {
        let stages: &[usize] = match command {
            Body::Dispatch(_) | Body::DispatchInd(_) => &[5],
            Body::Draw(_) | Body::DrawIdx(_) | Body::DrawIdxInd(_) => &[0, 1, 2, 3, 4],
            Body::DrawMesh(_) | Body::DrawMeshInd(_) => &[1, 6, 7],
            _ => return Ok(()),
        };
        for &stage in stages {
            let Some(serial) = programs[stage] else {
                continue;
            };
            let program = self.programs.get(&serial).ok_or(Error::Object(serial))?;
            let Some(source) = program
                .stages
                .iter()
                .find(|source| {
                    source.native.as_ref().is_some_and(|source| {
                        source
                            .info()
                            .is_ok_and(|info| info.stage.nvn_index() == stage)
                    })
                })
                .and_then(|source| source.native.as_ref())
            else {
                continue;
            };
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
                while byte.checked_add(8).is_some_and(|end| end <= bytes) {
                    roots.push(n::GlobalRoot {
                        instruction: indexed.instruction,
                        bank: indexed.bank,
                        byte: u32::try_from(byte).map_err(|_| Error::Argument)?,
                        access: indexed.access,
                        path: indexed.path,
                    });
                    byte = byte
                        .checked_add(u64::from(indexed.stride))
                        .ok_or(Error::Argument)?;
                }
            }
            roots.sort_unstable_by_key(|root| {
                (
                    root.bank,
                    root.byte,
                    root.access,
                    root.path.depth,
                    root.path.offsets,
                )
            });
            roots.dedup_by_key(|root| {
                (
                    root.bank,
                    root.byte,
                    root.access,
                    root.path.depth,
                    root.path.offsets,
                )
            });
            for root in &roots {
                let depth = usize::from(root.path.depth);
                let Some(offsets) = root.path.offsets.get(..depth) else {
                    return Err(Error::Argument.context("native pointer path depth"));
                };
                let Some((mut pointer, mut declared)) = self.native_root_pointer(
                    source,
                    analysis.program,
                    root,
                    inputs,
                    &uniforms[stage],
                    &storage[stage],
                )?
                else {
                    continue;
                };
                for hop in 0..=depth {
                    if pointer == 0 {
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
                        let offset = pointer - range.address;
                        (
                            Range {
                                address: pointer,
                                size: range.size - offset,
                            },
                            true,
                        )
                    } else {
                        let Ok(span) = self.gpu_contiguous(pointer) else {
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
                        break;
                    };
                    let cpu = pool.cpu_base.is_some() && pool.flags & 0x309 == 0;
                    if cpu {
                        ranges.push(range);
                    }
                    captured.push(NativeRoot {
                        program: serial,
                        stage,
                        range,
                        access: if hop == depth {
                            root.access
                        } else {
                            n::ACCESS_READ
                        },
                        captured_cpu: cpu,
                        declared,
                    });
                    let Some(&offset) = offsets.get(hop) else {
                        break;
                    };
                    let Some(address) = pointer.checked_add_signed(i64::from(offset)) else {
                        break;
                    };
                    let Some(next) = self.native_pointer_word(range, address)? else {
                        break;
                    };
                    pointer = next;
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn native_root_pointer(
        &self,
        source: &n::Source,
        info: n::ProgramInfo,
        root: &n::GlobalRoot,
        inputs: &NativeRootInputs,
        uniforms: &[Range; 18],
        storage: &[Range; 16],
    ) -> Result<Option<(u64, Option<Range>)>, Error> {
        let stage = info.stage.nvn_index();
        let byte = root.byte as usize;
        let pair = |words: &[u32]| {
            words
                .get(byte / 4..byte / 4 + 2)
                .map(|words| u64::from(words[0]) | (u64::from(words[1]) << 32))
        };
        match root.bank {
            0 => {
                let uniform = info.driver.root_end() as usize;
                let store = info.driver.storage_start() as usize;
                for (start, ranges, count) in [
                    (uniform, &uniforms[..], info.driver.uniform_buffers),
                    (store, &storage[..], info.driver.storage_buffers),
                ] {
                    if byte >= start && (byte - start) % 16 == 0 {
                        let index = (byte - start) / 16;
                        if index < usize::from(count) && index < ranges.len() {
                            let range = ranges[index];
                            return Ok((range.address != 0 && range.size != 0)
                                .then_some((range.address, Some(range))));
                        }
                    }
                }
                if matches!(info.driver.kind, n::DriverKind::Compute) {
                    let mut at = 16usize;
                    for (table, &count) in info.driver.roots.iter().enumerate() {
                        let end = at + usize::from(count) * 4;
                        if byte >= at && byte + 8 <= end {
                            let index = (byte - at) / 4;
                            let words = &inputs.roots[stage][table];
                            return Ok(Some((
                                u64::from(words[index]) | (u64::from(words[index + 1]) << 32),
                                None,
                            )));
                        }
                        at = end.div_ceil(16) * 16;
                    }
                }
                Ok(None)
            }
            1 => {
                if root
                    .byte
                    .checked_add(8)
                    .is_none_or(|end| end > info.constants_bytes)
                {
                    return Ok(None);
                }
                let start = info.constants_offset as usize + byte;
                Ok(source
                    .code()
                    .get(start..start + 8)
                    .map(|bytes| (u64::from_le_bytes(bytes.try_into().unwrap()), None)))
            }
            17 if stage != 2 => Ok(pair(&inputs.roots[stage][0]).map(|pointer| (pointer, None))),
            3..=17 => {
                let range = uniforms[usize::from(root.bank) - 3];
                let pointer_address = range
                    .address
                    .checked_add(u64::from(root.byte))
                    .ok_or(Error::Argument)?;
                Ok(self
                    .native_pointer_word(range, pointer_address)?
                    .map(|pointer| (pointer, None)))
            }
            _ => Ok(None),
        }
    }

    fn native_pointer_word(&self, range: Range, address: u64) -> Result<Option<u64>, Error> {
        if range.address == 0
            || address < range.address
            || address
                .checked_sub(range.address)
                .and_then(|offset| offset.checked_add(8))
                .is_none_or(|end| end > range.size)
        {
            return Ok(None);
        }
        let Ok(pool) = self.gpu_pool(address) else {
            return Ok(None);
        };
        let Some(base) = pool.cpu_base.filter(|_| pool.flags & 0x309 == 0) else {
            return Ok(None);
        };
        let Ok(spans) = self.gpu_spans(address, 8) else {
            return Ok(None);
        };
        if self.previous_span_epoch(&spans)?.is_some() {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("nvn: native pointer-table candidate has unpublished GPU ownership; CPU bytes cannot identify its device pointer, unresolved executed accesses retain the native fault guard"));
            return Ok(None);
        }
        let cpu_address = base
            .checked_add(address - pool.base)
            .ok_or(Error::Argument)?;
        let bytes = match self.read(cpu_address, 8) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(None),
        };
        if !self.gpu_pool(address).is_ok_and(|current| {
            current.serial == pool.serial && current.generation == pool.generation
        }) {
            return Ok(None);
        }
        Ok(Some(u64::from_le_bytes(bytes.try_into().unwrap())))
    }
}
