//! Immediate CPU operands are admitted before the kernel takes its owner.
//!
//! This does not retain a memory-validity proof or shadow synchronization words.
//! The kernel still performs every read, atomic operation, and original error.
//! Retained waiter/scheduler words keep their existing ownership mechanism; an
//! earlier CPU admission does not cover a later GPU write to those words.

use crate::fault::BootFault;
use crate::graphics::native_backend::{admit_cpu_ranges, admit_cpu_write_ranges};

pub(super) fn prepare(cpu: &mut cpu::Cpu, imm: u32) -> Result<(), BootFault> {
    let (x0, x1, x2) = (cpu.x[0], cpu.x[1], cpu.x[2]);
    match imm {
        0x18 => {
            let count = x2 as i32;
            // Invalid counts and null nonempty lists return BadState first.
            if count > 0 && count as usize <= kernel::WAIT_SYNC_MAX && x1 != 0 {
                admit_cpu_ranges(cpu, &[(x1, count as u64 * 4)])?;
            }
        }
        0x1a if x1 & 3 == 0 => admit_cpu_ranges(cpu, &[(x1, 4)])?,
        0x1b | 0x1d if x0 & 3 == 0 => {
            admit_cpu_write_ranges(cpu, &[(x0, 4)])?;
        }
        0x1c => {
            // WaitKey publishes the key before handing off the mutex. An
            // invalid first store must retain its fault before any mutex work.
            if x1 & 3 == 0 && writable(x1, 4)? {
                admit_cpu_write_ranges(cpu, &[(x1, 4)])?;
                if x0 & 3 == 0 {
                    admit_cpu_write_ranges(cpu, &[(x0, 4)])?;
                }
            }
        }
        0x27 if x1 > 0 && x1 <= 65536 => admit_cpu_ranges(cpu, &[(x0, x1)])?,
        0x34 => {
            let kind = x1 as i32;
            let bytes = if kind == 3 { 8 } else { 4 };
            // Alignment and enum validation precede the original memory read.
            if (0..=3).contains(&kind) && x0 & (bytes - 1) == 0 {
                admit_cpu_ranges(cpu, &[(x0, bytes)])?;
            }
        }
        0x35 if matches!(x1 as i32, 1 | 2) && x0 & 3 == 0 => {
            // Wake-only signalling does not access the address at all.
            admit_cpu_write_ranges(cpu, &[(x0, 4)])?;
        }
        // Break's optional diagnostic word remains best effort. In particular,
        // a failed diagnostic read must not replace the requested guest break.
        _ => {}
    }
    Ok(())
}

fn writable(address: u64, bytes: u64) -> Result<bool, BootFault> {
    crate::active::with_space(|space| Ok(space.writable(memory::GuestAddr::new(address), bytes)))
        .map_err(|detail| BootFault::Memory { detail })
}
