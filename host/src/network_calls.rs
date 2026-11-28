//! Offline SDK sockets: local eventfds, no host sockets, DNS or TLS.

use std::sync::{Arc, Mutex};

use host_cb::HostEntry;
use ipc::offline_network::{AI_FAULT, Errno, GuestMut, IoResult, Network, POLL_MAX, PollFd, Ssl};
use memory::GuestAddr;

use crate::{active, fault::BootFault};

macro_rules! entries {
    ($($function:path => [$($name:literal),+ $(,)?]),+ $(,)?) => {
        &[$($(HostEntry { name: $name, function: $function },)+)+]
    };
}

/// Supplied SDK export spellings, matching the complete C strong-override family.
pub(crate) const OVERRIDES: &[HostEntry] = entries! {
    initialize => [
        "_ZN2nn6socket10InitializeERKNS0_6ConfigE",
        "_ZN2nn6socket10InitializeEPvmmi", "nnsocketInitialize",
    ],
    initialized => ["_ZN2nn6socket13IsInitializedEv"],
    finalize => ["_ZN2nn6socket8FinalizeEv", "nnsocketFinalize"],
    get_errno => ["nnsocketGetLastErrno", "_ZN2nn6socket12GetLastErrnoEv"],
    set_errno => [
        "nnsocketSetLastErrno", "_ZN2nn6socket12SetLastErrnoEi",
        "_ZN2nn6socket12SetLastErrorENS0_5ErrnoE",
    ],
    eventfd => ["_ZN2nn6socket7EventFdEmNS0_12EventFdFlagsE", "nnsocketEventFd"],
    event_read => ["_ZN2nn6socket11EventFdReadEiPm", "nnsocketEventFdRead"],
    event_write => ["_ZN2nn6socket12EventFdWriteEim", "nnsocketEventFdWrite"],
    read_bytes => ["_ZN2nn6socket4ReadEiPvm", "nnsocketRead"],
    write_bytes => ["_ZN2nn6socket5WriteEiPKvm", "nnsocketWrite"],
    close => ["nnsocketClose", "_ZN2nn6socket5CloseEi"],
    fcntl => [
        "nnsocketFcntl", "_ZN2nn6socket5FcntlEiiz",
        "_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz",
    ],
    poll => [
        "nnsocketPoll", "_ZN2nn6socket4PollEPNS0_6PollFdEmi", "_ZN2nn6socket4PollEP6pollfdmi",
    ],
    socket => ["nnsocketSocket"],
    not_socket => [
        "nnsocketConnect", "nnsocketBind", "nnsocketListen", "nnsocketAccept",
        "nnsocketShutdown", "nnsocketSend", "nnsocketRecv", "nnsocketSendMsg",
        "nnsocketRecvMsg", "nnsocketSetSockOpt",
        "_ZN2nn6socket10SetSockOptEiNS0_5LevelENS0_6OptionEPKvj",
        "nnsocketGetSockOpt", "nnsocketGetSockName", "nnsocketGetPeerName",
    ],
    getaddrinfo => ["nnsocketGetAddrInfo", "nnsocketGetAddrInfoWithOptions"],
    freeaddrinfo => ["nnsocketFreeAddrInfo"],
    resolver_option => ["nnsocketResolverSetOption", "nnsocketResolverGetOption"],
    ssl_initialize => ["_ZN2nn3ssl10InitializeEv", "nnsslInitialize"],
    ssl_finalize => ["_ZN2nn3ssl8FinalizeEv", "nnsslFinalize"],
    environment => ["_ZN2nn3nsd24GetEnvironmentIdentifierEPNS0_21EnvironmentIdentifierE"],
};

pub(crate) struct State {
    network: Network,
    ssl: Mutex<Ssl>,
    errno_location: Option<u64>,
}

impl State {
    pub(crate) fn new() -> Self {
        Self {
            network: Network::install(),
            ssl: Mutex::new(Ssl::install()),
            errno_location: None,
        }
    }

    pub(crate) fn set_symbols(
        &mut self,
        symbols: &rt_module::SymbolTable,
    ) -> Result<(), BootFault> {
        self.errno_location = Some(
            symbols
                .get("__errno_location")
                .ok_or(BootFault::NoSymbol {
                    name: "__errno_location",
                })?
                .get(),
        );
        Ok(())
    }

    pub(crate) fn with_symbols(symbols: &rt_module::SymbolTable) -> Result<Self, BootFault> {
        let mut state = Self::new();
        state.set_symbols(symbols)?;
        Ok(state)
    }
}

fn shared() -> Arc<State> {
    active::with_rest(|rest| rest.network.clone())
}

fn fault(detail: &'static str) -> BootFault {
    BootFault::Ipc {
        detail: ipc::Error::Fatal(detail),
    }
}

fn run(cpu: *mut cpu::Cpu, body: impl FnOnce(&mut cpu::Cpu) -> Result<u64, BootFault>) {
    // SAFETY: native dispatch lends its live register file exclusively to this callback.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    match body(cpu) {
        Ok(value) => cpu.x[0] = value,
        Err(error) => active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        }),
    }
}

fn readable(address: u64, size: usize) -> bool {
    address != 0
        && address.checked_add(size as u64).is_some()
        && active::with_space(|space| Ok(space.readable(GuestAddr::new(address), size as u64)))
            .unwrap_or(false)
}

fn writable(address: u64, size: usize) -> bool {
    address != 0
        && address.checked_add(size as u64).is_some()
        && active::with_space(|space| Ok(space.writable(GuestAddr::new(address), size as u64)))
            .unwrap_or(false)
}

fn read(address: u64, bytes: &mut [u8], cpu: &mut cpu::Cpu) -> Result<bool, BootFault> {
    if !readable(address, bytes.len()) {
        return Ok(false);
    }
    crate::graphics::admit_cpu_ranges(cpu, &[(address, bytes.len() as u64)])?;
    Ok(active::with_space(|space| space.read(GuestAddr::new(address), bytes)).is_ok())
}

fn write(address: u64, bytes: &[u8], cpu: &mut cpu::Cpu) -> Result<bool, BootFault> {
    if !writable(address, bytes.len()) {
        return Ok(false);
    }
    crate::graphics::admit_cpu_write_ranges(cpu, &[(address, bytes.len() as u64)])?;
    Ok(active::with_space(|space| space.write(GuestAddr::new(address), bytes)).is_ok())
}

fn error(errno: Errno) -> IoResult {
    IoResult {
        value: -1,
        errno: Some(errno.code()),
    }
}

fn errno_address(cpu: &mut cpu::Cpu) -> Result<u64, BootFault> {
    let function = shared().errno_location.ok_or(BootFault::NoSymbol {
        name: "__errno_location",
    })?;
    // No state, memory or kernel lock can survive this per-fiber guest reentry.
    crate::native::call(cpu, function, &[])
}

fn finish(cpu: &mut cpu::Cpu, result: IoResult) -> Result<u64, BootFault> {
    if let Some(errno) = result.errno {
        let address = errno_address(cpu)?;
        if !write(address, &errno.to_le_bytes(), cpu)? {
            return Err(BootFault::Memory {
                detail: memory::Error::NotWritable {
                    addr: address,
                    size: 4,
                },
            });
        }
    }
    Ok(result.value as u64)
}

extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| finish(cpu, shared().network.initialize()));
}

extern "C" fn initialized(cpu: *mut cpu::Cpu) {
    run(cpu, |_| Ok(shared().network.is_initialized()));
}

extern "C" fn finalize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| finish(cpu, shared().network.finalize()));
}

extern "C" fn get_errno(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let address = errno_address(cpu)?;
        let mut bytes = [0; 4];
        if !read(address, &mut bytes, cpu)? {
            return Err(BootFault::Memory {
                detail: memory::Error::Unreadable {
                    addr: address,
                    size: 4,
                },
            });
        }
        Ok(u64::from(u32::from_le_bytes(bytes)))
    });
}

extern "C" fn set_errno(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let value = cpu.x[0] as u32;
        let address = errno_address(cpu)?;
        if !write(address, &value.to_le_bytes(), cpu)? {
            return Err(BootFault::Memory {
                detail: memory::Error::NotWritable {
                    addr: address,
                    size: 4,
                },
            });
        }
        Ok(0)
    });
}

extern "C" fn ssl_initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |_| {
        let state = shared();
        let result = state
            .ssl
            .lock()
            .map_err(|_| BootFault::Poisoned {
                what: "offline SSL",
            })?
            .initialize();
        Ok(u64::from(result.0))
    });
}

extern "C" fn ssl_finalize(cpu: *mut cpu::Cpu) {
    run(cpu, |_| {
        let state = shared();
        let result = state
            .ssl
            .lock()
            .map_err(|_| BootFault::Poisoned {
                what: "offline SSL",
            })?
            .finalize();
        Ok(u64::from(result.0))
    });
}

extern "C" fn environment(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let mut identifier = [0; ipc::offline_network::ENVIRONMENT_IDENTIFIER_LEN];
        let result = ipc::offline_network::environment_identifier(Some(&mut identifier));
        let _ = write(cpu.x[0], &identifier, cpu)?;
        Ok(u64::from(result.0))
    });
}

extern "C" fn eventfd(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        finish(cpu, shared().network.eventfd(cpu.x[0], cpu.x[1] as u32))
    });
}

extern "C" fn close(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        finish(cpu, shared().network.close(cpu.x[0] as i32))
    });
}

extern "C" fn fcntl(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        finish(
            cpu,
            shared()
                .network
                .fcntl(cpu.x[0] as i32, cpu.x[1] as u32, cpu.x[2] as u32),
        )
    });
}

fn transfer(cpu: &mut cpu::Cpu, value: Option<u64>) -> Result<Result<u64, IoResult>, BootFault> {
    let state = shared();
    let operation = state.network.begin_transfer(cpu.x[0] as i32, value);
    let poll = || match state.network.try_transfer(&operation) {
        Ok(None) => None,
        Ok(Some(value)) => Some(Ok(value)),
        Err(error) => Some(Err(error)),
    };
    // Fast paths do not yield the core. Pending paths retain only owned model data.
    if let Some(value) = poll() {
        return Ok(value);
    }
    let workers = active::with_rest(|rest| rest.workers.clone());
    workers.wait_host_external(cpu, state.network.progress(), None, || Ok(poll()))
}

fn read_value(cpu: &mut cpu::Cpu, event: bool) -> Result<u64, BootFault> {
    let (address, size) = (cpu.x[1], if event { 8 } else { cpu.x[2] });
    if !event && size == 0 {
        return Ok(0);
    }
    if address == 0 || size < 8 {
        return finish(cpu, error(Errno::Inval));
    }
    if !writable(address, 8) {
        return finish(cpu, error(Errno::Fault));
    }
    match transfer(cpu, None)? {
        Ok(value) => {
            if !write(address, &value.to_le_bytes(), cpu)? {
                return finish(cpu, error(Errno::Fault));
            }
            Ok(if event { 0 } else { 8 })
        }
        Err(result) => finish(cpu, result),
    }
}

fn write_value(cpu: &mut cpu::Cpu, event: bool) -> Result<u64, BootFault> {
    let value = if event {
        cpu.x[1]
    } else {
        if cpu.x[2] == 0 {
            return Ok(0);
        }
        if cpu.x[1] == 0 || cpu.x[2] < 8 {
            return finish(cpu, error(Errno::Inval));
        }
        let mut bytes = [0; 8];
        if !read(cpu.x[1], &mut bytes, cpu)? {
            return finish(cpu, error(Errno::Fault));
        }
        u64::from_le_bytes(bytes)
    };
    match transfer(cpu, Some(value))? {
        Ok(_) => Ok(if event { 0 } else { 8 }),
        Err(result) => finish(cpu, result),
    }
}

extern "C" fn read_bytes(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| read_value(cpu, false));
}
extern "C" fn write_bytes(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| write_value(cpu, false));
}
extern "C" fn event_read(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| read_value(cpu, true));
}
extern "C" fn event_write(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| write_value(cpu, true));
}

extern "C" fn poll(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let (address, count, timeout) = (cpu.x[0], cpu.x[1], cpu.x[2] as i32);
        if count > POLL_MAX as u64 || (address == 0 && count != 0) {
            return finish(cpu, error(Errno::Inval));
        }
        let mut bytes = vec![0; count as usize * 8];
        if count != 0 && (!writable(address, bytes.len()) || !read(address, &mut bytes, cpu)?) {
            return finish(cpu, error(Errno::Fault));
        }
        let fds = bytes
            .chunks_exact(8)
            .map(|fd| PollFd {
                fd: i32::from_le_bytes(fd[..4].try_into().unwrap()),
                events: u16::from_le_bytes(fd[4..6].try_into().unwrap()),
                revents: 0,
            })
            .collect();
        let state = shared();
        let mut operation = match state.network.begin_poll(fds, timeout) {
            Ok(operation) => operation,
            Err(result) => return finish(cpu, result),
        };
        let result = match state.network.try_poll(&mut operation) {
            Some(result) => result,
            None => {
                let workers = active::with_rest(|rest| rest.workers.clone());
                workers.wait_host_external(
                    cpu,
                    state.network.progress(),
                    operation.deadline(),
                    || Ok(state.network.try_poll(&mut operation)),
                )?
            }
        };
        // Revalidate after sleeping; a guest unmap becomes EFAULT, not a host fault.
        if count != 0 && !writable(address, bytes.len()) {
            return finish(cpu, error(Errno::Fault));
        }
        for (index, fd) in operation.fds().iter().enumerate() {
            if !write(
                address + index as u64 * 8 + 6,
                &fd.revents.to_le_bytes(),
                cpu,
            )? {
                return finish(cpu, error(Errno::Fault));
            }
        }
        finish(cpu, result)
    });
}

extern "C" fn socket(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| finish(cpu, shared().network.socket()));
}

extern "C" fn not_socket(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        finish(cpu, shared().network.not_socket(cpu.x[0] as i32))
    });
}

extern "C" fn getaddrinfo(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let mut output = None;
        let result = shared().network.getaddrinfo(GuestMut::Mapped(&mut output));
        if !write(cpu.x[3], &0u64.to_le_bytes(), cpu)? {
            return Ok(AI_FAULT as u64);
        }
        Ok(result as u64)
    });
}

extern "C" fn freeaddrinfo(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        shared()
            .network
            .freeaddrinfo(cpu.x[0])
            .map_err(|_| fault("socket: FreeAddrInfo pointer not allocated by offline resolver"))?;
        Ok(0)
    });
}

extern "C" fn resolver_option(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| finish(cpu, shared().network.resolver_option()));
}
