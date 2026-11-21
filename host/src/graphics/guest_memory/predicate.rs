//! Observe just one aligned counter value; never read the timestamp between operands.
use super::*;
use crate::map::SharedSpace;
use memory::GuestAddr;

pub(in crate::graphics) enum Operand {
    Ready(u64),
    Sampled(u64),
    Publish(u64),
    Wait(nvn::Submission),
    Device(nvn::Readback),
}

#[derive(Clone, Copy)]
struct CpuWord {
    at: u64,
    serial: u64,
    offset: u64,
    physical: u64,
}

#[derive(Default)]
pub(in crate::graphics) struct PredicatePrefix {
    // The device lock holds mappings fixed for one drive. A new physical
    // queue tail starts a different unsubmitted prefix, even at equal length.
    key: Option<(u64, Option<u64>)>,
    words: Option<[CpuWord; 2]>,
    // GPU samples remain immutable while this drive holds the device lock.
    // Ordinary CPU words can change between predicates and are never cached.
    sampled: [Option<u64>; 2],
    checked: usize,
    attempted: u64,
    cpu_backed: u64,
    independent: u64,
    joined: u64,
}

impl Drop for PredicatePrefix {
    fn drop(&mut self) {
        if self.attempted != 0 {
            platform::frame_trace::event(
                "nvn_predicate_prefix",
                format_args!(
                    "attempted={} cpu_backed={} independent={} joined={}",
                    self.attempted, self.cpu_backed, self.independent, self.joined
                ),
            );
        }
    }
}

impl PredicatePrefix {
    pub(in crate::graphics) fn independent_words(
        &mut self,
        resources: &Resources,
        space: &SharedSpace,
        address: u64,
        tail: Option<u64>,
        programs: &[nvn::Program],
    ) -> Option<[u64; 2]> {
        self.attempted += 1;
        if self.key != Some((address, tail)) {
            self.checked = 0;
            self.sampled = [None; 2];
            self.key = Some((address, tail));
            self.words = resources.cpu_pair(address);
        }
        let words = self.words?;
        self.cpu_backed += 1;
        for program in &programs[self.checked..] {
            if words
                .iter()
                .any(|w| program.writes_raw(w.physical, w.physical + 8))
            {
                return None;
            }
            for access in program.texture_writes() {
                // Whole storage is a conservative bound for tiled image writes.
                // Fragmented virtual storage or an unknown owner takes the cut.
                let image = resources.scene_image_key(&access.surface).ok()??;
                if words.iter().any(|w| {
                    w.serial == image.generation
                        && w.offset < image.offset + image.size
                        && image.offset < w.offset + 8
                }) {
                    return None;
                }
            }
        }
        self.checked = programs.len();
        self.independent += 1;
        let mem = space.lock().ok()?;
        let mut out = [0; 2];
        for ((word, dst), saved) in words.into_iter().zip(&mut out).zip(&mut self.sampled) {
            *dst = match *saved {
                Some(v) => v,
                None => match resources.read_cpu_word(&mem, word.at).ok()? {
                    Operand::Sampled(v) => { *saved = Some(v); v }
                    Operand::Ready(v) => v,
                    _ => return None,
                },
            };
        }
        self.joined += 1;
        Some(out)
    }
}

impl Resources {
    fn cpu_pair(&self, address: u64) -> Option<[CpuWord; 2]> {
        let word = |va: u64| {
            let limit = va.checked_add(8)?;
            let mut resolved = None;
            self.pools.cpu_aliases(va, limit, |pool, start, end, at| {
                if start == va && end == limit {
                    resolved = pool.cpu_slice(at, 8).ok().map(|span| CpuWord {
                        at,
                        serial: pool.serial,
                        offset: at - pool.source.unwrap(),
                        physical: span.address(),
                    });
                }
            });
            resolved
        };
        Some([word(address)?, word(address.checked_add(16)?)?])
    }

    fn read_cpu_word(&self, mem: &memory::AddressSpace, at: u64) -> Result<Operand, BootFault> {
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
            return Ok(match self.sample_raw::<8>(mem, at)? {
                Sample::Value(value) => Operand::Sampled(u64::from_le_bytes(value)),
                Sample::Wait(receipt) => Operand::Wait(receipt),
                Sample::Unavailable => Operand::Publish(at),
            });
        } else {
            mem.read(va, &mut word)
        }
        .map_err(|detail| BootFault::Memory { detail })?;
        Ok(Operand::Ready(u64::from_le_bytes(word)))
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
            let mem = space
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "memory" })?;
            return self.read_cpu_word(&mem, at);
        }
        let span = device.binding(address, 8).map_err(fault)?;
        self.prepare_texel_read(device, std::slice::from_ref(&span), None)?;
        Ok(Operand::Device(
            device.begin_read_physical_ranges(&[span]).map_err(fault)?,
        ))
    }
}
