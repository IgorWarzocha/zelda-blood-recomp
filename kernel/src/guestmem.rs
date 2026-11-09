//! Guest words the kernel SVCs load and store.
//!
//! Lock words, condvar keys, address-arbiter values, and each thread's TLR live
//! here until a memory crate owns the guest map. Bytes not yet stored read as
//! zero. A span is readable when every byte sits in a marked range.

use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct GuestWords {
    bytes: BTreeMap<u64, u8>,
    ranges: Vec<(u64, u64)>,
}

impl GuestWords {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_readable(&mut self, addr: u64, len: u64) {
        if len == 0 {
            return;
        }
        let Some(end) = addr.checked_add(len) else {
            return;
        };
        self.ranges.push((addr, end));
    }

    pub fn readable(&self, addr: u64, len: u64) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = addr.checked_add(len) else {
            return false;
        };
        (addr..end).all(|byte| self.covers(byte))
    }

    pub fn read_u8(&self, addr: u64) -> u8 {
        self.bytes.get(&addr).copied().unwrap_or(0)
    }

    pub fn write_u8(&mut self, addr: u64, value: u8) {
        self.bytes.insert(addr, value);
        self.mark_readable(addr, 1);
    }

    pub fn read_u16(&self, addr: u64) -> u16 {
        u16::from_le_bytes([self.read_u8(addr), self.read_u8(addr.wrapping_add(1))])
    }

    pub fn write_u16(&mut self, addr: u64, value: u16) {
        let bytes = value.to_le_bytes();
        self.write_u8(addr, bytes[0]);
        self.write_u8(addr.wrapping_add(1), bytes[1]);
    }

    pub fn read_u32(&self, addr: u64) -> u32 {
        let mut bytes = [0; 4];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = self.read_u8(addr.wrapping_add(index as u64));
        }
        u32::from_le_bytes(bytes)
    }

    pub fn write_u32(&mut self, addr: u64, value: u32) {
        for (index, byte) in value.to_le_bytes().into_iter().enumerate() {
            self.write_u8(addr.wrapping_add(index as u64), byte);
        }
    }

    pub fn read_u64(&self, addr: u64) -> u64 {
        let mut bytes = [0; 8];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = self.read_u8(addr.wrapping_add(index as u64));
        }
        u64::from_le_bytes(bytes)
    }

    pub fn write_u64(&mut self, addr: u64, value: u64) {
        for (index, byte) in value.to_le_bytes().into_iter().enumerate() {
            self.write_u8(addr.wrapping_add(index as u64), byte);
        }
    }

    /// Compare-and-swap of one 32-bit word. On failure `expected` becomes the word present now.
    pub fn cas_u32(&mut self, addr: u64, expected: &mut u32, new: u32) -> bool {
        let current = self.read_u32(addr);
        if current == *expected {
            self.write_u32(addr, new);
            true
        } else {
            *expected = current;
            false
        }
    }

    pub fn read_bytes(&self, addr: u64, len: usize) -> Vec<u8> {
        (0..len)
            .map(|index| self.read_u8(addr.wrapping_add(index as u64)))
            .collect()
    }

    pub fn write_bytes(&mut self, addr: u64, bytes: &[u8]) {
        for (index, byte) in bytes.iter().copied().enumerate() {
            self.write_u8(addr.wrapping_add(index as u64), byte);
        }
    }

    pub fn read_u32s(&self, addr: u64, count: usize) -> Vec<u32> {
        (0..count)
            .map(|index| self.read_u32(addr.wrapping_add((index as u64).wrapping_mul(4))))
            .collect()
    }

    fn covers(&self, addr: u64) -> bool {
        self.ranges
            .iter()
            .any(|(start, end)| addr >= *start && addr < *end)
    }
}

impl crate::Kernel {
    pub fn write_u32(&mut self, addr: u64, value: u32) {
        self.words.write_u32(addr, value);
    }

    pub fn read_u32(&self, addr: u64) -> u32 {
        self.words.read_u32(addr)
    }

    pub fn write_u64(&mut self, addr: u64, value: u64) {
        self.words.write_u64(addr, value);
    }

    pub fn read_u64(&self, addr: u64) -> u64 {
        self.words.read_u64(addr)
    }

    pub fn mark_readable(&mut self, addr: u64, len: u64) {
        self.words.mark_readable(addr, len);
    }

    pub fn write_bytes(&mut self, addr: u64, bytes: &[u8]) {
        self.words.write_bytes(addr, bytes);
    }
}
