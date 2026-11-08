//! In-process Horizon IPC and the host service overrides.
//!
//! Message and session types follow `runtime/ipc.h` in the C runtime (MIT,
//! MacNativeGames, adapted in that tree). Framing, `sm:` dispatch, and the
//! SVC replies are not implemented.
//!
//! The override modules own graphics, media, input, system, and offline
//! network. `runtime/ov_zstd.c` is a RomFS decoder override and is not one of
//! those services. `runtime/ov_probe.c` is a diagnostic program.

pub mod graphics;
pub mod input;
pub mod media;
pub mod offline_network;
pub mod system;

/// Buffers of one class on a [`Request`] (`x`, `a`, `b`, `w`, or `c`).
pub const IPC_MAX_BUF: usize = 8;
/// Guest message buffer the C runtime reads and answers in place.
pub const IPC_MSG_BYTES: usize = 0x100;
/// Copy and move handle lists are 8 wide on [`Request`] and [`Response`].
pub const IPC_MAX_HANDLES: usize = 8;
/// CMIF domain object table. Slot 0 is unused. The root object is 1.
pub const DOMAIN_OBJECTS: usize = 128;

/// `GetServiceHandle` passes the name in 8 bytes.
pub const SERVICE_NAME_LEN: usize = 8;
/// `ConnectToNamedPort` reads a name of at most 12 bytes.
pub const PORT_NAME_LEN: usize = 12;
/// The only named port the C runtime serves.
pub const SM_PORT: &str = "sm:";

/// `CreateTransferMemory`.
pub const SVC_CREATE_TRANSFER_MEMORY: u32 = 0x15;
/// `ConnectToNamedPort`.
pub const SVC_CONNECT_TO_NAMED_PORT: u32 = 0x1F;
/// `SendSyncRequest`. The message is the calling thread's TLS IPC buffer.
pub const SVC_SEND_SYNC_REQUEST: u32 = 0x21;
/// `SendSyncRequestWithUserBuffer`.
pub const SVC_SEND_SYNC_REQUEST_WITH_USER_BUFFER: u32 = 0x22;

/// Guest-visible result. Module is the low 9 bits, description is the rest,
/// matching `RT_RESULT` in the C runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResultCode(pub u32);

impl ResultCode {
    pub const OK: Self = Self(0);
    /// Kernel invalid handle (`IPC_R_BAD_HANDLE`).
    pub const BAD_HANDLE: Self = Self(0xE401);
    /// Unknown command (`IPC_R_UNKNOWN_COMMAND`).
    pub const UNKNOWN_COMMAND: Self = Self(0xF601);
    /// `CreateTransferMemory` rejected the size (`R_INVALID_SIZE`).
    pub const INVALID_SIZE: Self = Self(0xCA01);
    /// `CreateTransferMemory` rejected the address (`R_INVALID_ADDRESS`).
    pub const INVALID_ADDRESS: Self = Self(0xCC01);

    pub const fn from_parts(module: u32, description: u32) -> Self {
        Self(module | (description << 9))
    }

    pub const fn module(self) -> u32 {
        self.0 & 0x1ff
    }

    pub const fn description(self) -> u32 {
        self.0 >> 9
    }
}

/// HIPC message type. Values 4, 5, 6, and 7 are CMIF. Values of 16 and above
/// are TIPC, and the raw type is the TIPC command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HipcKind {
    Close,
    Request,
    Control,
    RequestWithContext,
    ControlWithContext,
    TipcClose,
    Tipc(u32),
    Other(u32),
}

impl HipcKind {
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            2 => Self::Close,
            4 => Self::Request,
            5 => Self::Control,
            6 => Self::RequestWithContext,
            7 => Self::ControlWithContext,
            15 => Self::TipcClose,
            16.. => Self::Tipc(raw),
            other => Self::Other(other),
        }
    }

    pub const fn raw(self) -> u32 {
        match self {
            Self::Close => 2,
            Self::Request => 4,
            Self::Control => 5,
            Self::RequestWithContext => 6,
            Self::ControlWithContext => 7,
            Self::TipcClose => 15,
            Self::Tipc(raw) | Self::Other(raw) => raw,
        }
    }
}

/// Kernel handle. Session handles and transfer-memory handles share this width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Handle(pub u32);

/// Eight-byte service name accepted by `sm:` `GetServiceHandle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceName {
    bytes: [u8; SERVICE_NAME_LEN],
}

impl ServiceName {
    pub fn parse(name: &str) -> Result<Self, Error> {
        let bytes = name.as_bytes();
        if bytes.is_empty() || bytes.len() > SERVICE_NAME_LEN {
            return Err(Error::InvalidServiceName);
        }
        let mut stored = [0u8; SERVICE_NAME_LEN];
        stored[..bytes.len()].copy_from_slice(bytes);
        Ok(Self { bytes: stored })
    }

    pub fn as_bytes(&self) -> &[u8] {
        let end = self
            .bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(SERVICE_NAME_LEN);
        &self.bytes[..end]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buffer {
    pub addr: u64,
    pub size: u64,
    pub index: u32,
}

/// Leading `len` entries are live. `len` is at most [`IPC_MAX_BUF`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BufferList {
    pub buffers: [Buffer; IPC_MAX_BUF],
    pub len: u8,
}

/// Leading `len` entries are live. `len` is at most [`IPC_MAX_HANDLES`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandleList {
    pub handles: [Handle; IPC_MAX_HANDLES],
    pub len: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub kind: HipcKind,
    pub command: u32,
    /// Present when the HIPC header carries a process id.
    pub pid: Option<u64>,
    pub copy: HandleList,
    /// C field `move`.
    pub move_handles: HandleList,
    pub x: BufferList,
    pub a: BufferList,
    pub b: BufferList,
    pub w: BufferList,
    pub c: BufferList,
    /// Command bytes after the CMIF header, or after the HIPC header for TIPC.
    pub data: &'a [u8],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub result: ResultCode,
    pub data: [u8; IPC_MSG_BYTES],
    pub data_size: usize,
    pub copy: HandleList,
    pub move_handles: HandleList,
    /// Bytes the service placed for the client's C buffers. C field `xout`.
    pub c_out: BufferList,
}

impl Default for Response {
    fn default() -> Self {
        Self {
            result: ResultCode::OK,
            data: [0; IPC_MSG_BYTES],
            data_size: 0,
            copy: HandleList::default(),
            move_handles: HandleList::default(),
            c_out: BufferList::default(),
        }
    }
}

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
/// service that creates the session. They are not stored in this scaffold.
#[derive(Clone, Debug)]
pub struct Session {
    pub name: &'static str,
    pub handler: Handler,
    pub refs: i32,
    pub domain: Option<Domain>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Named, not ported. Not a guest result code.
    Unimplemented,
    InvalidServiceName,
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

pub fn read_arg<'a>(_request: &'a Request<'a>, _offset: u32, _len: u32) -> Result<&'a [u8], Error> {
    Err(Error::Unimplemented)
}

pub fn write_out(_response: &mut Response, _bytes: &[u8]) -> Result<(), Error> {
    Err(Error::Unimplemented)
}

/// `sm:` service lookup. The C table's audio services are not registered here.
pub fn lookup_service(_name: &ServiceName) -> Result<Handle, Error> {
    Err(Error::Unimplemented)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hipc_kind_roundtrip() {
        for raw in [0, 2, 3, 4, 5, 6, 7, 14, 15, 16, 40] {
            assert_eq!(HipcKind::from_raw(raw).raw(), raw);
        }
        assert_eq!(HipcKind::from_raw(16), HipcKind::Tipc(16));
        assert_eq!(HipcKind::from_raw(4), HipcKind::Request);
    }

    #[test]
    fn result_parts_match_rt_result() {
        let nsd = ResultCode::from_parts(141, 7);
        assert_eq!(nsd.module(), 141);
        assert_eq!(nsd.description(), 7);
        assert_eq!(offline_network::NSD_UNAVAILABLE, nsd);
        assert_eq!(
            offline_network::SSL_NOT_INITIALIZED,
            ResultCode::from_parts(123, 101)
        );
    }

    #[test]
    fn service_name_is_eight_bytes() {
        assert!(ServiceName::parse("").is_err());
        assert!(ServiceName::parse("audren:u!").is_err());
        assert_eq!(
            ServiceName::parse("audren:u").unwrap().as_bytes(),
            b"audren:u"
        );
        assert_eq!(
            ServiceName::parse("prepo:u").unwrap().as_bytes(),
            b"prepo:u"
        );
    }

    #[test]
    fn empty_scaffold_has_no_sessions() {
        assert_eq!(sessions_live(), 0);
        assert_eq!(sessions_released(), 0);
        assert!(session_new("sm:", stub_handler).is_err());
    }

    fn stub_handler(
        _session: &Session,
        _request: &Request<'_>,
        _response: &mut Response,
    ) -> Result<(), Error> {
        Err(Error::Unimplemented)
    }
}
