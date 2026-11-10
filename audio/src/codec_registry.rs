//! Stable decoder slots are also the decoder component of guest fence tokens.

use crate::Error;
use crate::codec::{Kind, Registry, VideoDecoder};

impl Registry {
    pub fn initialize(
        &mut self,
        key: u64,
        kind: Kind,
        width: u16,
        height: u16,
    ) -> Result<(), Error> {
        if key == 0 {
            return Err(Error::InvalidArgument);
        }
        let index = self
            .decoders
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|decoder| decoder.key == key))
            .or_else(|| self.decoders.iter().position(Option::is_none))
            .ok_or(Error::Rejected("codec: more than four live video decoders"))?;
        let mut decoder = VideoDecoder::new(key, kind);
        decoder.index = index as u8;
        decoder.init(width, height)?;
        self.decoders[index] = Some(decoder);
        Ok(())
    }

    pub fn get(&self, key: u64) -> Result<&VideoDecoder, Error> {
        self.decoders
            .iter()
            .flatten()
            .find(|decoder| decoder.key == key)
            .ok_or(Error::Rejected("codec: unknown decoder"))
    }

    pub fn get_mut(&mut self, key: u64) -> Result<&mut VideoDecoder, Error> {
        self.decoders
            .iter_mut()
            .flatten()
            .find(|decoder| decoder.key == key)
            .ok_or(Error::Rejected("codec: unknown decoder"))
    }

    pub fn finalize(&mut self, key: u64) -> Result<(), Error> {
        let index = self
            .decoders
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|decoder| decoder.key == key))
            .ok_or(Error::Rejected("codec: unknown decoder"))?;
        self.decoders[index] = None;
        Ok(())
    }
}
