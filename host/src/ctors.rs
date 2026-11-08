//! The second rtld callback: call each module's `DT_INIT`.
//!
//! The constructor flag must read 2 afterwards. That is the value `DT_INIT`
//! stores after it has walked the init array.

use guest_fn::{rt_call, HostCall};
use memory::GuestAddr;

use crate::active;
use crate::dispatch;
use crate::fault::BootFault;

const CTOR_DONE: u32 = 2;

pub(crate) fn run(cpu: *mut cpu::Cpu) {
    let stop = active::with_rest(|rest| {
        if rest.error.is_some() {
            return true;
        }
        if rest.inits_done {
            rest.error = Some(BootFault::InitsTwice);
            return true;
        }
        false
    });
    if stop {
        return;
    }
    let modules = active::with_rest(|rest| rest.modules.clone());
    for module in modules {
        let call = match HostCall::new(module.init, &[]) {
            Ok(call) => call,
            Err(_) => {
                active::with_rest(|rest| rest.error = Some(BootFault::Arguments));
                return;
            }
        };
        // SAFETY: `cpu` is the register file of the host callback, exclusive
        // until `rt_call` returns.
        unsafe { rt_call(&mut *cpu, call, dispatch::dispatch) };
        if active::with_rest(|rest| rest.error.is_some()) {
            return;
        }
        let state = match read_flag(module.ctor_flag) {
            Ok(state) => state,
            Err(detail) => {
                active::with_rest(|rest| {
                    rest.error = Some(BootFault::FlagRead {
                        module: module.name,
                        detail,
                    });
                });
                return;
            }
        };
        if state != CTOR_DONE {
            active::with_rest(|rest| {
                rest.error = Some(BootFault::CtorState {
                    module: module.name,
                    state,
                });
            });
            return;
        }
    }
    active::with_rest(|rest| rest.inits_done = true);
}

fn read_flag(addr: u64) -> Result<u32, memory::Error> {
    let mut buf = [0u8; 4];
    active::with_space(|space| space.read(GuestAddr::new(addr), &mut buf))?;
    Ok(u32::from_le_bytes(buf))
}
