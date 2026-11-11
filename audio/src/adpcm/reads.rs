//! DSP DMA observations scoped to one voice render tick. Predictor history is
//! still decoded sample by sample; only repeated guest byte reads are removed.
use super::{Memory, capture::Trace};
use crate::{Error, audren::WaveBuffer};
use std::collections::HashMap;

const BLOCK_BYTES: u64 = 256;

#[derive(Default)]
pub(crate) struct Reads {
    coefficients: Option<(u64, [i16; 16])>,
    contexts: HashMap<u64, [u8; 6]>,
    blocks: HashMap<(u64, usize), Vec<u8>>,
    pub(super) trace: Option<Trace>,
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
            .blocks
            .iter()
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

    pub(super) fn frame(
        &mut self,
        memory: &impl Memory,
        buffer: &WaveBuffer,
        offset: u64,
        bytes: usize,
    ) -> Result<[u8; 8], Error> {
        let address = buffer
            .address
            .checked_add(offset)
            .ok_or(Error::Rejected("ADPCM wave address wraps"))?;
        #[cfg(feature = "adpcm-perf")]
        if self.scalar {
            let mut frame = [0; 8];
            memory.read_into(address, &mut frame[..bytes])?;
            return Ok(frame);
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
                if self.trace.is_some() {
                    self.scalar_observations
                        .push((address, frame[..bytes].to_vec()));
                }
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
