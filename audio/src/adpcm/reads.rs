//! DSP DMA observations scoped to one voice render tick. Predictor history is
//! still decoded sample by sample; only repeated guest byte reads are removed.
use crate::{Error, audren::WaveBuffer, guest::GuestMemory};
use std::collections::HashMap;

const BLOCK_BYTES: u64 = 256;

#[derive(Default)]
pub(crate) struct Reads {
    coefficients: Option<[i16; 16]>,
    contexts: HashMap<u64, [u8; 6]>,
    blocks: HashMap<(u64, usize), Vec<u8>>,
}

impl Reads {
    pub(super) fn coefficients(
        &mut self,
        memory: &GuestMemory,
        address: u64,
    ) -> Result<[i16; 16], Error> {
        if let Some(coefficients) = self.coefficients {
            return Ok(coefficients);
        }
        let mut bytes = [0; 32];
        memory.read_into(address, &mut bytes)?;
        let coefficients =
            std::array::from_fn(|i| i16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
        self.coefficients = Some(coefficients);
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| eprintln!("audio: ADPCM uses voice-tick coefficient/context and 256-byte compressed-block DMA snapshots; no guest bytes retained across ticks"));
        Ok(coefficients)
    }

    pub(super) fn context(&mut self, memory: &GuestMemory, address: u64) -> Result<[u8; 6], Error> {
        if let Some(context) = self.contexts.get(&address) {
            return Ok(*context);
        }
        let mut context = [0; 6];
        memory.read_into(address, &mut context)?;
        self.contexts.insert(address, context);
        Ok(context)
    }

    pub(super) fn frame(
        &mut self,
        memory: &GuestMemory,
        buffer: &WaveBuffer,
        offset: u64,
        bytes: usize,
    ) -> Result<[u8; 8], Error> {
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
        if let std::collections::hash_map::Entry::Vacant(entry) = self.blocks.entry(key) {
            let mut snapshot = vec![0; length];
            if memory.read_into(block_address, &mut snapshot).is_ok() {
                entry.insert(snapshot);
            } else {
                // A later byte in the declared wave may not be readable. Keep
                // the original ordered failure boundary rather than failing
                // early or manufacturing silence after a bulk-read failure.
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("audio: ADPCM block DMA read failed; preserving ordered scalar reads for unavailable blocks"));
                let mut frame = [0; 8];
                memory.read_into(address, &mut frame[..bytes])?;
                return Ok(frame);
            }
        }
        let begin = (offset - block_offset) as usize;
        let source = self.blocks[&key]
            .get(begin..begin + bytes)
            .ok_or(Error::Rejected("ADPCM sample outside block snapshot"))?;
        let mut frame = [0; 8];
        frame[..bytes].copy_from_slice(source);
        Ok(frame)
    }
}
