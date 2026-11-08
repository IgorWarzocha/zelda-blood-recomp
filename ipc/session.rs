use super::error::Error;
use super::message::{Handle, Request, Response};
use super::name::ServiceName;

/// CMIF domain object table. Slot 0 is unused. The root object is 1.
pub const DOMAIN_OBJECTS: usize = 128;

/// `CreateTransferMemory`.
pub const SVC_CREATE_TRANSFER_MEMORY: u32 = 0x15;
/// `ConnectToNamedPort`.
pub const SVC_CONNECT_TO_NAMED_PORT: u32 = 0x1F;
/// `SendSyncRequest`. The message is the calling thread's TLS IPC buffer.
pub const SVC_SEND_SYNC_REQUEST: u32 = 0x21;
/// `SendSyncRequestWithUserBuffer`.
pub const SVC_SEND_SYNC_REQUEST_WITH_USER_BUFFER: u32 = 0x22;

/// Transfer memory from `svcCreateTransferMemory`. Address and size are page
/// aligned in the C runtime. This type does not check that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferMemory {
    pub addr: u64,
    pub size: u64,
    pub perm: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DomainObject {
    pub id: u32,
    pub handle: Handle,
}

/// Objects exported over one kernel session. The root session owns the table.
/// Cloned handles share it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Domain {
    pub objects: [Option<DomainObject>; DOMAIN_OBJECTS],
    pub next_id: u32,
}

impl Default for Domain {
    fn default() -> Self {
        Self {
            objects: [None; DOMAIN_OBJECTS],
            next_id: 0,
        }
    }
}

pub type Handler = for<'a> fn(&Session, &Request<'a>, &mut Response) -> Result<(), Error>;

/// One server object. Per-session state and its close callback stay with the
/// service that creates the session.
#[derive(Clone, Debug)]
pub struct Session {
    pub name: &'static str,
    pub handler: Handler,
    pub refs: i32,
    pub domain: Option<Domain>,
}

/// No session table exists yet, so this does not allocate a handle.
pub fn session_new(_name: &'static str, _handler: Handler) -> Result<Handle, Error> {
    Err(Error::Unimplemented)
}

pub fn session_release(_session: &Session) -> Result<(), Error> {
    Err(Error::Unimplemented)
}

pub fn sessions_live() -> i64 {
    0
}

pub fn sessions_released() -> u64 {
    0
}

/// `sm:` service lookup. The C table's audio services are not registered here.
pub fn lookup_service(_name: &ServiceName) -> Result<Handle, Error> {
    Err(Error::Unimplemented)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_session_table_yet() {
        assert_eq!(sessions_live(), 0);
        assert_eq!(sessions_released(), 0);
        assert!(session_new("sm:", stub).is_err());
    }

    fn stub(_session: &Session, _request: &Request<'_>, _response: &mut Response) -> Result<(), Error> {
        Err(Error::Unimplemented)
    }
}
