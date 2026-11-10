//! Frame-local DMA observation of queued PCM bytes. This deliberately samples
//! each requested byte once per voice render tick, not at each C interpolation
//! access. It never retains wave data across ticks or buffer consumption.
use super::{Walk, pcm_address, step};
use crate::{
    Error,
    audren::{ServerVoice, VOICE_CHANNELS},
    guest::GuestMemory,
    pcm,
};

struct Region {
    address: u64,
    bytes: Vec<u8>,
}

pub(super) struct Reads(Vec<Region>);

impl Reads {
    pub(super) fn capture(
        voice: &ServerVoice,
        memory: &GuestMemory,
        mut walk: Walk,
        frames: usize,
        mut fraction: f64,
        advance: f64,
    ) -> Result<Option<Self>, Error> {
        let width = pcm::width(voice.input.sample_format);
        if width == 0 {
            return Ok(None);
        }
        let channels = (voice.input.channel_count as usize).min(VOICE_CHANNELS);
        let mut addresses = Vec::new();
        // Use exactly the live renderer's walk, including interpolation into
        // the next queued wave, loops, skipped input samples and end silence.
        for _ in 0..frames {
            let mut next = walk;
            step(&mut next, voice);
            for channel in 0..channels {
                for position in [&walk, &next] {
                    if let Some((address, _)) = pcm_address(position, voice, channel)? {
                        addresses.push(address);
                    }
                }
            }
            fraction += advance;
            while fraction >= 1.0 {
                fraction -= 1.0;
                step(&mut walk, voice);
            }
        }
        addresses.sort_unstable();
        addresses.dedup();
        let mut spans: Vec<(u64, u64)> = Vec::new();
        for address in addresses {
            let end = address
                .checked_add(width as u64)
                .ok_or(Error::Rejected("PCM sample address wraps"))?;
            if let Some(previous) = spans.last_mut().filter(|span| address <= span.1) {
                previous.1 = previous.1.max(end);
            } else {
                spans.push((address, end));
            }
        }
        let mut regions = Vec::with_capacity(spans.len());
        for (address, end) in spans {
            let length = usize::try_from(end - address)
                .map_err(|_| Error::Rejected("PCM render snapshot size"))?;
            let mut bytes = vec![0; length];
            if let Err(error) = memory.read_into(address, &mut bytes) {
                // A bulk read may fail at a later sample than the first one.
                // Discard it and let the original ordered reads report their
                // own error; never turn an unreadable region into silence.
                eprintln!(
                    "audio: PCM render snapshot read failed ({error:?}); using ordered scalar reads for this voice tick"
                );
                return Ok(None);
            }
            regions.push(Region { address, bytes });
        }
        if !regions.is_empty() {
            static ANNOUNCE: std::sync::Once = std::sync::Once::new();
            ANNOUNCE.call_once(|| {
                eprintln!("audio: queued PCM uses a frame-local DMA snapshot per voice render tick")
            });
        }
        Ok(Some(Self(regions)))
    }

    pub(super) fn sample(&self, address: u64, width: usize) -> Result<[u8; 4], Error> {
        let index = self.0.partition_point(|region| region.address <= address);
        let region = index
            .checked_sub(1)
            .and_then(|index| self.0.get(index))
            .ok_or(Error::Rejected("PCM render snapshot missing sample"))?;
        let offset = usize::try_from(address - region.address)
            .map_err(|_| Error::Rejected("PCM render snapshot offset"))?;
        let end = offset
            .checked_add(width)
            .ok_or(Error::Rejected("PCM render snapshot offset"))?;
        let bytes = region
            .bytes
            .get(offset..end)
            .ok_or(Error::Rejected("PCM render snapshot missing sample"))?;
        let mut sample = [0; 4];
        sample
            .get_mut(..width)
            .ok_or(Error::Rejected("PCM sample width"))?
            .copy_from_slice(bytes);
        Ok(sample)
    }
}
