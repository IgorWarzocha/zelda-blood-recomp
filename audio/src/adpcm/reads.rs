//! DSP DMA observations and decoded-frame reuse scoped to one voice render tick.
use super::Memory;
use crate::{Error, audren::WaveBuffer};
use std::collections::HashMap;

const BLOCK_BYTES: u64 = 256;
type BlockKey = (u64, usize);

pub(super) enum SampleBytes {
    Frame([u8; 8]),
    Prefix([u8; 2]),
}

pub(super) struct Decoded {
    pub buffer: i32,
    pub at: u64,
    pub start: [i16; 2],
    pub samples: [i16; 14],
}

#[derive(Default)]
pub(crate) struct Reads {
    coefficients: Option<(u64, [i16; 16])>,
    contexts: HashMap<u64, [u8; 6]>,
    // Sequential samples borrow the current snapshot without hashing. Parked
    // blocks keep their original observations for loops and interpolation.
    current_block: Option<(BlockKey, Vec<u8>)>,
    previous_blocks: HashMap<BlockKey, Vec<u8>>,
    pub(super) decoded: Option<Decoded>,
}

impl Reads {
    pub(super) fn coefficients(
        &mut self,
        memory: &impl Memory,
        address: u64,
    ) -> Result<[i16; 16], Error> {
        if let Some((at, coefficients)) = self.coefficients {
            if at == address {
                return Ok(coefficients);
            }
        }
        let mut bytes = [0; 32];
        memory.read_into(address, &mut bytes)?;
        let coefficients =
            std::array::from_fn(|i| i16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
        self.decoded = None;
        self.coefficients = Some((address, coefficients));
        Ok(coefficients)
    }

    pub(super) fn context(&mut self, memory: &impl Memory, address: u64) -> Result<[u8; 6], Error> {
        if let Some(context) = self.contexts.get(&address) {
            return Ok(*context);
        }
        let mut context = [0; 6];
        memory.read_into(address, &mut context)?;
        self.contexts.insert(address, context);
        Ok(context)
    }

    pub(super) fn sample_bytes(
        &mut self,
        memory: &impl Memory,
        buffer: &WaveBuffer,
        offset: u64,
        bytes: usize,
        at_frame_start: bool,
    ) -> Result<SampleBytes, Error> {
        let address = buffer
            .address
            .checked_add(offset)
            .ok_or(Error::Rejected("ADPCM wave address wraps"))?;
        let block_offset = offset / BLOCK_BYTES * BLOCK_BYTES;
        let length = buffer
            .size
            .checked_sub(block_offset)
            .ok_or(Error::Rejected("ADPCM block outside wave buffer"))?
            .min(BLOCK_BYTES) as usize;
        let block_address = buffer
            .address
            .checked_add(block_offset)
            .ok_or(Error::Rejected("ADPCM wave address wraps"))?;
        let key = (block_address, length);
        let snapshot = match &self.current_block {
            Some((at, snapshot)) if *at == key => snapshot.as_slice(),
            _ => match self.switch_block(memory, key) {
                Some(snapshot) => snapshot,
                None => {
                    return self
                        .scalar_sample_bytes(memory, address, bytes)
                        .map(SampleBytes::Prefix);
                }
            },
        };
        let begin = (offset - block_offset) as usize;
        if at_frame_start
            && let Some(frame) = snapshot
                .get(begin..)
                .and_then(|tail| tail.first_chunk::<8>())
        {
            return Ok(SampleBytes::Frame(*frame));
        }
        // Validate the same prefix as the scalar read; decode only its endpoints.
        let source = snapshot
            .get(begin..begin + bytes)
            .ok_or(Error::Rejected("ADPCM sample outside block snapshot"))?;
        Ok(SampleBytes::Prefix([source[0], source[bytes - 1]]))
    }

    fn switch_block(&mut self, memory: &impl Memory, key: BlockKey) -> Option<&[u8]> {
        let snapshot = if let Some(snapshot) = self.previous_blocks.remove(&key) {
            snapshot
        } else {
            let (address, length) = key;
            let mut snapshot = vec![0; length];
            if memory.read_into(address, &mut snapshot).is_err() {
                // A later byte may be unreadable. Retry the exact scalar read
                // so the failed bulk read does not move the fault forward.
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("audio: ADPCM block DMA read failed; preserving ordered scalar reads for unavailable blocks"));
                return None;
            }
            snapshot
        };
        if let Some((old_key, old_snapshot)) = self.current_block.replace((key, snapshot)) {
            self.previous_blocks.insert(old_key, old_snapshot);
        }
        self.current_block
            .as_ref()
            .map(|(_, bytes)| bytes.as_slice())
    }

    fn scalar_sample_bytes(
        &mut self,
        memory: &impl Memory,
        address: u64,
        bytes: usize,
    ) -> Result<[u8; 2], Error> {
        let mut frame = [0; 8];
        memory.read_into(address, &mut frame[..bytes])?;
        Ok([frame[0], frame[bytes - 1]])
    }
}
