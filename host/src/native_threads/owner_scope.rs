//! Host owner loans may nest, but only their outer boundary can reclaim a core.
use std::cell::Cell;
use std::marker::PhantomData;

use kernel::ThreadId;

use crate::{active, fault::BootFault};

#[derive(Clone, Copy)]
struct ReturnCore {
    thread: ThreadId,
    pc: u64,
}

impl ReturnCore {
    fn restore(self) -> Result<(), BootFault> {
        active::with_kernel(|kernel| {
            kernel
                .core_back(self.thread)
                .map_err(|detail| BootFault::Kernel {
                    pc: self.pc,
                    detail,
                })
        })
    }
}

#[derive(Clone, Copy)]
struct Owners {
    depth: usize,
    pending: Option<ReturnCore>,
}

thread_local! {
    static OWNERS: Cell<Owners> = const { Cell::new(Owners { depth: 0, pending: None }) };
}

/// Complete the host-only admission and drop every owner loan before restoring
/// guest execution. Guest callbacks and deferred producer waits run afterward.
/// Uncontended admission keeps its original core without a kernel operation.
pub(crate) fn with_host_owners<T>(
    cpu: &mut cpu::Cpu,
    body: impl FnOnce(&mut cpu::Cpu) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let scope = Scope::enter();
    let result = body(cpu);
    let restored = scope.finish();
    // Preserve the original operation's fault, even if restoration also fails.
    let value = result?;
    if restored? {
        let workers = active::with_rest(|rest| rest.workers.clone());
        workers.checkpoint(cpu)?;
    }
    Ok(value)
}

struct Scope {
    active: bool,
    // The loan and its active guest continuation stay on this OS thread.
    _thread: PhantomData<*mut ()>,
}

impl Scope {
    fn enter() -> Self {
        OWNERS.with(|slot| {
            let mut state = slot.get();
            state.depth = state
                .depth
                .checked_add(1)
                .expect("host owner depth exhausted");
            slot.set(state);
        });
        Self {
            active: true,
            _thread: PhantomData,
        }
    }

    fn finish(mut self) -> Result<bool, BootFault> {
        self.leave()
    }

    fn leave(&mut self) -> Result<bool, BootFault> {
        self.active = false;
        let pending = OWNERS.with(|slot| {
            let mut state = slot.get();
            state.depth -= 1;
            let pending = if state.depth == 0 {
                state.pending.take()
            } else {
                None
            };
            slot.set(state);
            pending
        });
        match pending {
            Some(core) => core.restore().map(|()| true),
            None => Ok(false),
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if self.active {
            // All lexical guards have already unwound. Restore the scheduler
            // state, but never wait for guest execution during unwinding.
            preserve_restore_error(self.leave());
        }
    }
}

/// Own exactly the core release performed by this wait. An enclosing host-owner
/// scope takes that obligation immediately, so a panic cannot strand it.
pub(super) struct Away {
    core: Option<ReturnCore>,
    _thread: PhantomData<*mut ()>,
}

impl Away {
    pub(super) fn begin(pc: u64) -> Result<Self, BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let mut away = Self {
            core: None,
            _thread: PhantomData,
        };
        active::with_kernel(|kernel| {
            if kernel
                .core_away(thread)
                .map_err(|detail| BootFault::Kernel { pc, detail })?
            {
                away.core = Some(ReturnCore { thread, pc });
                OWNERS.with(|slot| {
                    let mut state = slot.get();
                    if state.depth != 0 {
                        assert!(
                            state.pending.is_none(),
                            "host owner already owns a released core"
                        );
                        state.pending = away.core.take();
                        slot.set(state);
                    }
                });
            }
            Ok(())
        })?;
        Ok(away)
    }

    pub(super) fn finish(mut self) -> Result<bool, BootFault> {
        match self.core.take() {
            Some(core) => core.restore().map(|()| true),
            None => Ok(false),
        }
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        if let Some(core) = self.core.take() {
            preserve_restore_error(core.restore());
        }
    }
}

fn preserve_restore_error<T>(result: Result<T, BootFault>) {
    if let Err(error) = result {
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        });
    }
}
