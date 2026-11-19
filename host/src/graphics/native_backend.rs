//! Host SDK entry for the native NVN device. This route cannot admit legacy commands.
mod abi;

use super::{fault, read, state, write};
use crate::{active, fault::BootFault};

#[derive(Clone, Copy)]
pub(crate) enum Selection {
    Native,
    Legacy,
}

impl Selection {
    pub(crate) fn configured() -> Result<Self, BootFault> {
        match std::env::var("ZELDA_NVN_BACKEND") {
            Ok(name) if name == "nvn" => Ok(Self::Native),
            Ok(name) if name == "nvn-old" => Ok(Self::Legacy),
            Err(std::env::VarError::NotPresent) => Ok(Self::Legacy),
            _ => Err(BootFault::Graphics {
                detail: "ZELDA_NVN_BACKEND must be nvn or nvn-old".into(),
            }),
        }
    }
}

pub(crate) struct GuestDevice {
    pub(crate) device: nvn::Device,
}

impl GuestDevice {
    pub(super) fn open() -> Result<Self, BootFault> {
        let device = nvn::Device::open().map_err(fault)?;
        eprintln!(
            "graphics: guest NVN backend = nvn; GPU = {}; no legacy renderer",
            device.name(),
        );
        Ok(Self { device })
    }

    fn dispatch(&mut self, _name: &str, _call: &mut Call<'_>) -> Result<(), BootFault> {
        Err(BootFault::Graphics {
            detail: "unsupported native NVN operation".into(),
        })
    }
}

pub(crate) struct Call<'a> {
    pub(crate) cpu: &'a mut cpu::Cpu,
    deferred: Option<Deferred>,
    can_retry: bool,
}

enum Deferred {
    Callback {
        address: u64,
        args: Vec<u64>,
        retry: bool,
    },
    Host(Box<dyn FnOnce() -> Result<Option<u64>, BootFault>>),
}

impl Call<'_> {
    pub(crate) fn read(&self, address: u64, size: usize) -> Result<Vec<u8>, BootFault> {
        read(address, size)
    }

    pub(crate) fn write(&self, address: u64, bytes: &[u8]) -> Result<(), BootFault> {
        write(address, bytes)
    }

    pub(crate) fn atomic_load_u32(&self, address: u64) -> Result<u32, BootFault> {
        with_memory(|space| space.atomic_load_u32(memory::GuestAddr::new(address)))
    }

    pub(crate) fn atomic_store_u32(&self, address: u64, value: u32) -> Result<(), BootFault> {
        with_memory(|space| space.atomic_store_u32(memory::GuestAddr::new(address), value))
    }

    pub(crate) fn atomic_add_u32(&self, address: u64, value: u32) -> Result<u32, BootFault> {
        with_memory(|space| space.atomic_add_u32(memory::GuestAddr::new(address), value))
    }

    pub(crate) fn defer_callback(&mut self, address: u64, args: Vec<u64>) -> Result<(), BootFault> {
        self.defer(Deferred::Callback {
            address,
            args,
            retry: false,
        })
    }

    pub(crate) fn defer_retry(&mut self, address: u64, args: Vec<u64>) -> Result<(), BootFault> {
        if !self.can_retry {
            return Err(fault("guest callback did not satisfy NVN retry"));
        }
        self.defer(Deferred::Callback {
            address,
            args,
            retry: true,
        })
    }

    /// Execute a loan or producer-specific wait without a guest core or SDK lock.
    /// A returned scalar is committed to x0 after the wait completes.
    pub(crate) fn defer_host(
        &mut self,
        body: impl FnOnce() -> Result<Option<u64>, BootFault> + 'static,
    ) -> Result<(), BootFault> {
        self.defer(Deferred::Host(Box::new(body)))
    }

    fn defer(&mut self, op: Deferred) -> Result<(), BootFault> {
        if self.deferred.is_some() {
            return Err(fault("multiple native NVN continuations"));
        }
        self.deferred = Some(op);
        Ok(())
    }
}

fn with_memory<T>(
    body: impl FnOnce(&mut memory::AddressSpace) -> Result<T, memory::Error>,
) -> Result<T, BootFault> {
    active::with_space(body).map_err(|detail| BootFault::Memory { detail })
}

pub(super) fn invoke(name: &str, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let args: [u64; 8] = cpu.x[..8].try_into().unwrap();
    let lr = cpu.x[30];
    invoke_checked(name, cpu).map_err(|error| BootFault::Graphics {
        detail: format!("nvn::{name}, lr={lr:#x}, x0..x7={args:#x?}: {error}"),
    })
}

fn invoke_checked(name: &str, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let mut call = Call {
        cpu,
        deferred: None,
        can_retry: true,
    };
    if abi::invoke(name, &mut call)? {
        return Ok(());
    }
    let mut retry = false;
    loop {
        let deferred = state(cpu, |state, cpu| {
            let mut call = Call {
                cpu,
                deferred: None,
                can_retry: !retry,
            };
            state.native()?.dispatch(name, &mut call)?;
            Ok(call.deferred)
        })?;
        match deferred {
            None => return Ok(()),
            Some(Deferred::Callback {
                address,
                args,
                retry: again,
            }) => {
                let (x, v) = (cpu.x, cpu.v);
                crate::enter::call_guest(cpu, address, &args)?;
                // NVN's callback calling convention is not the outer SDK call's.
                cpu.x = x;
                cpu.v = v;
                if !again {
                    return Ok(());
                }
                retry = true;
            }
            Some(Deferred::Host(body)) => {
                let workers = active::with_rest(|rest| rest.workers.clone());
                if let Some(result) = workers.wait_host_once(cpu, body)? {
                    cpu.x[0] = result;
                }
                return Ok(());
            }
        }
    }
}
