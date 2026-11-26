//! Observe just one aligned counter value; never read the timestamp between operands.
use super::*;
use crate::map::SharedSpace;
use memory::GuestAddr;
mod writers;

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

#[derive(Clone)]
pub(super) struct CpuWord {
    pub(super) at: u64,
    pub(super) pool: std::sync::Arc<pool::Pool>,
    pub(super) caller: u64,
    offset: u64,
    pub(super) physical: u64,
}

impl CpuWord {
    pub(super) fn cpu_span(&self) -> (&std::sync::Arc<pool::Pool>, std::ops::Range<u64>) {
        (&self.pool, self.at..self.at + 8)
    }
}

pub(in crate::graphics) enum Ordered {
    Cpu([u64; 2]),
    Device(DeviceWords),
}

#[derive(Clone)]
enum Word {
    Immediate(u64),
    Raw(CpuWord),
}

#[derive(Clone)]
pub(in crate::graphics) struct DeviceWords([Word; 2]);

impl DeviceWords {
    pub(super) fn reads(&self) -> impl Iterator<Item = &CpuWord> + Clone {
        self.0.iter().filter_map(|word| match word {
            Word::Raw(word) => Some(word),
            Word::Immediate(_) => None,
        })
    }

    pub(in crate::graphics) fn bind(
        &self,
        device: &nvn::Device,
    ) -> Option<[nvn::PredicateOperand; 2]> {
        use nvn::PredicateOperand::{Device, Immediate};
        let operand = |word: &Word| match word {
            Word::Immediate(value) => Some(Immediate(*value)),
            Word::Raw(word) => {
                let span = device.binding(word.caller, 8).ok()?;
                (span.address() == word.physical).then_some(Device(span))
            }
        };
        let [first, second] = &self.0;
        Some([operand(first)?, operand(second)?])
    }
}

#[derive(Default)]
pub(in crate::graphics) struct PredicatePrefix {
    recent: std::collections::VecDeque<Probe>,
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

#[derive(Default)]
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
}

impl PredicatePrefix {
    pub(in crate::graphics) fn classify(
        &mut self,
        resources: &Resources,
        space: &SharedSpace,
        address: u64,
        tail: Option<u64>,
        programs: &[nvn::Program],
    ) -> Option<Ordered> {
        self.attempted += 1;
        // The SDK owner holds mappings fixed. A new tail does not share
        // this prefix's original sampled words or writer evidence.
        if self.tail != tail {
            self.recent.clear();
            self.writers = writers::Writers::default();
            self.tail = tail;
        }
        let mut probe = if let Some(at) = self.recent.iter().position(|p| p.address == address) {
            self.resumed += 1;
            self.recent.remove(at).unwrap()
        } else {
            if self.recent.len() == 4 {
                self.recent.pop_front();
            }
            Probe {
                address,
                words: resources.cpu_pair(address),
                ..Probe::default()
            }
        };
        let result = self.classify_probe(resources, space, programs, &mut probe);
        self.recent.push_back(probe);
        result
    }

    fn classify_probe(
        &mut self,
        resources: &Resources,
        space: &SharedSpace,
        programs: &[nvn::Program],
        probe: &mut Probe,
    ) -> Option<Ordered> {
        let words = probe.words.as_ref()?;
        self.cpu_backed += 1;
        if probe.unknown_alias {
            return None;
        }
        self.program_visits += self.writers.extend(resources, programs) as u64;
        if self.writers.image_overlap(words) {
            probe.unknown_alias = true;
            return None;
        }
        let raw = words.each_ref().map(|word| self.writers.raw_overlap(word));
        self.independent += u64::from(raw == [false; 2]);
        let mem = space.lock().ok()?;
        let mut operand = |index: usize| {
            let word = &words[index];
            if raw[index] {
                if !mem.readable(GuestAddr::new(word.at), 8) {
                    return None;
                }
                // The original pending writer changes this word before the
                // comparison. Sampling the old host value grants no authority
                // and cannot decide the condition. Ordered input preparation
                // still seeds untouched bytes and preserves all alias effects.
                self.pending_operands += 1;
                return Some(Word::Raw(word.clone()));
            }
            let saved = &mut probe.sampled[index];
            let value = match *saved {
                Some(v) => v,
                None => match resources.preview_cpu_word(&mem, word.at).ok()? {
                    CpuOperand::Sampled { value, retained } => {
                        debug_assert!(retained);
                        self.retained_observation_hits += 1;
                        *saved = Some(value);
                        value
                    }
                    CpuOperand::Ready(v) => v,
                    CpuOperand::Device(slice) if slice.address() == word.physical => {
                        self.resident_operands += 1;
                        return Some(Word::Raw(word.clone()));
                    }
                    _ => return None,
                },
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
            cpu: words.each_ref().map(|word| word.at),
            pools: words.each_ref().map(|word| word.pool.serial),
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
        let word = |va: u64| {
            let limit = va.checked_add(8)?;
            let mut resolved = None;
            self.pools.cpu_aliases(va, limit, |pool, start, end, at| {
                if start == va && end == limit {
                    resolved = pool.cpu_slice(at, 8).ok().map(|span| CpuWord {
                        at,
                        pool: pool.clone(),
                        caller: va,
                        offset: at - pool.source.unwrap(),
                        physical: span.address(),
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
        } else if mem.cpu_guard().is_some_and(|g| g.overlaps(at, 8)) {
            return Ok(None);
        } else {
            mem.read(va, &mut word)
        }
        .map_err(|detail| BootFault::Memory { detail })?;
        Ok(Some(u64::from_le_bytes(word)))
    }

    fn preview_cpu_word(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<CpuOperand, BootFault> {
        if let Some(value) = self.canonical_cpu_word(mem, at)? {
            return Ok(CpuOperand::Ready(value));
        }
        Ok(match self.preview_raw_operand::<8>(mem, at)? {
            Sample::Value(value) => CpuOperand::Sampled {
                value: u64::from_le_bytes(value),
                retained: true,
            },
            Sample::Device(slice) => CpuOperand::Device(slice),
            Sample::Unavailable | Sample::Wait(_) => CpuOperand::Publish(at),
        })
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
