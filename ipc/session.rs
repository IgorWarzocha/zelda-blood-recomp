use crate::{Error, Request, Response};
use std::collections::BTreeMap;

pub const DOMAIN_OBJECTS: usize = 128;
pub const SVC_CREATE_TRANSFER_MEMORY: u32 = 0x15;
pub const SVC_CONNECT_TO_NAMED_PORT: u32 = 0x1f;
pub const SVC_SEND_SYNC_REQUEST: u32 = 0x21;
pub const SVC_SEND_SYNC_REQUEST_WITH_USER_BUFFER: u32 = 0x22;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferMemory {
    pub addr: u64,
    pub size: u64,
    pub perm: u32,
}

pub type Handler = for<'a> fn(&Session, &Request<'a>, &mut Response) -> Result<(), Error>;

/// A server object. Handle aliases and domain references retain the same object.
#[derive(Clone, Debug)]
pub struct Session {
    pub name: &'static str,
    pub handler: Handler,
}

#[derive(Debug)]
pub(crate) struct Domain {
    pub objects: BTreeMap<u32, u64>,
    pub next: u32,
}

#[derive(Debug)]
pub(crate) struct Stored {
    pub session: Session,
    pub refs: usize,
    pub domain: Option<Domain>,
    // CopyFromCurrentDomain is a new non-domain endpoint retaining its target.
    pub delegate: Option<u64>,
}

pub(crate) fn unsupported(s: &Session, rq: &Request<'_>, _: &mut Response) -> Result<(), Error> {
    Err(Error::UnknownCommand {
        service: s.name,
        command: rq.command,
    })
}
