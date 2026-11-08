//! Bind each catalog procedure on the host-function registry.
//!
//! The host name is `nvn:` plus the NVN name, as `nvn_procs_register` writes
//! it. The same name and function return the same address.

use host_cb::HostRegistry;

use super::catalog::PROCS;
use super::error::Error;
use super::table::{ProcAddress, Table};

pub(crate) fn bind(host: &HostRegistry) -> Result<Table, Error> {
    let mut rows = Vec::with_capacity(PROCS.len());
    for proc in PROCS {
        let addr = host
            .register(proc.host_name, proc.function)
            .map_err(Error::Host)?;
        rows.push((proc.name, ProcAddress::new(addr.get().get())));
    }
    Ok(Table::from_pairs(rows))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use host_cb::HostRegistry;

    use super::super::address;
    use super::super::front;
    use super::super::register;
    use super::super::{proc_address, Error, Gpu, GuestLoad, KernelDriver, PciSlot, AMD, NAVI48};
    use crate::command::CommandBuffer;
    use crate::entry::load::LoadError;
    use crate::record::{Body, Draw, GuestAddr};

    #[derive(Clone)]
    struct Map(Arc<Mutex<HashMap<u64, Vec<u8>>>>);

    impl GuestLoad for Map {
        fn load(&mut self, addr: u64, dst: &mut [u8]) -> Result<(), LoadError> {
            let map = self.0.lock().unwrap_or_else(|err| err.into_inner());
            for (base, bytes) in map.iter() {
                if addr < *base {
                    continue;
                }
                let start = (addr - *base) as usize;
                if start + dst.len() <= bytes.len() {
                    dst.copy_from_slice(&bytes[start..start + dst.len()]);
                    return Ok(());
                }
            }
            Err(LoadError {
                addr,
                len: dst.len(),
            })
        }
    }

    fn xt() -> Gpu {
        Gpu {
            vendor: AMD,
            device: NAVI48,
            slot: PciSlot {
                bus: 1,
                device: 0,
                function: 0,
            },
            driver: KernelDriver::Amdgpu,
        }
    }

    fn integrated() -> Gpu {
        Gpu {
            slot: PciSlot {
                bus: 0,
                device: 2,
                function: 0,
            },
            ..xt()
        }
    }

    #[test]
    fn an_integrated_gpu_registers_nothing_and_a_target_dispatches_submit() {
        let host = HostRegistry::new();
        let empty = Map(Arc::new(Mutex::new(HashMap::new())));
        assert_eq!(
            register(&host, integrated(), Box::new(empty)),
            Err(Error::IntegratedGpu)
        );
        assert_eq!(
            proc_address("nvnQueueSubmitCommands"),
            Err(Error::TableAbsent)
        );

        let map = Map(Arc::new(Mutex::new(HashMap::new())));
        register(&host, xt(), Box::new(map.clone())).unwrap();
        assert_eq!(
            register(
                &host,
                integrated(),
                Box::new(Map(Arc::new(Mutex::new(HashMap::new()))))
            ),
            Ok(())
        );
        let submit = proc_address("nvnQueueSubmitCommands").unwrap().unwrap();
        let finish = proc_address("nvnQueueFinish").unwrap().unwrap();
        assert_eq!(proc_address("nvnNoSuchProc").unwrap(), None);

        let name = b"nvnQueueFinish\0";
        map.0
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(0x3000, name.to_vec());
        let mut cpu = cpu::Cpu::new();
        cpu.x[0] = 1;
        cpu.x[1] = 0x3000;
        address::guest(&mut cpu);
        let first = cpu.x[0];
        cpu.x[0] = 99;
        address::guest(&mut cpu);
        assert_eq!(cpu.x[0], first);
        assert_eq!(first, finish.value());

        front::with_front(|session| {
            let mut cmd = CommandBuffer::new();
            cmd.initialize(GuestAddr::new(1));
            cmd.add_command_memory(Some(GuestAddr::new(0x1000)), 0, 1 << 20);
            cmd.add_control_memory(&session.recordings, GuestAddr::new(0x8000), 4096);
            cmd.begin_recording(|_, _| {});
            cmd.emit(Body::Draw(Draw {
                primitive: 4,
                first: 0,
                count: 3,
                base_instance: 0,
                instances: 1,
            }));
            let handle = cmd.end_recording(&session.recordings, |_, _| {}).unwrap();
            map.0
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .insert(0x2000, handle.value().to_le_bytes().to_vec());
        })
        .unwrap();

        host.seal().unwrap();
        let mut cpu = cpu::Cpu::new();
        cpu.pc = submit.value();
        cpu.x[0] = 7;
        cpu.x[1] = 1;
        cpu.x[2] = 0x2000;
        host.dispatch(&mut cpu).unwrap();
        cpu.pc = finish.value();
        cpu.x[0] = 7;
        host.dispatch(&mut cpu).unwrap();
        let draws = front::with_front(|session| {
            session
                .backend
                .recorded()
                .iter()
                .filter_map(|item| match &item.call {
                    vk::Call::Draw(count) => Some(*count),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .unwrap();
        assert_eq!(draws, vec![3]);
    }
}
