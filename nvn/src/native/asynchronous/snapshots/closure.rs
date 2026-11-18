//! Close pointer paths over the immutable packet before returning its submitter.
use super::*;
use crate::native::asynchronous::prepare::CapturedRoots;
use crate::native::{replay::Range, virtual_pool::Span};
use shader::native as n;
mod seeds;

impl Runtime {
    pub(in crate::native::asynchronous) fn complete_native_root_capture(
        &self,
        packet: &mut Packet,
        captured: &mut CapturedRoots,
    ) -> Result<(), Error> {
        let (roots, deferred) = captured.closure_parts();
        let Some(seeds) = seeds::Seeds::new(roots, deferred) else {
            return Ok(());
        };
        let mut prefixes = Vec::new();
        let mut words = HashMap::new();
        let mut observation = ::memory::CpuWriteObservation::default();
        for &index in deferred {
            let root = &mut roots[index];
            let origin = root.deferred.clone().expect("captured deferred root");
            let Some(seed) = seeds.get(root, &origin) else {
                continue;
            };
            let proof = seed.proof.as_ref().ok_or(Error::Argument)?;
            let Some(seed_range) = seed.range else {
                continue;
            };
            if !matches!(self.probe_gpu_pool(seed_range.address), Ok(Some(pool))
                if pool.serial == proof.pool.serial && pool.generation == proof.pool.generation)
            {
                continue;
            }
            let Some(offsets) = origin.path.offsets.get(..usize::from(origin.path.depth)) else {
                return Err(Error::Argument.context("queued pointer closure depth"));
            };
            let mut pointer = Some(proof.pointer);
            for (hop, &offset) in offsets.iter().enumerate() {
                let Some(current) = pointer else { break };
                let Some(address) = current.checked_add_signed(i64::from(offset)) else {
                    pointer = None;
                    break;
                };
                let word = Range { address, size: 8 };
                let key = (root.program, root.stage, root.cursor, address);
                pointer = if let Some(&value) = words.get(&key) {
                    value
                } else {
                    let value = self.packet_pointer_word(packet, word, &mut observation)?;
                    words.insert(key, value);
                    value
                };
                if pointer.is_none() {
                    break;
                }
                if hop == 0
                    && address
                        .checked_sub(seed_range.address)
                        .and_then(|offset| offset.checked_add(8))
                        .is_some_and(|end| end <= seed_range.size)
                {
                    continue;
                }
                let mut prefix = seed.clone();
                prefix.range = Some(word);
                prefix.access = n::ACCESS_READ;
                prefix.declared = false;
                prefix.captured_cpu = true;
                prefix.deferred = None;
                prefix.receipt = None;
                let mut origin = origin.clone();
                origin.path.depth = hop as u8;
                prefix.proof = Some(NativeRootProof {
                    origin,
                    pointer: current,
                    leaf: false,
                    pool: self.gpu_pool(address)?,
                });
                prefixes.push(prefix);
            }
            let Some(pointer) = pointer else { continue };
            let Some(displacement) = &origin.extent.displacement else {
                continue;
            };
            if !displacement.terms.is_empty() || origin.extent.bytes == 0 {
                continue;
            }
            let Some(address) = pointer.checked_add_signed(displacement.constant) else {
                continue;
            };
            let range = Range {
                address,
                size: u64::from(origin.extent.bytes),
            };
            if !self.capture_packet_range(packet, range, &mut observation)? {
                continue;
            }
            root.range = Some(range);
            root.captured_cpu = true;
            root.declared = false;
            root.ordered_gpu = false;
            root.proof = Some(NativeRootProof {
                origin: origin.clone(),
                pointer,
                leaf: true,
                pool: self.gpu_pool(address)?,
            });
            if let Some(receipt) = &mut root.receipt {
                receipt.capture = "immutable-queued-pointer-closure";
                receipt.hop = origin.path.depth;
                receipt.pointer = Some(pointer);
                receipt.range = Some((range.address, range.size));
                receipt.pool = Some(self.gpu_pool(address)?);
                receipt.declared = false;
                receipt.captured_cpu = true;
            }
        }
        for prefix in prefixes {
            captured.push(prefix);
        }
        Ok(())
    }

    fn capture_packet_range(
        &self,
        packet: &mut Packet,
        range: Range,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<bool, Error> {
        let Ok(Some(pool)) = self.probe_gpu_pool(range.address) else {
            return Ok(false);
        };
        if pool.cpu_base.is_none() || pool.flags & 0x309 != 0 {
            return Ok(false);
        }
        if range
            .address
            .checked_sub(pool.base)
            .and_then(|offset| offset.checked_add(range.size))
            .is_none_or(|end| end > pool.size)
        {
            return Ok(false);
        }
        let spans = match self.gpu_spans(range.address, range.size) {
            Ok(spans) => spans,
            Err(error) if storage::missing_memory(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        let before = packet.ranges.len();
        for span in &spans {
            let mut intervals: Vec<_> = packet
                .index
                .overlapping(span.serial, span.offset, span.size)
                .into_iter()
                .map(|i| {
                    let snapshot = &packet.ranges[i];
                    (
                        snapshot.offset,
                        snapshot.offset + snapshot.bytes.len() as u64,
                    )
                })
                .collect();
            intervals.sort_unstable();
            let end = span.offset.checked_add(span.size).ok_or(Error::Argument)?;
            let mut at = span.offset;
            for (lo, hi) in intervals.into_iter().chain(std::iter::once((end, end))) {
                let lo = lo.min(end);
                if at < lo {
                    let part = Span {
                        offset: at,
                        size: lo - at,
                        cpu_address: span.cpu_address.map(|base| base + at - span.offset),
                        ..*span
                    };
                    let (captured, _) =
                        self.capture_storage_sources(part, observation, "cpu-pointer-closure")?;
                    packet.ranges.extend(captured);
                }
                at = at.max(hi).min(end);
            }
        }
        if packet.ranges.len() != before {
            packet.index.append(&packet.ranges);
        }
        for span in spans {
            for i in packet
                .index
                .overlapping(span.serial, span.offset, span.size)
            {
                let snapshot = &packet.ranges[i];
                if snapshot.cpu_proof.is_none()
                    || !snapshot.invalid.is_empty()
                    || self.canonical_source_version(
                        snapshot.serial,
                        snapshot.offset,
                        snapshot.bytes.len() as u64,
                    )? != snapshot.canonical_version
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn packet_pointer_word(
        &self,
        packet: &mut Packet,
        range: Range,
        observation: &mut ::memory::CpuWriteObservation,
    ) -> Result<Option<u64>, Error> {
        let Ok(spans) = self.gpu_spans(range.address, 8) else {
            return Ok(None);
        };
        // A missing CPU word may be captured here, while its submitting guest
        // is still stopped. GPU-opaque words must retain ordered discovery.
        if self.pointer_capture_cpu_owned(&spans)? {
            if !self.capture_packet_range(packet, range, observation)? {
                return Ok(None);
            }
        }
        let mut bytes = [0; 8];
        let mut covered = [false; 8];
        let mut changed = [false; 8];
        let mut base = 0;
        let mut witnesses = Vec::new();
        for span in &spans {
            for i in packet
                .index
                .overlapping(span.serial, span.offset, span.size)
            {
                let snapshot = &packet.ranges[i];
                if snapshot.cpu_proof.is_none() {
                    continue;
                }
                let lo = span.offset.max(snapshot.offset);
                let hi =
                    (span.offset + span.size).min(snapshot.offset + snapshot.bytes.len() as u64);
                for at in lo..hi {
                    let input = (at - snapshot.offset) as usize;
                    let output = base + (at - span.offset) as usize;
                    if invalidation::contains(&snapshot.invalid, input) {
                        continue;
                    }
                    bytes[output] = snapshot.bytes[input];
                    covered[output] = true;
                    changed[output] = invalidation::contains(&snapshot.cpu_changed, input);
                }
                witnesses.push(i);
            }
            base += span.size as usize;
        }
        if !covered.into_iter().all(|covered| covered) {
            return Ok(None);
        }
        let authoritative = || -> Result<bool, Error> {
            // Delta authority is byte-exact. Unchanged high pointer bits do
            // not become CPU-owned because its low byte changed.
            let mut at = 0;
            while at < 8 {
                if changed[at] {
                    at += 1;
                    continue;
                }
                let start = at;
                while at < 8 && !changed[at] {
                    at += 1;
                }
                let spans = self.gpu_spans(range.address + start as u64, (at - start) as u64)?;
                if !self.pointer_capture_cpu_owned(&spans)? {
                    return Ok(false);
                }
            }
            for &i in &witnesses {
                let snapshot = &packet.ranges[i];
                if self.canonical_source_version(
                    snapshot.serial,
                    snapshot.offset,
                    snapshot.bytes.len() as u64,
                )? != snapshot.canonical_version
                {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        if !authoritative()? {
            return Ok(None);
        }
        Ok(Some(u64::from_le_bytes(bytes)))
    }
}
