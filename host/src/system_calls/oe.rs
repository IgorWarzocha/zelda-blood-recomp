//! Host application environment, not fabricated remote service replies.

use super::{memory as mem, run, run_with_cpu, state};
use ipc::system::{Oe, desired_language};

macro_rules! query {
    ($name:ident, $body:expr) => {
        pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
            run(cpu, false, |_| state($body));
        }
    };
}
query!(operation_mode, |s| Ok(s.oe()?.operation_mode()));
query!(performance_mode, |s| Ok(s.oe()?.performance_mode()));
query!(focus, |s| Ok(s.oe()?.focus_state() as u64));
query!(active_time, |s| Ok(s.started.elapsed().as_nanos() as u64));
query!(graphics_scale, |_| Ok(Oe::graphics_scale()));
query!(previous_program, |_| Ok(
    ipc::system::previous_program_index() as u64
));
query!(aruid, |_| Ok(ipc::system::applet_resource_user_id()));

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, true, |_| {
        state(|s| {
            s.oe()?;
            Ok(())
        })?;
        eprintln!("oe: application environment: a local host process");
        Ok(0)
    });
}

pub(super) extern "C" fn language(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| {
        let code = std::env::var("TOTK_LANG").ok();
        let locale = std::env::var("TOTK_LOCALE").ok();
        let host = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
            .unwrap_or_else(|| "en-US".into());
        let host = host.split(['.', '@']).next().unwrap_or(&host);
        state(|_| desired_language(code.as_deref(), locale.as_deref(), host))
    });
}

pub(super) extern "C" fn display_version(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        let configured = std::env::var("TOTK_DISPLAY_VERSION").ok();
        let bytes = state(|_| Oe::display_version(a[0] != 0, configured.as_deref()))?;
        mem::write(cpu, a[0], &bytes)?;
        Ok(0)
    });
}

pub(super) extern "C" fn performance_config(cpu: *mut cpu::Cpu) {
    run(cpu, true, |a| {
        state(|_| Oe::set_performance_configuration(a[0] as i32))?;
        eprintln!(
            "oe: performance mode {} configuration {:#x}: the host OS schedules the CPU",
            a[0] as i32, a[1] as u32
        );
        Ok(0)
    });
}
pub(super) extern "C" fn cpu_boost(cpu: *mut cpu::Cpu) {
    run(cpu, true, |a| {
        state(|_| Oe::set_cpu_boost(a[0] as i32))?;
        Ok(0)
    });
}
pub(super) extern "C" fn focus_mode(cpu: *mut cpu::Cpu) {
    run(cpu, true, |a| {
        state(|s| s.oe()?.set_focus_handling(a[0] as i32))?;
        Ok(0)
    });
}

macro_rules! notification {
    ($name:ident, $index:expr) => {
        pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
            run(cpu, true, |a| {
                state(|s| {
                    s.notification_enabled[$index] = a[0] as u8 != 0;
                    Ok(())
                })?;
                Ok(0)
            });
        }
    };
}
notification!(resume_enabled, 0);
notification!(operation_enabled, 1);
notification!(performance_enabled, 2);
notification!(graphics_enabled, 3);

pub(super) extern "C" fn launch_parameter(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        // Direct host launch has no system-applet launch parameter.
        if a[0] != 0 {
            mem::write(cpu, a[0], &0u64.to_le_bytes())?;
        }
        Ok(0)
    });
}
pub(super) extern "C" fn try_pop(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[0] != 0 {
            mem::writable(a[0], 4)?;
        }
        let message = state(|s| Ok(s.notifications.try_pop()))?;
        if let Some(message) = message {
            if a[0] != 0 {
                mem::write(cpu, a[0], &message.to_le_bytes())?;
            }
            Ok(1)
        } else {
            Ok(0)
        }
    });
}

pub(super) extern "C" fn pop(cpu: *mut cpu::Cpu) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: callback exclusively owns the live continuation's CPU.
    let cpu = unsafe { &mut *cpu };
    if crate::active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    // Pop returns the message in x0, not through a guest output pointer.
    // Drop the State mutex before parking or progressing other guest threads.
    let outcome = (|| {
        let queue = state(|s| Ok(s.notifications.clone()))?;
        let workers = crate::active::with_rest(|rest| rest.workers.clone());
        workers.wait_host_external(cpu, queue.progress(), None, || Ok(queue.try_pop()))
    })();
    match outcome {
        Ok(message) => cpu.x[0] = u64::from(message),
        Err(error) => crate::active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        }),
    }
}
pub(super) extern "C" fn get_balance(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, true, |cpu, a| {
        for addr in [a[0], a[1]] {
            if addr != 0 {
                mem::writable(addr, 4)?;
            }
        }
        let balance = state(|s| Ok(s.oe()?.balance()))?;
        for (addr, value) in [a[0], a[1]].into_iter().zip(balance) {
            if addr != 0 {
                mem::write(cpu, addr, &value.to_le_bytes())?;
            }
        }
        Ok(0)
    });
}
pub(super) extern "C" fn set_balance(cpu: *mut cpu::Cpu) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: copy the two AAPCS64 s-register arguments before run borrows CPU.
    let (left, right) = unsafe {
        (
            f32::from_bits((*cpu).v[0] as u32),
            f32::from_bits((*cpu).v[1] as u32),
        )
    };
    run(cpu, true, |_| {
        state(|s| s.oe()?.set_balance(left, right))?;
        Ok(0)
    });
}
pub(super) extern "C" fn finish_logo(cpu: *mut cpu::Cpu) {
    run(cpu, true, |_| {
        eprintln!("oe: the game finished its startup logo");
        Ok(0)
    });
}
pub(super) extern "C" fn inactivity_extended(cpu: *mut cpu::Cpu) {
    // Host application lifetime is not governed by console inactivity timers.
    run(cpu, true, |_| Ok(0));
}
