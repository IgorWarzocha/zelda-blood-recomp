//! Call-site evidence for the selected actor, without observing GPU-owned bytes.
use std::fmt::Arguments;

use cpu::Cpu;
use memory::{ADDRESS_LIMIT, GuestAddr};

use crate::active;

pub(crate) fn guest_call(cpu: &Cpu, pc: u64, edge: &'static str, detail: Arguments<'_>) {
    let guest = active::with_rest(|rest| rest.thread.raw());
    if !platform::frame_trace::selected_guest_active(guest) {
        return;
    }
    let mut frames = [(0, 0); 8];
    let count = active::with_rest(|rest| {
        let space = rest.space.try_lock().ok()?;
        space.diagnostic_cpu_read(|loan| {
            let mut fp = cpu.x[29];
            let stack_end = cpu.sp.saturating_add(64 * 1024).min(ADDRESS_LIMIT);
            let mut count = 0;
            for frame in &mut frames {
                if fp < cpu.sp
                    || fp & 15 != 0
                    || fp.checked_add(16).is_none_or(|end| end > stack_end)
                {
                    break;
                }
                let mut bytes = [0; 16];
                if loan.read(GuestAddr::new(fp), &mut bytes).is_none() {
                    break;
                }
                let next = u64::from_le_bytes(bytes[..8].try_into().unwrap());
                let lr = u64::from_le_bytes(bytes[8..].try_into().unwrap());
                *frame = (fp, lr);
                count += 1;
                if next <= fp {
                    break;
                }
                fp = next;
            }
            count
        })
    });
    platform::frame_trace::guest_event(
        edge,
        guest,
        format_args!(
            "{detail} pc={pc} lr={} saved_regs={:?} frame_links={:?}",
            cpu.x[30],
            &cpu.x[19..29],
            count.map(|n| &frames[..n]),
        ),
    );
}
