//! In-process Horizon IPC and the host service overrides.
//!
//! Message types follow `runtime/ipc.h`. Framing, `sm:` dispatch, and the SVC
//! replies are not implemented. Graphics, media, input, system, and offline
//! network each answer with the C override's result.

mod error;
mod hipc;
mod message;
mod name;
mod result;
mod session;

pub mod graphics;
pub mod input;
pub mod media;
pub mod offline_network;
pub mod system;

pub use error::Error;
pub use hipc::HipcKind;
pub use message::{
    Buffer, BufferList, Handle, HandleList, IPC_MAX_BUF, IPC_MAX_HANDLES, IPC_MSG_BYTES, Request,
    Response, read_arg, write_out,
};
pub use name::{PORT_NAME_LEN, SERVICE_NAME_LEN, SM_PORT, ServiceName};
pub use result::ResultCode;
pub use session::{
    DOMAIN_OBJECTS, Domain, DomainObject, Handler, SVC_CONNECT_TO_NAMED_PORT,
    SVC_CREATE_TRANSFER_MEMORY, SVC_SEND_SYNC_REQUEST, SVC_SEND_SYNC_REQUEST_WITH_USER_BUFFER,
    Session, TransferMemory, lookup_service, session_new, session_release, sessions_live,
    sessions_released,
};
