//! Host-owned application services; no Horizon service is fabricated.

use super::{run, state};

pub(super) extern "C" fn addon_initialize(cpu: *mut cpu::Cpu) {
    run(cpu, true, |_| {
        eprintln!("aoc: no add-on content configured");
        Ok(0)
    });
}

pub(super) extern "C" fn addon_count(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| Ok(ipc::system::addon_count()));
}

pub(super) extern "C" fn addon_list(cpu: *mut cpu::Cpu) {
    run(cpu, false, |a| {
        state(|_| ipc::system::list_addon(a[1] as i32, a[2] as i32))
    });
}

pub(super) extern "C" fn report_save(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| {
        state(|s| {
            s.reports = s.reports.saturating_add(1);
            if s.reports % 100 == 1 {
                eprintln!(
                    "prepo: play report kept local (not sent), {} so far",
                    s.reports
                );
            }
            Ok(u64::from(ipc::system::prepo_save().0))
        })
    });
}

pub(super) extern "C" fn report_no_transmission(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| {
        Ok(u64::from(ipc::system::prepo_transmit().0))
    });
}

pub(super) extern "C" fn show_error(cpu: *mut cpu::Cpu) {
    run(cpu, true, |a| {
        let result = a[0] as u32;
        eprintln!(
            "err: game error dialog {:04}-{:04} (result {result:#x})",
            2000 + (result & 0x1ff),
            (result >> 9) & 0x1fff
        );
        Ok(0)
    });
}

macro_rules! local_init {
    ($name:ident, $message:literal) => {
        pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
            run(cpu, true, |_| {
                eprintln!($message);
                Ok(0)
            });
        }
    };
}
local_init!(diag_startup, "diag: host diagnostics");
local_init!(error_context, "err: error contexts stay local");
local_init!(parental_initialize, "pctl: no parental controls");
local_init!(
    abort_observer,
    "diag: the host crash reporter observes aborts"
);

pub(super) extern "C" fn album_orientation(cpu: *mut cpu::Cpu) {
    // There is no host console capture album.
    run(cpu, true, |_| Ok(0));
}

pub(super) extern "C" fn exit_section(cpu: *mut cpu::Cpu) {
    // No host system applet produces an exit request.
    run(cpu, true, |_| Ok(0));
}
