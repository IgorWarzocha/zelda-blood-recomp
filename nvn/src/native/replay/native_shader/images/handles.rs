//! Resolve handles from immutable source/queue values, never later CPU arenas.
use super::*;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) enum Word {
    Known(u32),
    Unavailable,
    Opaque,
}

fn immediate(info: n::ProgramInfo, bank: u8, byte: u32) -> bool {
    bank == 1
        || (bank == 0 && info.stage == n::Stage::Compute && byte >= 16)
        || (bank == 2 && info.stage != n::Stage::Compute)
        || (bank == 17 && info.stage != n::Stage::Geometry)
}

impl Executor {
    pub(in crate::native::replay) fn known_native_image_handles(
        &self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
    ) -> Result<Vec<Option<u32>>, Error> {
        Ok(self
            .native_image_handle_words(runtime, source, analysis)?
            .into_iter()
            .map(|word| match word {
                Word::Known(handle) => Some(handle),
                Word::Unavailable | Word::Opaque => None,
            })
            .collect())
    }

    pub(super) fn native_image_handle_words(
        &self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
    ) -> Result<Vec<Word>, Error> {
        let mut resolved: Vec<(n::ImageHandle, Word)> = Vec::new();
        let mut words = Vec::with_capacity(analysis.images.len());
        for usage in &analysis.images {
            let word = if let Some((_, word)) =
                resolved.iter().find(|(handle, _)| *handle == usage.handle)
            {
                *word
            } else {
                let word = self.native_image_handle_word(
                    runtime,
                    source,
                    analysis.program,
                    usage.handle,
                    usage.instruction,
                )?;
                resolved.push((usage.handle, word));
                word
            };
            words.push(word);
        }
        Ok(words)
    }

    pub(super) fn native_image_handle_word(
        &self,
        runtime: &Runtime,
        source: &n::Source,
        info: n::ProgramInfo,
        handle: n::ImageHandle,
        instruction: u32,
    ) -> Result<Word, Error> {
        let n::ImageHandle::Constant { bank, byte } = handle else {
            return Ok(Word::Opaque);
        };
        if immediate(info, bank, byte) {
            return self
                .native_constant_word(source, info, bank, byte)
                .map(Word::Known);
        }
        if !(3..=17).contains(&bank) {
            return Ok(Word::Opaque);
        }
        let range = self.ubos[info.stage.nvn_index()][usize::from(bank) - 3];
        if range.address == 0
            || u64::from(byte)
                .checked_add(4)
                .is_none_or(|end| end > range.size)
        {
            return Ok(Word::Unavailable);
        }
        let range = Range {
            address: range
                .address
                .checked_add(u64::from(byte))
                .ok_or(Error::Argument)?,
            size: 4,
        };
        match self.queued_cpu_bytes::<4>(runtime, range) {
            Ok(Some(bytes)) => Ok(Word::Known(u32::from_le_bytes(bytes))),
            Ok(None) => {
                diagnostics::opaque_uniform(
                    runtime,
                    source.identity(),
                    instruction,
                    bank,
                    byte,
                    range,
                );
                Ok(Word::Opaque)
            }
            Err(error) if unavailable_memory(&error) => Ok(Word::Unavailable),
            Err(error) => Err(error),
        }
    }

    fn native_constant_word(
        &self,
        source: &n::Source,
        info: n::ProgramInfo,
        bank: u8,
        byte: u32,
    ) -> Result<u32, Error> {
        let stage = info.stage.nvn_index();
        let at = byte as usize;
        if bank == 1 {
            let offset = info.constants_offset as usize;
            let end = offset
                .checked_add(info.constants_bytes as usize)
                .ok_or(Error::Argument)?;
            let at = offset.checked_add(at).ok_or(Error::Argument)?;
            let data = source
                .code()
                .get(..end)
                .and_then(|data| data.get(at..at + 4))
                .ok_or(Error::Argument)?;
            return Ok(u32::from_le_bytes(data.try_into().unwrap()));
        }
        let data = match bank {
            0 => self.native_driver(info)?,
            2 if info.stage != n::Stage::Compute => self.native_texture_bank(stage),
            17 if stage != 2 => bytes(self.roots[stage][0]),
            _ => {
                return Err(Error::Unsupported(format!(
                    "native image handle bank {bank}"
                )));
            }
        };
        Ok(u32::from_le_bytes(
            data.get(at..at + 4)
                .ok_or(Error::Argument)?
                .try_into()
                .unwrap(),
        ))
    }
}
