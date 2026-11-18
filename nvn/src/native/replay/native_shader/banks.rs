//! One stage attempt's CPU-owned bank bytes, never queued guest memory.
use super::*;
use super::super::image_receipt::Reason;

pub(super) struct Banks {
    info: n::ProgramInfo,
    driver: Option<Arc<[u8]>>,
    textures: Option<Arc<[u8]>>,
    roots: Option<Arc<[u8]>>,
    pub(super) handle_inputs: Option<Arc<images::HandleInputs>>,
    pub(super) handle_recovery: Reason,
}

impl Banks {
    pub(super) fn new(info: n::ProgramInfo) -> Self {
        Self {
            info,
            driver: None,
            textures: None,
            roots: None,
            handle_inputs: None,
            handle_recovery: Reason::NoProof,
        }
    }

    // The attempt pins immutable CPU bytes. A retry asks its current queue owner
    // again; guest banks, admission, fault roots and GPU arenas remain fresh.
    pub(super) fn data(&mut self, executor: &Executor, bank: u8) -> Result<&[u8], Error> {
        let stage = self.info.stage.nvn_index();
        match bank {
            0 => {
                if self.driver.is_none() {
                    self.driver = Some(
                        executor
                            .native_bank_bytes
                            .driver(executor, self.info, None)?,
                    );
                }
                Ok(self.driver.as_deref().unwrap())
            }
            2 if self.info.stage != n::Stage::Compute => Ok(self
                .textures
                .get_or_insert_with(|| executor.native_bank_bytes.textures(executor, stage))),
            17 if self.info.stage != n::Stage::Geometry => Ok(self
                .roots
                .get_or_insert_with(|| executor.native_bank_bytes.roots(executor, stage))),
            _ => Err(Error::Argument),
        }
    }

    pub(super) fn driver(
        &mut self,
        executor: &Executor,
        groups: Option<[u32; 3]>,
    ) -> Result<&[u8], Error> {
        if groups.is_some() {
            self.driver = Some(
                executor
                    .native_bank_bytes
                    .driver(executor, self.info, groups)?,
            );
        } else {
            self.data(executor, 0)?;
        }
        Ok(self.driver.as_deref().unwrap())
    }

    pub(super) fn owner(&self, bank: usize) -> Result<Arc<[u8]>, Error> {
        match bank {
            0 => self.driver.as_ref(),
            2 => self.textures.as_ref(),
            17 => self.roots.as_ref(),
            _ => None,
        }
        .cloned()
        .ok_or(Error::Argument)
    }

    pub(super) fn driver_owner(&self) -> Result<Arc<[u8]>, Error> {
        self.owner(0)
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
