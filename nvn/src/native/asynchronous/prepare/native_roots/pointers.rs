//! Queue-time pointer candidates retain original authority and mapping checks.
use super::*;
use crate::native::DeviceSession;

impl DeviceSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_root_pointer(
        &self,
        source: &n::Source,
        info: n::ProgramInfo,
        root: &n::GlobalRoot,
        inputs: &NativeRootInputs,
        uniforms: &[Range; 18],
        storage: &[Range; 16],
    ) -> Result<(Option<(u64, Option<Range>)>, &'static str), Error> {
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
                            let pointer = (range.address != 0 && range.size != 0)
                                .then_some((range.address, Some(range)));
                            return Ok((
                                pointer,
                                if pointer.is_some() {
                                    "declared-binding"
                                } else {
                                    "declared-binding-empty"
                                },
                            ));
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
                            return Ok((
                                Some((
                                    u64::from(words[index]) | (u64::from(words[index + 1]) << 32),
                                    None,
                                )),
                                "driver-root",
                            ));
                        }
                        at = end.div_ceil(16) * 16;
                    }
                }
                Ok((None, "driver-root-unavailable"))
            }
            1 => {
                if root
                    .byte
                    .checked_add(8)
                    .is_none_or(|end| end > info.constants_bytes)
                {
                    return Ok((None, "constant-out-of-bounds"));
                }
                let start = info.constants_offset as usize + byte;
                let pointer = source
                    .code()
                    .get(start..start + 8)
                    .map(|bytes| (u64::from_le_bytes(bytes.try_into().unwrap()), None));
                Ok((
                    pointer,
                    if pointer.is_some() {
                        "constant-bank"
                    } else {
                        "constant-bytes-unavailable"
                    },
                ))
            }
            17 if stage != 2 => {
                let pointer = pair(&inputs.roots[stage][0]).map(|pointer| (pointer, None));
                Ok((
                    pointer,
                    if pointer.is_some() {
                        "root-bank"
                    } else {
                        "root-bank-unavailable"
                    },
                ))
            }
            3..=17 => {
                let range = uniforms[usize::from(root.bank) - 3];
                let pointer_address = range
                    .address
                    .checked_add(u64::from(root.byte))
                    .ok_or(Error::Argument)?;
                let (pointer, reason) = self.native_pointer_word(range, pointer_address)?;
                Ok((pointer.map(|pointer| (pointer, None)), reason))
            }
            _ => Ok((None, "bank-unavailable")),
        }
    }

    pub(super) fn native_pointer_word(
        &self,
        range: Range,
        address: u64,
    ) -> Result<(Option<u64>, &'static str), Error> {
        if range.address == 0
            || address < range.address
            || address
                .checked_sub(range.address)
                .and_then(|offset| offset.checked_add(8))
                .is_none_or(|end| end > range.size)
        {
            return Ok((None, "pointer-outside-bound-range"));
        }
        let Ok(Some(pool)) = self.probe_gpu_pool(address) else {
            return Ok((None, "pointer-pool-unavailable"));
        };
        let Some(base) = pool.cpu_base.filter(|_| pool.flags & 0x309 == 0) else {
            return Ok((None, "pointer-pool-not-cpu-authoritative"));
        };
        let Ok(spans) = self.gpu_spans(address, 8) else {
            return Ok((None, "pointer-span-unavailable"));
        };
        if !self.pointer_capture_cpu_owned(&spans)? {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("nvn: native pointer-table candidate has unpublished GPU ownership; CPU bytes cannot identify its device pointer, unresolved executed accesses retain the native fault guard"));
            return Ok((None, "pointer-unpublished-gpu-writer"));
        }
        let cpu_address = base
            .checked_add(address - pool.base)
            .ok_or(Error::Argument)?;
        let versions = spans
            .iter()
            .map(|span| self.canonical_source_version(span.serial, span.offset, span.size))
            .collect::<Result<Vec<_>, _>>()?;
        let mut bytes = [0; 8];
        {
            let mut memory = self.shared.memory.lock().map_err(|_| Error::Argument)?;
            let address = ::memory::GuestAddr::new(cpu_address);
            let stamp = match memory.cpu_write_stamp(address, 8) {
                Ok(stamp) => stamp,
                Err(_) => return Ok((None, "pointer-cpu-proof-failed")),
            };
            if let Some(stamp) = stamp {
                // GPU guards are page-scoped; this exact word can remain CPU
                // authoritative beside unrelated owned bytes. Read only the
                // internal canonical alias, with fresh pre/post CPU proof.
                if memory.canonical_read(address, &mut bytes).is_err() {
                    return Ok((None, "pointer-canonical-read-failed"));
                }
                if !memory.cpu_write_unchanged(&stamp).unwrap_or(false) {
                    return Ok((None, "pointer-cpu-generation-changed"));
                }
            } else if memory.read(address, &mut bytes).is_err() {
                // Untracked memory retains ordinary guest admission; missing
                // proof never grants permission to bypass a native guard.
                return Ok((None, "pointer-cpu-read-failed"));
            }
        }
        if !self.pointer_capture_cpu_owned(&spans)? {
            return Ok((None, "pointer-gpu-ownership-changed"));
        }
        for (span, version) in spans.iter().zip(versions) {
            if self.canonical_source_version(span.serial, span.offset, span.size)? != version {
                return Ok((None, "pointer-canonical-generation-changed"));
            }
        }
        if !matches!(self.probe_gpu_pool(address), Ok(Some(current))
            if current.serial == pool.serial && current.generation == pool.generation)
        {
            return Ok((None, "pointer-pool-generation-changed"));
        }
        Ok((Some(u64::from_le_bytes(bytes)), "pointer-read"))
    }
}
