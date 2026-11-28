//! SVC entry cases from `svc.c` that are not `kern_svc`.
//!
//! Memory and IPC calls are routed. Named gaps and unknown immediates stop, as `svc_fatal`.
//! `ExitProcess` records code 0. The host flushes saves and pipelines when it sees that stop.

use crate::entry::{Exec, Stop};
use crate::id::ThreadId;
use crate::id::{Fault, KernelError, KernelResult};
use crate::svc::{Registers, SvcHandled};

const PROGRAM_ID: u64 = 0x0400_4860_24de_c000;
const SYSTEM_RESOURCE_BUDGET: u64 = 32 << 20;

impl crate::Kernel {
    pub fn debug_text(&self) -> &[Vec<u8>] {
        &self.debug_text
    }

    pub fn take_debug_text(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.debug_text)
    }

    pub fn last_break(&self) -> Option<(u64, u32)> {
        self.last_break
    }

    pub(crate) fn svc_host(
        &mut self,
        _id: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        match imm {
            0x04 if self.overlaps_main(regs.x[0], regs.x[2]) => {
                regs.x[0] = u64::from(KernelResult::InvalidStateMem.code());
                Ok(Exec::Done(SvcHandled::Kernel))
            }
            0x01 | 0x02 | 0x03 | 0x04 | 0x05 | 0x06 | 0x2C | 0x2D => {
                Ok(Exec::Done(SvcHandled::Routed(crate::svc::SvcOwner::Memory)))
            }
            0x15 | 0x1F | 0x21 | 0x22 => {
                Ok(Exec::Done(SvcHandled::Routed(crate::svc::SvcOwner::Ipc)))
            }
            0x26 => self.guest_break(regs),
            0x27 => self.debug_string(regs),
            0x29 => self.get_info(regs),
            0x07 => self.exit_process(),
            _ => Err(KernelError::Fatal(Fault::Svc { imm })),
        }
    }

    fn guest_break(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        // Break's payload is diagnostic, not an obligatory guest-memory load.
        // The reference still aborts/notifies when this optional word is unreadable.
        let result = if regs.x[1] != 0 && regs.x[2] >= 4 {
            self.words.read_u32(regs.x[1]).ok()
        } else {
            None
        };
        self.last_break = Some((regs.x[0], result.unwrap_or(0)));
        if regs.x[0] & 0x8000_0000 != 0 {
            regs.x[0] = 0;
            return Ok(Exec::Done(SvcHandled::Entry));
        }
        Err(KernelError::Fatal(Fault::GuestBreak {
            reason: regs.x[0],
            info: regs.x[1],
            size: regs.x[2],
            result,
            lr: regs.x[30],
        }))
    }

    fn debug_string(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        if regs.x[1] > 65536 {
            return Err(KernelError::Fatal(Fault::Svc { imm: 0x27 }));
        }
        if regs.x[1] > 0 {
            self.debug_text
                .push(self.words.read_bytes(regs.x[0], regs.x[1] as usize)?);
        }
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Entry))
    }

    fn exit_process(&mut self) -> Result<Exec, KernelError> {
        self.stop_native_returns(0);
        Ok(Exec::Stop(Stop::Process(0)))
    }

    fn get_info(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let id = regs.x[1] as u32;
        let value = if id == 20 {
            Some(self.exception_page()?)
        } else {
            self.words.info(id)?.or_else(|| self.info_value(id))
        };
        let Some(value) = value else {
            return Err(KernelError::Fatal(Fault::Svc { imm: 0x29 }));
        };
        regs.x[0] = 0;
        regs.x[1] = value;
        Ok(Exec::Done(SvcHandled::Entry))
    }

    fn info_value(&mut self, id: u32) -> Option<u64> {
        let value = match id {
            0 => crate::id::CORE_MASK,
            1 => crate::id::PRIORITY_MASK,
            8 | 10 | 29 | 30 | 31 | 32 => 0,
            11 => self.entropy_word(),
            16 => SYSTEM_RESOURCE_BUDGET,
            18 => PROGRAM_ID,
            23 => 1,
            28 => 0,
            33 => 0x1000,
            _ => return None,
        };
        Some(value)
    }

    fn entropy_word(&mut self) -> u64 {
        self.entropy = self.entropy.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.entropy;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn exception_page(&mut self) -> Result<u64, KernelError> {
        if let Some(page) = self.exception_page {
            return Ok(page);
        }
        let page = self.kalloc(0x1000, 0x1000)?;
        self.exception_page = Some(page);
        Ok(page)
    }
}
