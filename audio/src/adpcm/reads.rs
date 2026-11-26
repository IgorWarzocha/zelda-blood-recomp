//! DSP DMA observations scoped to one voice render tick. Predictor history is
//! applied one sample at a time from the frame `gc_adpcm` just decoded. Only
//! repeated guest byte reads are removed.
use super::{Memory, capture::Trace};
use crate::{Error, audren::WaveBuffer};
use std::collections::HashMap;

const BLOCK_BYTES: u64 = 256;
type BlockKey = (u64, usize);

pub(super) struct Decoded {
    pub buffer: i32,
    pub at: u64,
    pub start_h1: i16,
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
    pub(super) trace: Option<Trace>,
    pub(super) decoded: Option<Decoded>,
    scalar_observations: Vec<(u64, Vec<u8>)>,
    #[cfg(feature = "adpcm-perf")]
    scalar: bool,
}

impl Reads {
    pub(crate) fn for_tick(voice: u32, source_rate: u32, output_rate: i32, frames: usize) -> Self {
        Self {
            trace: Trace::begin(voice, source_rate, output_rate, frames),
            ..Self::default()
        }
    }

    #[cfg(feature = "adpcm-perf")]
    pub(super) fn scalar() -> Self {
        Self {
            scalar: true,
            ..Self::default()
        }
    }

    pub(crate) fn finish_capture(&mut self) {
        let Some(trace) = self.trace.take() else {
            return;
        };
        let mut regions: Vec<_> = self
            .previous_blocks
            .iter()
            .chain(self.current_block.iter().map(|(key, bytes)| (key, bytes)))
            .map(|(&(address, _), bytes)| (address, bytes.clone()))
            .collect();
        regions.extend(
            self.contexts
                .iter()
                .map(|(&address, bytes)| (address, bytes.to_vec())),
        );
        regions.extend(self.scalar_observations.iter().cloned());
        if let Some((address, coefficients)) = self.coefficients {
            regions.push((
                address,
                coefficients
                    .into_iter()
                    .flat_map(i16::to_le_bytes)
                    .collect(),
            ));
        }
        regions.sort_by_key(|region| region.0);
        trace.finish(regions);
    }

    pub(super) fn coefficients(
        &mut self,
        memory: &impl Memory,
        address: u64,
    ) -> Result<[i16; 16], Error> {
        #[cfg(feature = "adpcm-perf")]
        if self.scalar {
            let mut bytes = [0; 32];
            memory.read_into(address, &mut bytes)?;
            return Ok(std::array::from_fn(|i| {
                i16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]])
            }));
        }
        if let Some((at, coefficients)) = self.coefficients {
            if at == address {
                return Ok(coefficients);
            }
        }
        let mut bytes = [0; 32];
        memory.read_into(address, &mut bytes)?;
        let coefficients =
            std::array::from_fn(|i| i16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]));
        self.coefficients = Some((address, coefficients));
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| eprintln!("audio: ADPCM uses voice-tick coefficient/context and 256-byte compressed-block DMA snapshots; no guest bytes retained across ticks"));
        Ok(coefficients)
    }

    pub(super) fn context(&mut self, memory: &impl Memory, address: u64) -> Result<[u8; 6], Error> {
        #[cfg(feature = "adpcm-perf")]
        if self.scalar {
            let mut context = [0; 6];
            memory.read_into(address, &mut context)?;
            return Ok(context);
        }
        if let Some(context) = self.contexts.get(&address) {
            return Ok(*context);
        }
        let mut context = [0; 6];
        memory.read_into(address, &mut context)?;
        self.contexts.insert(address, context);
        Ok(context)
    }

    /// Eight frame bytes already in this tick's snapshot. A miss does not read
    /// guest memory; the caller keeps the existing prefix read.
    pub(super) fn frame_bytes(&mut self, buffer: &WaveBuffer, offset: u64) -> Option<[u8; 8]> {
        #[cfg(feature = "adpcm-perf")]
        if self.scalar {
            return None;
        }
        let block_offset = offset / BLOCK_BYTES * BLOCK_BYTES;
        let length = buffer.size.checked_sub(block_offset)?.min(BLOCK_BYTES) as usize;
        let block_address = buffer.address.checked_add(block_offset)?;
        let key = (block_address, length);
        let snapshot = match &self.current_block {
            Some((at, bytes)) if *at == key => bytes.as_slice(),
            _ => return None,
        };
        let begin = (offset - block_offset) as usize;
        snapshot.get(begin..begin + 8)?.try_into().ok()
    }

    pub(super) fn sample_bytes(
        &mut self,
        memory: &impl Memory,
        buffer: &WaveBuffer,
        offset: u64,
        bytes: usize,
    ) -> Result<[u8; 2], Error> {
        let address = buffer
            .address
            .checked_add(offset)
            .ok_or(Error::Rejected("ADPCM wave address wraps"))?;
        #[cfg(feature = "adpcm-perf")]
        if self.scalar {
            return self.scalar_sample_bytes(memory, address, bytes);
        }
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
                None => return self.scalar_sample_bytes(memory, address, bytes),
            },
        };
        let begin = (offset - block_offset) as usize;
        // Validate the same prefix as the scalar read; decode only its endpoints.
        let source = snapshot
            .get(begin..begin + bytes)
            .ok_or(Error::Rejected("ADPCM sample outside block snapshot"))?;
        Ok([source[0], source[bytes - 1]])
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
        if self.trace.is_some() {
            self.scalar_observations
                .push((address, frame[..bytes].to_vec()));
        }
        Ok([frame[0], frame[bytes - 1]])
    }
}
