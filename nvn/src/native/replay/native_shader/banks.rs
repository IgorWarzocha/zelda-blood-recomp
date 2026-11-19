//! One stage attempt's CPU-owned bank bytes, never queued guest memory.
use super::super::image_receipt::Reason;
use super::*;

/// Original owners of the CPU banks read by the handle-selection pass.
#[derive(Clone, Default)]
pub(super) struct ImageBanks {
    pub(super) driver: Option<Arc<[u8]>>,
    pub(super) textures: Option<Arc<[u8]>>,
    pub(super) roots: Option<Arc<[u8]>>,
}

pub(super) struct Banks {
    info: n::ProgramInfo,
    cpu: ImageBanks,
    pub(super) handle_inputs: Option<Arc<images::HandleInputs>>,
    pub(super) handle_recovery: Reason,
}

impl Banks {
    pub(super) fn image_inputs(&self) -> ImageBanks {
        self.cpu.clone()
    }

    pub(super) fn image_inputs_match(&self, executor: &Executor, original: &ImageBanks) -> bool {
        executor
            .active
            .native_bank_bytes
            .image_inputs_match(executor, self.info, &self.cpu, original)
    }

    pub(super) fn pin_image_inputs(&mut self, original: &ImageBanks) {
        if self.cpu.driver.is_none() {
            self.cpu.driver.clone_from(&original.driver);
        }
        if self.cpu.textures.is_none() {
            self.cpu.textures.clone_from(&original.textures);
        }
        if self.cpu.roots.is_none() {
            self.cpu.roots.clone_from(&original.roots);
        }
    }

    pub(super) fn new(info: n::ProgramInfo) -> Self {
        Self {
            info,
            cpu: ImageBanks::default(),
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
                if self.cpu.driver.is_none() {
                    self.cpu.driver = Some(
                        executor
                            .active
                            .native_bank_bytes
                            .driver(executor, self.info, None)?,
                    );
                }
                Ok(self.cpu.driver.as_deref().unwrap())
            }
            2 if self.info.stage != n::Stage::Compute => {
                Ok(self.cpu.textures.get_or_insert_with(|| {
                    executor.active.native_bank_bytes.textures(executor, stage)
                }))
            }
            17 if self.info.stage != n::Stage::Geometry => Ok(self
                .cpu
                .roots
                .get_or_insert_with(|| executor.active.native_bank_bytes.roots(executor, stage))),
            _ => Err(Error::Argument),
        }
    }

    pub(super) fn driver(
        &mut self,
        executor: &Executor,
        groups: Option<[u32; 3]>,
    ) -> Result<&[u8], Error> {
        if groups.is_some() {
            self.cpu.driver = Some(
                executor
                    .active
                    .native_bank_bytes
                    .driver(executor, self.info, groups)?,
            );
        } else {
            self.data(executor, 0)?;
        }
        Ok(self.cpu.driver.as_deref().unwrap())
    }

    pub(super) fn owner(&self, bank: usize) -> Result<Arc<[u8]>, Error> {
        match bank {
            0 => self.cpu.driver.as_ref(),
            2 => self.cpu.textures.as_ref(),
            17 => self.cpu.roots.as_ref(),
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
