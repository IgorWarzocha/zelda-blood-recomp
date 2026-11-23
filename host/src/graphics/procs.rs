//! Known NVN procedures use stable native host callback identities.
#![allow(non_snake_case)]

// Annotate only the CPU event release callback, before operand/owner admission.
macro_rules! trace_entry {
    (nvnEventSignal, $cpu:ident) => {{
        let guest = crate::active::with_rest(|rest| rest.thread.raw());
        if platform::frame_trace::selected_guest_active(guest) {
            platform::frame_trace::guest_event(
                "nvn_event_signal_entry",
                guest,
                format_args!(
                    "object={} mode={} value={} pc={} lr={} cpu_ns={:?}",
                    $cpu.x[0],
                    $cpu.x[1],
                    $cpu.x[2] as u32,
                    $cpu.pc,
                    $cpu.x[30],
                    platform::frame_trace::thread_cpu_ns(),
                ),
            );
        }
    }};
    ($other:ident, $cpu:ident) => {};
}

macro_rules! procedures {
    ($($name:ident),* $(,)?) => {
            use crate::graphics::{native_backend, run};
            $(extern "C" fn $name(cpu: *mut cpu::Cpu) {
                const OWNER: native_backend::Owner = native_backend::owner(stringify!($name));
                run(cpu, |cpu| {
                    trace_entry!($name, cpu);
                    native_backend::invoke(OWNER, stringify!($name), cpu)
                });
            })*
            pub(crate) const PROCEDURES: &[(&str, cpu::GuestFn)] = &[$((stringify!($name), $name)),*];
    };
}

mod group00;
mod group01;
mod group02;
mod group03;
mod group04;
mod group05;
mod group06;
mod group07;
mod group08;

macro_rules! catalogues {
    ($($group:ident),+) => {
        pub(super) const GROUPS: &[&[(&str, cpu::GuestFn)]] = &[$($group::PROCEDURES),+];
    }
}
catalogues!(
    group00, group01, group02, group03, group04, group05, group06, group07, group08
);
