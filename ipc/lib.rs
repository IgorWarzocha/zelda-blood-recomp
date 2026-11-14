//! In-process Horizon IPC and the host service overrides.
//!
//! Bounded HIPC/TIPC/CMIF framing and Kernel-backed sessions. Services must be
//! explicitly registered: unsupported ports and commands never fabricate success.

mod control;
mod decode;
mod deferred;
mod dispatch;
mod encode;
mod error;
mod hipc;
mod message;
mod name;
mod result;
mod runtime;
mod service;
mod service_work;
mod session;
mod store;

pub mod graphics;
pub mod input;
pub mod media;
pub mod offline_network;
pub mod system;

pub use decode::{DomainRequest, Frame, parse_message};
pub use deferred::{SyncCompletion, SyncStep, SyncWait, SyncWork};
pub use encode::encode_response;
pub use error::Error;
pub use hipc::HipcKind;
pub use message::{
    Buffer, BufferList, Handle, HandleList, IPC_MAX_BUF, IPC_MAX_HANDLES, IPC_MSG_BYTES, Request,
    Response, read_arg, write_out,
};
pub use name::{PORT_NAME_LEN, SERVICE_NAME_LEN, SM_PORT, ServiceName};
pub use result::ResultCode;
pub use service::{Service, ServiceContext, ServiceFactory};
pub use service_work::{ServiceOutput, ServiceWork};
pub use session::{
    DOMAIN_OBJECTS, Handler, SVC_CONNECT_TO_NAMED_PORT, SVC_CREATE_TRANSFER_MEMORY,
    SVC_SEND_SYNC_REQUEST, SVC_SEND_SYNC_REQUEST_WITH_USER_BUFFER, Session, TransferMemory,
};
pub use store::SessionStore;
