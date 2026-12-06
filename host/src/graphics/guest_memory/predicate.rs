//! Observe just one aligned counter value; never read the timestamp between operands.
use super::coherency::PreviewWord;
use super::*;
use crate::map::SharedSpace;
use memory::GuestAddr;
mod writers {
    //! May-writes in one append-only, unsubmitted SDK issue prefix.
    use super::{CpuWord, Resources, residency::Intervals};
    use platform::fast_hash::{FastHashMap, FastHashSet};

    pub(super) struct Writers {
        consumed: usize,
        raw: Intervals<()>,
        raw_buckets: [u64; 4],
        images: FastHashMap<u64, Intervals<()>>,
        seen_surfaces: FastHashSet<u64>,
        unknown: Vec<nvn::Surface>,
        unknown_epoch: u64,
        surface_keys: FastHashMap<u64, Option<super::SceneImageKey>>,
        surface_keys_epoch: u64,
    }

    impl Default for Writers {
        fn default() -> Self {
            Self {
                consumed: 0,
                raw: Intervals::default(),
                raw_buckets: [0; 4],
                images: FastHashMap::default(),
                seen_surfaces: FastHashSet::default(),
                unknown: Vec::new(),
                unknown_epoch: 0,
                surface_keys: FastHashMap::default(),
                surface_keys_epoch: 0,
            }
        }
    }

    #[inline]
    fn raw_range_buckets(start: u64, end: u64) -> [u64; 4] {
        if start >= end {
            return [0; 4];
        }
        let first = start >> 24;
        let last = (end - 1) >> 24;
        if last.saturating_sub(first) >= 256 {
            return [!0u64; 4];
        }
        let mut bits = [0u64; 4];
        let mut b = first;
        while b <= last {
            let idx = (b & 255) as usize;
            bits[idx >> 6] |= 1u64 << (idx & 63);
            b += 1;
        }
        bits
    }

    #[inline]
    fn raw_buckets_intersect(a: [u64; 4], b: [u64; 4]) -> bool {
        ((a[0] & b[0]) | (a[1] & b[1]) | (a[2] & b[2]) | (a[3] & b[3])) != 0
    }

    impl Writers {
        pub(super) fn reset_for_tail(&mut self) {
            self.consumed = 0;
            self.raw = Intervals::default();
            self.raw_buckets = [0; 4];
            self.images.clear();
            self.seen_surfaces.clear();
            self.unknown.clear();
        }

        pub(super) fn extend(&mut self, resources: &Resources, programs: &[nvn::Program]) -> usize {
            let added = &programs[self.consumed..];
            self.consumed = programs.len();
            let epoch = resources.images.install_epoch();
            if self.surface_keys_epoch != epoch {
                self.surface_keys.clear();
                self.surface_keys_epoch = epoch;
            }
            if self.unknown_epoch != epoch {
                self.unknown_epoch = epoch;
                for surface in std::mem::take(&mut self.unknown) {
                    self.image(resources, &surface);
                }
            }
            for program in added {
                for range in program.raw_write_ranges() {
                    let b = raw_range_buckets(range.start, range.end);
                    self.raw_buckets[0] |= b[0];
                    self.raw_buckets[1] |= b[1];
                    self.raw_buckets[2] |= b[2];
                    self.raw_buckets[3] |= b[3];
                    self.raw.set(range, ());
                }
                for access in program.texture_writes() {
                    if self.seen_surfaces.insert(access.surface.identity()) {
                        self.image(resources, &access.surface);
                    }
                }
            }
            added.len()
        }

        fn image(&mut self, resources: &Resources, surface: &nvn::Surface) {
            // As in the original classifier, contiguous backing bounds are
            // conservative. Missing or fragmented mappings forbid a CPU preview.
            let id = surface.identity();
            let key = if let Some(&cached) = self.surface_keys.get(&id) {
                cached
            } else {
                let resolved = resources.scene_image_key(surface).ok().flatten();
                if self.surface_keys.len() >= 1024 {
                    self.surface_keys.clear();
                }
                self.surface_keys.insert(id, resolved);
                resolved
            };
            if let Some(image) = key {
                self.images
                    .entry(image.generation)
                    .or_default()
                    .set(image.offset..image.offset + image.size, ());
            } else {
                self.unknown.push(surface.clone());
            }
        }

        pub(super) fn image_overlap(&self, words: [CpuWord; 2]) -> bool {
            !self.unknown.is_empty()
                || words.into_iter().any(|word| {
                    self.images
                        .get(&word.serial)
                        .is_some_and(|ranges| ranges.any_overlap(word.offset..word.offset + 8))
                })
        }

        pub(super) fn raw_overlap(&self, word: CpuWord) -> bool {
            let end = word.physical + 8;
            raw_buckets_intersect(self.raw_buckets, raw_range_buckets(word.physical, end))
                && self.raw.any_overlap(word.physical..end)
        }

        pub(super) fn event_overlap(&self, physical: u64, backing_serial: u64) -> bool {
            let Some(end) = physical.checked_add(4) else {
                return true;
            };
            !self.unknown.is_empty()
                || (raw_buckets_intersect(self.raw_buckets, raw_range_buckets(physical, end))
                    && self.raw.any_overlap(physical..end))
                || self.images.contains_key(&backing_serial)
        }
    }
}
pub(in crate::graphics) enum Operand {
    Ready(u64),
    Sampled { value: u64, retained: bool },
    Publish(u64),
    Wait(nvn::HostObservation),
    Device(nvn::Readback),
}

// GPU-readable is distinct from already host-visible. A preview can lend the
// device word; only an actual CPU predicate consumer records its publication.
enum CpuOperand {
    Ready(u64),
    Sampled { value: u64, retained: bool },
    Publish(u64),
    Wait(nvn::HostObservation),
    Device(nvn::PhysicalSlice),
}

#[derive(Clone, Copy)]
pub(super) struct CpuWord {
    pub(super) at: u64,
    pub(super) serial: u64,
    offset: u64,
    pub(super) physical: u64,
    pub(super) direct_coherent: bool,
}

#[derive(Clone, Copy)]
pub(in crate::graphics) enum Ordered {
    Cpu([u64; 2]),
    Device(DeviceWords),
}

#[derive(Clone, Copy)]
enum Word {
    Immediate(u64),
    Raw(CpuWord),
}

#[derive(Clone, Copy)]
pub(in crate::graphics) struct DeviceWords([Word; 2]);

impl DeviceWords {
    pub(super) fn reads(self) -> impl Iterator<Item = CpuWord> {
        self.0.into_iter().filter_map(|word| match word {
            Word::Raw(word) => Some(word),
            Word::Immediate(_) => None,
        })
    }

    pub(in crate::graphics) fn bind(
        self,
        device: &nvn::Device,
        address: u64,
    ) -> Option<[nvn::PredicateOperand; 2]> {
        use nvn::PredicateOperand::{Device, Immediate};
        let operand = |word, va| match word {
            Word::Immediate(value) => Some(Immediate(value)),
            Word::Raw(word) => {
                let span = device.binding(va, 8).ok()?;
                (span.address() == word.physical).then_some(Device(span))
            }
        };
        let [first, second] = self.0;
        Some([
            operand(first, address)?,
            operand(second, address.checked_add(16)?)?,
        ])
    }
}

#[derive(Default)]
pub(in crate::graphics) struct PredicatePrefix {
    recent: platform::fast_hash::FastHashMap<u64, Probe>,
    words_cache: platform::fast_hash::FastHashMap<u64, Option<[CpuWord; 2]>>,
    words_map_rev: u64,
    tail: Option<u64>,
    writers: writers::Writers,
    attempted: u64,
    cpu_backed: u64,
    independent: u64,
    joined: u64,
    resident_operands: u64,
    pending_operands: u64,
    retained_observation_hits: u64,
    resumed: u64,
    program_visits: u64,
}

#[derive(Clone, Copy, Default)]
struct Probe {
    address: u64,
    words: Option<[CpuWord; 2]>,
    // GPU samples remain immutable while this drive holds the device lock.
    // Ordinary CPU words can change between predicates and are never cached.
    sampled: [Option<u64>; 2],
    unknown_alias: bool,
}

impl Drop for PredicatePrefix {
    fn drop(&mut self) {
        self.emit_trace();
    }
}

impl PredicatePrefix {
    fn emit_trace(&self) {
        if self.attempted != 0 {
            platform::frame_trace::event(
                "nvn_predicate_prefix",
                format_args!(
                    "attempted={} cpu_backed={} independent={} joined={} fresh_observations=0 retained_observation_hits={} resumed={} program_visits={} resident_operands={} pending_operands={}",
                    self.attempted,
                    self.cpu_backed,
                    self.independent,
                    self.joined,
                    self.retained_observation_hits,
                    self.resumed,
                    self.program_visits,
                    self.resident_operands,
                    self.pending_operands,
                ),
            );
        }
    }

    /// Reset per-batch sampled/writer state at submit boundary while retaining
    /// static GPU->CPU/physical `words_cache`, `surface_keys`, and HashMap storage.
    pub(in crate::graphics) fn reset_for_batch(&mut self) {
        self.emit_trace();
        self.recent.clear();
        self.tail = None;
        self.writers.reset_for_tail();
        self.attempted = 0;
        self.cpu_backed = 0;
        self.independent = 0;
        self.joined = 0;
        self.resident_operands = 0;
        self.pending_operands = 0;
        self.retained_observation_hits = 0;
        self.resumed = 0;
        self.program_visits = 0;
    }
    fn sync_prefix(&mut self, resources: &Resources, tail: Option<u64>, programs: &[nvn::Program]) {
        let map_rev = resources.pools.descriptor_map_revision();
        if self.words_map_rev != map_rev {
            self.words_cache.clear();
            self.recent.clear();
            self.words_map_rev = map_rev;
        }
        // The SDK owner holds mappings fixed. A new tail does not share
        // this prefix's original sampled words or writer evidence, while
        // static GPU->CPU/physical `words_cache` survives across tails.
        if self.tail != tail {
            self.recent.clear();
            self.writers.reset_for_tail();
            self.tail = tail;
        }
        self.program_visits += self.writers.extend(resources, programs) as u64;
    }

    #[inline]
    fn resolve_words(&mut self, resources: &Resources, address: u64) -> Option<[CpuWord; 2]> {
        if let Some(&cached) = self.words_cache.get(&address) {
            return cached;
        }
        if self.words_cache.len() >= 4096 {
            self.words_cache.clear();
        }
        let resolved = resources.cpu_pair(address);
        self.words_cache.insert(address, resolved);
        resolved
    }

    fn take_probe(&mut self, resources: &Resources, address: u64) -> Probe {
        if let Some(probe) = self.recent.remove(&address) {
            self.resumed += 1;
            probe
        } else {
            if self.recent.len() >= 2048 {
                self.recent.clear();
            }
            let words = self.resolve_words(resources, address);
            Probe {
                address,
                words,
                ..Probe::default()
            }
        }
    }

    pub(in crate::graphics) fn classify(
        &mut self,
        resources: &Resources,
        space: &SharedSpace,
        address: u64,
        tail: Option<u64>,
        programs: &[nvn::Program],
    ) -> Option<Ordered> {
        self.attempted += 1;
        self.sync_prefix(resources, tail, programs);
        let mut probe = self.take_probe(resources, address);
        let result = self.classify_probe(resources, space, None, &mut probe);
        self.recent.insert(address, probe);
        result
    }

    /// Classify a batch of predicate addresses under at most one `space` +
    /// `coherence.authority` lock pair instead of locking per gate.
    pub(in crate::graphics) fn classify_batch(
        &mut self,
        resources: &Resources,
        space: &SharedSpace,
        tail: Option<u64>,
        programs: &[nvn::Program],
        addresses: &[u64],
        out: &mut Vec<Option<Ordered>>,
    ) {
        self.sync_prefix(resources, tail, programs);
        out.clear();
        out.reserve(addresses.len());
        // First pass: handle hits that need no locks at all; lazily acquire
        // `space` + `predicate_preview` once if any gate misses.
        let mut pending_indices = smallvec::SmallVec::<[usize; 32]>::new();
        for (i, &address) in addresses.iter().enumerate() {
            self.attempted += 1;
            if let Some(probe) = self.recent.get(&address)
                && let Some(words) = probe.words
                && !probe.unknown_alias
                && let [Some(a), Some(b)] = probe.sampled
                && !self.writers.image_overlap(words)
                && !self.writers.raw_overlap(words[0])
                && !self.writers.raw_overlap(words[1])
            {
                self.resumed += 1;
                self.cpu_backed += 1;
                self.independent += 1;
                self.joined += 1;
                out.push(Some(Ordered::Cpu([a, b])));
                continue;
            }
            out.push(None);
            pending_indices.push(i);
        }
        if pending_indices.is_empty() {
            return;
        }
        let Ok(mem) = space.lock() else {
            return;
        };
        let Ok(preview) = resources.predicate_preview(&mem) else {
            return;
        };
        for i in pending_indices {
            let address = addresses[i];
            if !self.recent.contains_key(&address) {
                if self.recent.len() >= 2048 {
                    self.recent.clear();
                }
                let words = self.resolve_words(resources, address);
                self.recent.insert(
                    address,
                    Probe {
                        address,
                        words,
                        ..Probe::default()
                    },
                );
            } else {
                self.resumed += 1;
            }
            let mut probe = *self.recent.get(&address).unwrap();
            out[i] = self.classify_probe(resources, space, Some((&mem, &preview)), &mut probe);
            if let Some(slot) = self.recent.get_mut(&address) {
                *slot = probe;
            }
        }
    }

    /// Conservative fast check: returns `false` only when no program in
    /// `programs` writes raw bytes or aliases an image on `word`'s backing pool,
    /// and no accepted image overlaps `word`'s physical address. Lets `WaitEvent`
    /// observe an unrelated event without opening `AliasPrefix` / forcing a
    /// `batch-prepared` submit.
    pub(in crate::graphics) fn may_touch_event(
        &mut self,
        resources: &Resources,
        word: &EventWord,
        tail: Option<u64>,
        programs: &[nvn::Program],
    ) -> bool {
        let physical = word.physical_address();
        let Some(end) = physical.checked_add(4) else {
            return true;
        };
        if resources.aliases.may_have_image(&(physical..end)) {
            return true;
        }
        if self.tail != tail {
            self.recent.clear();
            self.writers = writers::Writers::default();
            self.tail = tail;
        }
        self.program_visits += self.writers.extend(resources, programs) as u64;
        self.writers.event_overlap(physical, word.backing_serial())
    }

    fn classify_probe(
        &mut self,
        resources: &Resources,
        space: &SharedSpace,
        locked: Option<(
            &memory::AddressSpace,
            &super::coherency::PredicatePreview<'_>,
        )>,
        probe: &mut Probe,
    ) -> Option<Ordered> {
        let words = probe.words?;
        self.cpu_backed += 1;
        if probe.unknown_alias {
            return None;
        }
        if self.writers.image_overlap(words) {
            probe.unknown_alias = true;
            return None;
        }
        let raw = words.map(|word| self.writers.raw_overlap(word));
        self.independent += u64::from(raw == [false; 2]);
        if raw == [false; 2]
            && let [Some(a), Some(b)] = probe.sampled
        {
            self.joined += 1;
            return Some(Ordered::Cpu([a, b]));
        }
        let owned_mem;
        let mem = match locked {
            Some((mem, _)) => mem,
            None => {
                owned_mem = space.lock().ok()?;
                &owned_mem
            }
        };
        let mut owned_preview = None;
        let mut operand = |index: usize| {
            let word = words[index];
            if raw[index] {
                if !mem.readable(GuestAddr::new(word.at), 8) {
                    return None;
                }
                // The original pending writer changes this word before the
                // comparison. Sampling the old host value grants no authority
                // and cannot decide the condition. Ordered input preparation
                // still seeds untouched bytes and preserves all alias effects.
                self.pending_operands += 1;
                return Some(Word::Raw(word));
            }
            let saved = &mut probe.sampled[index];
            let value = match *saved {
                Some(v) => v,
                None => {
                    let preview = match locked {
                        Some((_, preview)) => preview,
                        None => {
                            if owned_preview.is_none() {
                                owned_preview = Some(resources.predicate_preview(mem).ok()?);
                            }
                            owned_preview.as_ref()?
                        }
                    };
                    match preview.word(word.at).ok()?? {
                        PreviewWord::Released(value) => {
                            self.retained_observation_hits += 1;
                            *saved = Some(value);
                            value
                        }
                        PreviewWord::Cpu(value) => value,
                        PreviewWord::Device(address) if address == word.physical => {
                            self.resident_operands += 1;
                            return Some(Word::Raw(word));
                        }
                        PreviewWord::Device(_) => return None,
                    }
                }
            };
            Some(Word::Immediate(value))
        };
        Some(match [operand(0)?, operand(1)?] {
            [Word::Immediate(a), Word::Immediate(b)] => {
                self.joined += 1;
                Ordered::Cpu([a, b])
            }
            words => Ordered::Device(DeviceWords(words)),
        })
    }
}

impl Resources {
    /// Diagnostic source selection calls this under the same SDK-owner loan as
    /// classification and binding. It observes identities, never current bytes.
    pub(in crate::graphics) fn predicate_lineage(
        &self,
        address: u64,
        prefix: &[nvn::Program],
        tail: Option<u64>,
    ) -> nvn::PredicateLineage {
        let Some(words) = self.cpu_pair(address) else {
            return nvn::PredicateLineage {
                tail,
                ..Default::default()
            };
        };
        nvn::PredicateLineage {
            tail,
            cpu: words.map(|word| word.at),
            pools: words.map(|word| word.serial),
            // A predicated writer is still a declared pending writer. Its own
            // condition decides whether it changes bytes on the native queue.
            pending: words.map(|word| {
                prefix
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, program)| program.writes_raw(word.physical, word.physical + 8))
                    .map(|(index, program)| (index, program.lifetime_key().0))
            }),
        }
    }

    fn cpu_pair(&self, address: u64) -> Option<[CpuWord; 2]> {
        // Fast path: 24 contiguous bytes almost always live in one pool/page,
        // avoiding a second BTreeMap lookup and any `Arc<nvn::Buffer>` clones.
        if let Some(limit24) = address.checked_add(24) {
            let mut fast = None;
            self.pools
                .cpu_aliases(address, limit24, |pool, start, end, at| {
                    if start == address
                        && end == limit24
                        && let Some(source) = pool.source
                        && let Some(phys) = pool.cpu_physical_range(&(at..at + 24))
                    {
                        let direct_coherent = pool.is_direct_coherent();
                        fast = Some([
                            CpuWord {
                                at,
                                serial: pool.serial,
                                offset: at - source,
                                physical: phys.start,
                                direct_coherent,
                            },
                            CpuWord {
                                at: at + 16,
                                serial: pool.serial,
                                offset: (at + 16) - source,
                                physical: phys.start + 16,
                                direct_coherent,
                            },
                        ]);
                    }
                });
            if fast.is_some() {
                return fast;
            }
        }
        let word = |va: u64| {
            let limit = va.checked_add(8)?;
            let mut resolved = None;
            self.pools.cpu_aliases(va, limit, |pool, start, end, at| {
                if start == va
                    && end == limit
                    && let Some(source) = pool.source
                    && let Some(phys) = pool.cpu_physical_range(&(at..at + 8))
                {
                    resolved = Some(CpuWord {
                        at,
                        serial: pool.serial,
                        offset: at - source,
                        physical: phys.start,
                        direct_coherent: pool.is_direct_coherent(),
                    });
                }
            });
            resolved
        };
        Some([word(address)?, word(address.checked_add(16)?)?])
    }

    /// Ordinary CPU-owned bytes remain fresh. A guarded noncanonical word is
    /// classified separately, so preview cannot accidentally observe GPU bytes.
    fn canonical_cpu_word(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Option<u64>, BootFault> {
        let va = GuestAddr::new(at);
        let mut word = [0; 8];
        if !mem.readable(va, 8) {
            return Err(BootFault::Memory {
                detail: memory::Error::Unreadable { addr: at, size: 8 },
            });
        }
        if self.canonical_operand(at, 8) {
            mem.canonical_read(va, &mut word)
        } else if mem.cpu_guard().is_some_and(|g| g.overlaps(at, 8))
            || self.has_in_flight_direct_write(at, 8)?
        {
            return Ok(None);
        } else {
            mem.read(va, &mut word)
        }
        .map_err(|detail| BootFault::Memory { detail })?;
        Ok(Some(u64::from_le_bytes(word)))
    }

    fn read_cpu_word(&self, mem: &memory::AddressSpace, at: u64) -> Result<CpuOperand, BootFault> {
        if let Some(value) = self.canonical_cpu_word(mem, at)? {
            return Ok(CpuOperand::Ready(value));
        }
        let (sample, retained) = self.sample_raw_observed(mem, at)?;
        Ok(match sample {
            Sample::Value(value) => CpuOperand::Sampled {
                value: u64::from_le_bytes(value),
                retained,
            },
            Sample::Wait(receipt) => CpuOperand::Wait(receipt),
            Sample::Unavailable => CpuOperand::Publish(at),
            Sample::Device(slice) => CpuOperand::Device(slice),
        })
    }

    pub(in crate::graphics) fn predicate_operand(
        &mut self,
        space: &SharedSpace,
        device: &mut nvn::Device,
        address: u64,
    ) -> Result<Operand, BootFault> {
        let limit = add(address, 8)?;
        let mut cpu = None;
        self.pools.cpu_aliases(address, limit, |_, start, end, at| {
            if start == address && end == limit {
                cpu = Some(at);
            }
        });
        if let Some(at) = cpu {
            let observed = {
                let mem = space
                    .lock()
                    .map_err(|_| BootFault::Poisoned { what: "memory" })?;
                self.read_cpu_word(&mem, at)?
            };
            return Ok(match observed {
                CpuOperand::Ready(value) => Operand::Ready(value),
                CpuOperand::Sampled { value, retained } => Operand::Sampled { value, retained },
                CpuOperand::Publish(address) => Operand::Publish(address),
                CpuOperand::Wait(receipt) => Operand::Wait(receipt),
                CpuOperand::Device(span) => {
                    if span.has_raw_host_mapping() {
                        let receipt =
                            self.prepare_host_read(device, std::slice::from_ref(&span))?;
                        self.remember_sdk_read(at, 8, !receipt.completed().map_err(fault)?)?;
                        Operand::Wait(receipt.into())
                    } else {
                        let sources = [nvn::ReadResource::Buffer(span.clone())];
                        Operand::Device(self.with_texel_read(
                            device,
                            std::slice::from_ref(&span),
                            None,
                            |device, prefix| {
                                device
                                    .begin_read_resources_after(prefix, &sources)
                                    .map_err(fault)
                            },
                        )?)
                    }
                }
            });
        }
        let span = device.binding(address, 8).map_err(fault)?;
        self.prepare_texel_read(device, std::slice::from_ref(&span), None)?;
        Ok(Operand::Device(
            device.begin_read_physical_ranges(&[span]).map_err(fault)?,
        ))
    }
}
