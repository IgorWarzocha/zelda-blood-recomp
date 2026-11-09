use super::error::Error;
use super::hipc::HipcKind;
use super::result::ResultCode;

/// Buffers of one class on a [`Request`] (`x`, `a`, `b`, `w`, or `c`).
pub const IPC_MAX_BUF: usize = 8;
/// Guest message buffer the C runtime reads and answers in place.
pub const IPC_MSG_BYTES: usize = 0x100;
/// Copy and move handle lists are 8 wide on [`Request`] and [`Response`].
pub const IPC_MAX_HANDLES: usize = 8;

/// Kernel handle. Session handles and transfer-memory handles share this width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Handle(pub u32);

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
    /// Borrowed caller handles; sending does not change their ownership.
    pub copy: HandleList,
    /// C field `move`. Transport rejects these until receiver ownership exists.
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

/// `ipc_arg`. A range past the command bytes stops the process.
pub fn read_arg<'a>(request: &'a Request<'a>, offset: u32, len: u32) -> Result<&'a [u8], Error> {
    let start = offset as usize;
    let Some(end) = start.checked_add(len as usize) else {
        return Err(Error::Fatal("ipc: command argument beyond data"));
    };
    if end > request.data.len() {
        return Err(Error::Fatal("ipc: command argument beyond data"));
    }
    Ok(&request.data[start..end])
}

/// `ipc_out`. A reply past the 0x100-byte message stops the process.
pub fn write_out(response: &mut Response, bytes: &[u8]) -> Result<(), Error> {
    let Some(end) = response.data_size.checked_add(bytes.len()) else {
        return Err(Error::Fatal("ipc: response larger than message"));
    };
    if end > response.data.len() {
        return Err(Error::Fatal("ipc: response larger than message"));
    }
    response.data[response.data_size..end].copy_from_slice(bytes);
    response.data_size = end;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(data: &[u8]) -> Request<'_> {
        Request {
            kind: HipcKind::Request,
            command: 1,
            pid: None,
            copy: HandleList::default(),
            move_handles: HandleList::default(),
            x: BufferList::default(),
            a: BufferList::default(),
            b: BufferList::default(),
            w: BufferList::default(),
            c: BufferList::default(),
            data,
        }
    }

    #[test]
    fn arg_and_out_keep_the_c_bounds() {
        let raw = [1u8, 2, 3, 4];
        assert_eq!(read_arg(&request(&raw), 1, 2).unwrap(), &[2, 3]);
        assert!(read_arg(&request(&raw), 2, 3).is_err());
        let mut response = Response::default();
        write_out(&mut response, &[9, 8]).unwrap();
        assert_eq!(response.data_size, 2);
        assert_eq!(&response.data[..2], &[9, 8]);
    }
}
