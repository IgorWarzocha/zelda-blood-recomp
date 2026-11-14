//! One stage attempt's CPU-owned bank bytes, never queued guest memory.
use super::*;

pub(super) struct Banks {
    info: n::ProgramInfo,
    driver: Option<Vec<u8>>,
    textures: Option<Vec<u8>>,
    roots: Option<Vec<u8>>,
}

impl Banks {
    pub(super) fn new(info: n::ProgramInfo) -> Self {
        Self {
            info,
            driver: None,
            textures: None,
            roots: None,
        }
    }

    // Executor binding state cannot advance within a draw/dispatch attempt.
    // Suspension drops this owner; the retried operation constructs fresh banks.
    pub(super) fn data(&mut self, executor: &Executor, bank: u8) -> Result<&[u8], Error> {
        let stage = self.info.stage.nvn_index();
        match bank {
            0 => {
                if self.driver.is_none() {
                    self.driver = Some(executor.native_driver(self.info)?);
                }
                Ok(self.driver.as_deref().unwrap())
            }
            2 if self.info.stage != n::Stage::Compute => Ok(self
                .textures
                .get_or_insert_with(|| executor.native_texture_bank(stage))),
            17 if self.info.stage != n::Stage::Geometry => Ok(self
                .roots
                .get_or_insert_with(|| bytes(executor.roots[stage][0]))),
            _ => Err(Error::Argument),
        }
    }

    pub(super) fn driver(
        &mut self,
        executor: &Executor,
        groups: Option<[u32; 3]>,
    ) -> Result<&[u8], Error> {
        self.data(executor, 0)?;
        if let Some(groups) = groups {
            if self.info.stage != n::Stage::Compute {
                return Err(Error::Argument);
            }
            let driver = self.driver.as_mut().unwrap();
            for (index, group) in groups.into_iter().enumerate() {
                let at = 4 + index * 4;
                driver[at..at + 4].copy_from_slice(&group.to_le_bytes());
            }
        }
        Ok(self.driver.as_deref().unwrap())
    }

    pub(super) fn word(
        &mut self,
        executor: &Executor,
        source: &n::Source,
        bank: u8,
        byte: u32,
    ) -> Result<Option<u32>, Error> {
        let at = byte as usize;
        let data = if bank == 1 {
            if byte
                .checked_add(4)
                .is_none_or(|end| end > self.info.constants_bytes)
            {
                return Ok(None);
            }
            let start = self.info.constants_offset as usize;
            let end = start
                .checked_add(self.info.constants_bytes as usize)
                .ok_or(Error::Argument)?;
            let Some(data) = source.code().get(start..end) else {
                return Ok(None);
            };
            data
        } else {
            self.data(executor, bank)?
        };
        Ok(data
            .get(at..at + 4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap())))
    }
}
