//! The three callbacks `nn::init::Start` receives.
//!
//! The first records that the modules are linked. The second runs `DT_INIT`.
//! The third means the guest asked to exit.

use crate::active;
use crate::ctors;
use crate::fault::BootFault;

pub(crate) extern "C" fn loader_ready(_cpu: *mut cpu::Cpu) {}

pub(crate) extern "C" fn module_inits(cpu: *mut cpu::Cpu) {
    if !cpu.is_null() {
        ctors::run(cpu);
    }
}

pub(crate) extern "C" fn module_finis(_cpu: *mut cpu::Cpu) {
    active::with_rest(|rest| {
        if rest.error.is_none() {
            rest.error = Some(BootFault::Finalizers);
        }
    });
}
