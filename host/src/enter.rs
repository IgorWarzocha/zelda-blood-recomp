//! Call `nn::init::Start` on the scheduled main thread.
//!
//! Start receives the main-thread handle, a null argument region, and the three
//! rtld callbacks. Its second callback runs `DT_INIT`. Start then calls
//! `nnMain`. A return from Start is the guest leaving main.

use std::collections::HashMap;

use guest_fn::{HostCall, rt_call};
use host_cb::HostRegistry;

use crate::active::{self, Boot, Rest};
use crate::callbacks;
use crate::dispatch;
use crate::fault::BootFault;
use crate::map::SharedSpace;
use crate::plan::Plan;
use crate::schedule::Scheduled;

/// What the call did before Start returned or entry stopped.
pub struct Outcome {
    pub inits_done: bool,
    pub nnmain_entered: bool,
    pub fault: BootFault,
}

/// Register the rtld callbacks, seal the host table, and call Start.
///
/// `bodies` supplies native `GuestFn` values for guest addresses. The prepared
/// game has none until a lifted function table is linked. A missing body stops
/// the call and names the address.
pub fn enter(
    space: &SharedSpace,
    scheduled: &mut Scheduled,
    plan: Plan,
    bodies: &[(u64, cpu::GuestFn)],
) -> Result<Outcome, BootFault> {
    let bodies = body_map(bodies)?;
    {
        let memory = space.lock().map_err(|_| BootFault::MemoryLock)?;
        let layout = memory
            .layout()
            .map_err(|detail| BootFault::Memory { detail })?;
        scheduled.kernel.set_layout(kernel::LayoutInfo {
            alias_base: layout.alias.base.get(),
            alias_size: layout.alias.size,
            heap_base: layout.heap.base.get(),
            heap_size: layout.heap.size,
            pool: layout.pool,
            used: 0,
            aslr_base: layout.aslr.base.get(),
            aslr_size: layout.aslr.size,
            stack_base: layout.stack.base.get(),
            stack_size: layout.stack.size,
            system_used: 0,
        });
    }
    let mut boot = Boot {
        registry: HostRegistry::new(),
        rest: Rest {
            space: space.clone(),
            kernel: &mut scheduled.kernel,
            thread: scheduled.main,
            bodies,
            modules: plan.modules,
            start: plan.start,
            nnmain: plan.nnmain,
            error: None,
            inits_done: false,
            nnmain_entered: false,
            runner: crate::guest_run::State::default(),
            ipc: Some(ipc::SessionStore::new()),
        },
    };
    let (ready, inits, finis) = register(&boot.registry)?;
    let call = HostCall::new(
        boot.rest.start,
        &[u64::from(scheduled.handle), 0, ready, inits, finis],
    )
    .map_err(|_| BootFault::Arguments)?;
    let _guard = active::install(&mut boot);
    rt_call(&mut scheduled.cpu, call, dispatch::dispatch);
    Ok(Outcome {
        inits_done: boot.rest.inits_done,
        nnmain_entered: boot.rest.nnmain_entered,
        fault: boot.rest.error.unwrap_or(BootFault::StartReturned),
    })
}

fn register(registry: &HostRegistry) -> Result<(u64, u64, u64), BootFault> {
    let ready = registry
        .register("<rtld loader_ready>", callbacks::loader_ready)
        .map_err(BootFault::Host)?;
    let inits = registry
        .register("<rtld module_inits>", callbacks::module_inits)
        .map_err(BootFault::Host)?;
    let finis = registry
        .register("<rtld module_finis>", callbacks::module_finis)
        .map_err(BootFault::Host)?;
    registry.seal().map_err(BootFault::Host)?;
    Ok((ready.get().get(), inits.get().get(), finis.get().get()))
}

fn body_map(bodies: &[(u64, cpu::GuestFn)]) -> Result<HashMap<u64, cpu::GuestFn>, BootFault> {
    let mut map = HashMap::with_capacity(bodies.len());
    for (addr, function) in bodies {
        if map.insert(*addr, *function).is_some() {
            return Err(BootFault::DuplicateBody { addr: *addr });
        }
    }
    Ok(map)
}
