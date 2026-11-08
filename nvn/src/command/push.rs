//! Push-constant recording. Deferred pushes store the guest pointer and read
//! it at submit. Immediate pushes copy the words now. `WaitSync` reports no
//! hardware command memory: the C driver emits that wait at submit.

use super::CommandBuffer;
use crate::record::{Body, GuestAddr, Operand, PushConstants, WaitSync};

impl CommandBuffer {
    pub fn wait_sync(&mut self, sync: GuestAddr) {
        self.push_record(Body::WaitSync(WaitSync { sync }), Some(0));
    }

    pub fn push_constants(&mut self, compute: bool, table: i32, offset: i32, data: &[u8]) {
        let bytes = u32::try_from(data.len()).unwrap_or(u32::MAX);
        self.push(compute, table, offset, bytes, None, data);
    }

    /// Stores `source` and the byte count. The bytes at `source` are not read
    /// until submit preparation.
    pub fn push_constants_deferred(
        &mut self,
        compute: bool,
        table: i32,
        offset: i32,
        source: GuestAddr,
        bytes: u32,
    ) {
        self.push(compute, table, offset, bytes, Some(source), &[]);
    }

    fn push(
        &mut self,
        compute: bool,
        table: i32,
        mut offset: i32,
        mut bytes: u32,
        source: Option<GuestAddr>,
        data: &[u8],
    ) {
        let table = table & 7;
        if source.is_some() {
            offset = i32::from(offset as u8);
        }
        if bytes > 0x100 {
            bytes = 0x100;
        }
        if bytes < 4 {
            return;
        }
        let end = u64::from(offset as u32) + u64::from(bytes);
        if offset < 0 || end > 0x100 || (offset & 3) != 0 {
            return;
        }
        let words_n = (bytes / 4) as usize;
        let stored = (words_n * 4) as i32;
        let mut words = [0u32; 64];
        let operand = if let Some(source) = source {
            Operand::Deferred {
                source,
                captured: words,
            }
        } else {
            store_words(&mut words, &data[..stored as usize]);
            Operand::Immediate(words)
        };
        self.push_record(
            Body::PushConst(PushConstants {
                compute,
                table,
                offset,
                bytes: stored,
                words: operand,
            }),
            Some(4 * (words_n as u64 + 2)),
        );
    }
}

fn store_words(words: &mut [u32; 64], bytes: &[u8]) {
    for (index, chunk) in bytes.chunks_exact(4).enumerate() {
        let mut buf = [0u8; 4];
        buf.copy_from_slice(chunk);
        words[index] = u32::from_le_bytes(buf);
    }
}
