//! Explicit offline policy, matching the reference's NIFM API surface.
use super::{memory as mem, run, run_with_cpu, state};

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| {
        eprintln!("nifm: offline runtime; network requests cannot connect");
        Ok(ipc::system::Nifm::install().initialize().0.into())
    });
}
pub(super) extern "C" fn unavailable(cpu: *mut cpu::Cpu) {
    run(cpu, false, |_| Ok(ipc::system::Nifm::install().offline()));
}
pub(super) extern "C" fn proxy(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        let mut bytes = [0; ipc::system::PROXY_BYTES];
        let has_out = a[0] != 0;
        let result =
            state(|_| ipc::system::Nifm::install().proxy_setting(has_out.then_some(&mut bytes)))?;
        mem::write(cpu, a[0], &bytes)?;
        Ok(result.0.into())
    });
}
