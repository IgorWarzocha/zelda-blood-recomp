/// One 16-byte guest Ampere instruction.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Word([u32; 4]);

impl Word {
    pub(crate) fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 16 {
            return None;
        }
        let mut words = [0; 4];
        for (index, word) in words.iter_mut().enumerate() {
            let at = index * 4;
            *word = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        }
        Some(Self(words))
    }

    pub(crate) fn bits(self, offset: u32, count: u32) -> u32 {
        let shift = offset % 32;
        let mut value = u64::from(self.0[(offset / 32) as usize]) >> shift;
        if shift + count > 32 {
            value |= u64::from(self.0[(offset / 32) as usize + 1]) << (32 - shift);
        }
        (value & ((1u64 << count) - 1)) as u32
    }

    pub(crate) fn opcode(self) -> u32 {
        self.bits(0, 12)
    }

    pub(crate) fn word(self, index: usize) -> u32 {
        self.0[index]
    }

    /// Predicate field. `7` is always-true.
    pub(crate) fn predicate(self) -> u32 {
        self.bits(12, 4)
    }
}
