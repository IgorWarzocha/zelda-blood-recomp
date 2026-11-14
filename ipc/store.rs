use crate::session::{Stored, unsupported};
use crate::{Error, Handle, Handler, ServiceName, Session, TransferMemory};
use kernel::{Handle as KHandle, HandleObject, IpcClosed, Kernel, SessionId};
use std::collections::BTreeMap;

/// One process's server objects. Keep it alongside (not inside) its Kernel.
#[derive(Default)]
pub struct SessionStore {
    pub(crate) sessions: BTreeMap<u64, Stored>,
    services: BTreeMap<Vec<u8>, (&'static str, Handler)>,
    pub(crate) factories: BTreeMap<Vec<u8>, (&'static str, crate::ServiceFactory)>,
    pub(crate) objects: BTreeMap<u64, Box<dyn crate::Service>>,
    pub(crate) inflight: BTreeMap<u64, std::sync::Arc<crate::deferred::Flight>>,
    pub(crate) next: u64,
    released: u64,
    transfers: BTreeMap<u64, TransferMemory>,
}

impl std::fmt::Debug for SessionStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionStore")
            .field("sessions", &self.sessions)
            .field("services", &self.services.keys().collect::<Vec<_>>())
            .field("factories", &self.factories.keys().collect::<Vec<_>>())
            .field("objects", &self.objects)
            .field("inflight", &self.inflight.keys().collect::<Vec<_>>())
            .field("transfers", &self.transfers)
            .finish_non_exhaustive()
    }
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register only implemented services; missing services fail by name.
    pub fn register_service(&mut self, name: &'static str, handler: Handler) -> Result<(), Error> {
        let parsed = ServiceName::parse(name)?;
        self.services
            .insert(parsed.as_bytes().to_vec(), (name, handler));
        Ok(())
    }

    pub fn connect_to_named_port(
        &mut self,
        port: &str,
        kernel: &mut Kernel,
    ) -> Result<Handle, Error> {
        self.drain_closed(kernel);
        if port.len() > crate::PORT_NAME_LEN || port.as_bytes().contains(&0) {
            return Err(Error::Malformed("invalid port name"));
        }
        if port != "sm:" {
            let mut name = [0; crate::PORT_NAME_LEN];
            name[..port.len()].copy_from_slice(port.as_bytes());
            return Err(Error::UnknownPort { name });
        }
        self.session_new("sm:", unsupported, kernel)
    }

    pub fn lookup_service(
        &mut self,
        name: &ServiceName,
        kernel: &mut Kernel,
    ) -> Result<Handle, Error> {
        if let Some((name, factory)) = self.factories.get(name.as_bytes()).cloned() {
            return self.session_new_service(name, factory(), kernel);
        }
        let &(name, handler) = self
            .services
            .get(name.as_bytes())
            .ok_or(Error::UnknownService(*name))?;
        self.session_new(name, handler, kernel)
    }

    pub fn session_new(
        &mut self,
        name: &'static str,
        handler: Handler,
        kernel: &mut Kernel,
    ) -> Result<Handle, Error> {
        self.drain_closed(kernel);
        let id = self.allocate_id()?;
        let handle = kernel
            .handles
            .insert(HandleObject::Session(SessionId::from_raw(id)))
            .map_err(Error::Kernel)?;
        self.sessions.insert(
            id,
            Stored {
                session: Session { name, handler },
                refs: 1,
                domain: None,
                delegate: None,
            },
        );
        Ok(Handle(handle.raw()))
    }

    pub(crate) fn allocate_id(&mut self) -> Result<u64, Error> {
        self.next = self.next.checked_add(1).ok_or(Error::ResourceLimit)?;
        Ok(self.next)
    }

    pub(crate) fn resolve(&self, handle: Handle, kernel: &Kernel) -> Result<u64, Error> {
        match kernel
            .handles
            .get(KHandle::from_raw(handle.0))
            .map_err(Error::Kernel)?
        {
            Some(HandleObject::Session(id)) if self.sessions.contains_key(&id.raw()) => {
                Ok(id.raw())
            }
            _ => Err(Error::BadHandle),
        }
    }

    pub(crate) fn clone_handle(&mut self, id: u64, kernel: &mut Kernel) -> Result<Handle, Error> {
        if !self.sessions.contains_key(&id) {
            return Err(Error::BadHandle);
        }
        let handle = kernel
            .handles
            .insert(HandleObject::Session(SessionId::from_raw(id)))
            .map_err(Error::Kernel)?;
        self.sessions.get_mut(&id).unwrap().refs += 1;
        Ok(Handle(handle.raw()))
    }

    pub(crate) fn release(&mut self, id: u64) {
        let Some(entry) = self.sessions.get_mut(&id) else {
            return;
        };
        entry.refs -= 1;
        if entry.refs != 0 {
            return;
        }
        let entry = self.sessions.remove(&id).unwrap();
        self.objects.remove(&id);
        self.released += 1;
        if let Some(domain) = entry.domain {
            for (object, child) in domain.objects {
                if object != 1 && child != id {
                    self.release(child);
                }
            }
        }
        if let Some(target) = entry.delegate {
            self.release(target);
        }
    }

    pub(crate) fn retains(&self, start: u64, target: u64) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = vec![start];
        while let Some(id) = pending.pop() {
            if id == target {
                return true;
            }
            if !seen.insert(id) {
                continue;
            }
            let entry = &self.sessions[&id];
            pending.extend(entry.delegate);
            if let Some(domain) = &entry.domain {
                pending.extend(
                    domain
                        .objects
                        .values()
                        .copied()
                        .filter(|&child| child != id),
                );
            }
        }
        false
    }

    /// Call after Kernel CloseHandle, including close paths outside IPC SVCs.
    pub fn drain_closed(&mut self, kernel: &mut Kernel) {
        for closed in kernel.take_ipc_closed() {
            match closed {
                IpcClosed::Session(id) => self.release(id.raw()),
                IpcClosed::Transfer(id) => {
                    self.transfers.remove(&id.raw());
                }
            }
        }
    }

    pub fn sessions_live(&self) -> usize {
        self.sessions.len()
    }
    pub fn sessions_released(&self) -> u64 {
        self.released
    }

    /// Store validated transfer-memory metadata. Host must first validate/map
    /// the backing range in its authoritative AddressSpace; this never maps it.
    pub fn create_transfer_memory(
        &mut self,
        memory: TransferMemory,
        kernel: &mut Kernel,
    ) -> Result<Handle, Error> {
        if memory.addr & 0xfff != 0
            || memory
                .addr
                .checked_add(memory.size)
                .map_or(true, |end| end > memory::ADDRESS_LIMIT)
        {
            return Err(Error::Malformed(
                "unaligned or overflowing transfer address",
            ));
        }
        if memory.size == 0 || memory.size & 0xfff != 0 || !matches!(memory.perm, 0 | 1 | 3) {
            return Err(Error::Malformed(
                "invalid transfer memory size or permissions",
            ));
        }
        self.drain_closed(kernel);
        let id = self.allocate_id()?;
        let handle = kernel
            .handles
            .insert(HandleObject::TransferMemory(
                kernel::TransferMemoryId::from_raw(id),
            ))
            .map_err(Error::Kernel)?;
        self.transfers.insert(id, memory);
        Ok(Handle(handle.raw()))
    }

    pub fn transfer_memory(
        &self,
        handle: Handle,
        kernel: &Kernel,
    ) -> Result<&TransferMemory, Error> {
        match kernel
            .handles
            .get(KHandle::from_raw(handle.0))
            .map_err(Error::Kernel)?
        {
            Some(HandleObject::TransferMemory(id)) => {
                self.transfers.get(&id.raw()).ok_or(Error::BadHandle)
            }
            _ => Err(Error::BadHandle),
        }
    }
}
