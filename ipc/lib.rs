//! In-process Horizon IPC and the host service overrides.
//!
//! Bounded HIPC/TIPC/CMIF framing and Kernel-backed sessions. Services must be
//! explicitly registered: unsupported ports and commands never fabricate success.

mod control;
mod decode;
mod dispatch;
mod encode;
mod error;
mod hipc;
mod message;
mod name;
mod result;
mod session;
mod store;

#[cfg(test)]
mod framing_tests;
#[cfg(test)]
mod handle_tests;
#[cfg(test)]
mod transport_tests;

pub mod graphics;
pub mod input;
pub mod media;
pub mod offline_network;
pub mod system;

pub use decode::{DomainRequest, Frame, parse_message};
pub use encode::encode_response;
pub use error::Error;
pub use hipc::HipcKind;
pub use message::{
    Buffer, BufferList, Handle, HandleList, IPC_MAX_BUF, IPC_MAX_HANDLES, IPC_MSG_BYTES, Request,
    Response, read_arg, write_out,
};
pub use name::{PORT_NAME_LEN, SERVICE_NAME_LEN, SM_PORT, ServiceName};
pub use result::ResultCode;
pub use session::{
    DOMAIN_OBJECTS, Handler, SVC_CONNECT_TO_NAMED_PORT, SVC_CREATE_TRANSFER_MEMORY,
    SVC_SEND_SYNC_REQUEST, SVC_SEND_SYNC_REQUEST_WITH_USER_BUFFER, Session, TransferMemory,
};
pub use store::SessionStore;
