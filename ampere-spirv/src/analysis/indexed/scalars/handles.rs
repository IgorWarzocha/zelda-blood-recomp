//! Exact loaded-word copies share the scalar CFG's clobbers and joins.
use super::super::{Bank, Origins, arithmetic, consumer};
use super::*;
use crate::interface::{
    GlobalRoot, ImageHandle, ImageHandleLoad, ImageHandleSource, ImageHandleValue, PointerPath,
};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Sources(BTreeMap<u16, Loaded>);

pub(in super::super) type Loaded = Arc<[ImageHandleLoad]>;

// A missing producer is opaque, including one missing CFG predecessor. A
// bounded may-union widens to opaque rather than forgetting any alternative.
const MAX_PRODUCERS: usize = 8;

fn key(dest: Dest) -> Option<u16> {
    match dest {
        Dest::Reg(index) if index < 255 => Some(u16::from(index)),
        Dest::Ur(index) if index < 63 => Some(256 + u16::from(index)),
        _ => None,
    }
}

impl Sources {
    pub(super) fn write(&mut self, dest: Dest, value: Option<Loaded>) {
        if let Some(key) = key(dest) {
            if let Some(value) = value {
                self.0.insert(key, value);
            } else {
                self.0.remove(&key);
            }
        }
    }

    pub(super) fn merge(&mut self, other: &Self) -> bool {
        let mut changed = false;
        self.0.retain(|key, values| {
            let Some(incoming) = other.0.get(key) else {
                changed = true;
                return false;
            };
            let mut unseen = incoming
                .iter()
                .filter(|candidate| !values.contains(candidate));
            let Some(first) = unseen.next() else {
                return true;
            };
            changed = true;
            let mut union = values.to_vec();
            union.push(first.clone());
            union.extend(unseen.cloned());
            if union.len() > MAX_PRODUCERS {
                return false;
            }
            *values = union.into();
            true
        });
        changed
    }

    fn get(&self, dest: Dest) -> Option<Loaded> {
        self.0.get(&key(dest)?).cloned()
    }

    pub(super) fn copied(&self, word: Word, instruction: &Inst) -> Option<(Dest, Loaded)> {
        let (dest, source) = match *instruction {
            Inst::Alu {
                dest,
                op: Alu::IAdd,
                a,
                b,
                c,
                sat: false,
                ..
            } if !a.abs
                && !a.neg
                && matches!(b.val, Val::Imm(0))
                && !b.neg
                && !b.abs
                && matches!(c.val, Val::Imm(0))
                && !c.neg
                && !c.abs =>
            {
                let source = match a.val {
                    Val::Reg(register) => Dest::Reg(register),
                    Val::Ur(register) => Dest::Ur(register),
                    _ => return None,
                };
                (dest, source)
            }
            // An elected lane's word belongs to the complete set of loaded
            // candidates. Runtime must resolve every candidate through the
            // same operation's readonly input proof before using this source.
            Inst::Native { .. } if word.opcode() == 0x3c2 => (
                Dest::Ur(word.bits(16, 8) as u8),
                Dest::Reg(word.bits(24, 8) as u8),
            ),
            _ => return None,
        };
        self.get(source).map(|value| (dest, value))
    }
}

impl State {
    pub(in super::super) fn track_image_handles(&mut self) {
        self.image_sources = Some(Sources::default());
    }

    pub(in super::super) fn image_load(
        &self,
        index: usize,
        words: &[Word],
        registers: &Bank<Origins>,
        uniforms: &Bank<Origins>,
    ) -> Vec<(Dest, Loaded)> {
        let word = words[index];
        if self.image_sources.is_none()
            || !matches!(word.opcode(), 0x381 | 0x981)
            || !matches!(word.bits(73, 3), 4..=6)
        {
            return Vec::new();
        }
        let input = arithmetic::address(word, registers, uniforms, self);
        let [origin] = input.0.as_slice() else {
            return Vec::new();
        };
        // No partial/ambiguous CB pair, indexed pointer bucket or nested
        // memory-derived pointer may become an exact loaded-word producer.
        if input.1 || origin.stride != 1 << 31 || origin.path != PointerPath::default() {
            return Vec::new();
        }
        // The maximum congruence is still a residue, not an exact CB offset.
        // Verify that the originating instruction really uses this fixed slot.
        let producer = words[origin.producer / 4];
        let byte = producer.bits(38, 16);
        if byte != origin.byte
            || !match producer.opcode() {
                0xa11 | 0xab9 => true,
                0xabb => producer.bits(24, 6) == 63 && byte < 0x8000,
                0xb82 => producer.bits(24, 8) == 255 && byte < 0x8000,
                _ => false,
            }
        {
            return Vec::new();
        }
        let extent = consumer::extent(word, origin.delta.clone());
        if extent.displacement.is_none() {
            return Vec::new();
        }
        // This DAG describes the value at this load. Do not rebind it when a
        // later register acquires another value. Varying terms are complete
        // candidate domains, not a selected address. Runtime accepts only a
        // bounded complete set; writes/joins still own the loaded-word witness.
        (0..extent.bytes / 4)
            .filter_map(|part| {
                let register = word.bits(16, 8).checked_add(part)?;
                if register >= 255 {
                    return None;
                }
                Some((
                    Dest::Reg(register as u8),
                    Arc::from([ImageHandleLoad {
                        root: GlobalRoot {
                            instruction: index as u32 * 16,
                            bank: origin.bank,
                            byte: origin.byte,
                            access: crate::interface::ACCESS_READ,
                            path: origin.path,
                            extent: extent.clone(),
                        },
                        word_offset: part * 4,
                    }]),
                ))
            })
            .collect()
    }

    pub(in super::super) fn publish_image_load(&mut self, values: Vec<(Dest, Loaded)>) {
        if let Some(sources) = &mut self.image_sources {
            for (dest, value) in values {
                sources.write(dest, Some(value));
            }
        }
    }

    pub(in super::super) fn image_handle(
        &self,
        index: usize,
        word: Word,
    ) -> Option<ImageHandleSource> {
        let usage = crate::analysis::image_use(word, index as u32 * 16)?;
        let ImageHandle::Register { index, uniform } = usage.handle else {
            return None;
        };
        let scalar = if uniform {
            self.uniform(index.into())
        } else {
            self.register(index.into())
        };
        let dest = if uniform {
            Dest::Ur(index)
        } else {
            Dest::Reg(index)
        };
        let loaded = self
            .image_sources
            .as_ref()
            .and_then(|sources| sources.get(dest));
        let value = match (scalar, loaded) {
            (Some(value), _) if value.invocation_invariant() => ImageHandleValue::Scalar(value),
            // Block entry gives unknown registers an abstract Range. Keep the
            // original load witness instead of replacing it with that range.
            (_, Some(origins)) => ImageHandleValue::Loaded(origins),
            (Some(value), None) if value.bounded_value() != Some((0, u32::MAX)) => {
                // SEL, first-active and bounded CFG values can identify a small
                // complete handle set despite differing between invocations.
                // Runtime retains the opaque route when that set is too large.
                ImageHandleValue::Scalar(value)
            }
            _ => return None,
        };
        Some(ImageHandleSource {
            instruction: usage.instruction,
            value,
        })
    }
}
