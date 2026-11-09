use crate::*;
use kernel::{Handle as KHandle, Kernel};

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn set(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn cmif(kind: u32, command: u32, data: &[u8]) -> [u8; IPC_MSG_BYTES] {
    let mut bytes = [0; IPC_MSG_BYTES];
    set(&mut bytes, 0, kind);
    set(&mut bytes, 4, (8 + data.len().div_ceil(4)) as u32);
    set(&mut bytes, 16, 0x49434653);
    set(&mut bytes, 24, command);
    bytes[32..32 + data.len()].copy_from_slice(data);
    bytes
}

fn domain(object: u32, command: u8) -> [u8; IPC_MSG_BYTES] {
    let mut bytes = [0; IPC_MSG_BYTES];
    set(&mut bytes, 0, 4);
    set(&mut bytes, 4, 12);
    bytes[16] = command;
    bytes[18] = if command == 2 { 0 } else { 16 };
    set(&mut bytes, 20, object);
    set(&mut bytes, 32, 0x49434653);
    set(&mut bytes, 40, 9);
    bytes
}

fn echo(_: &Session, rq: &Request<'_>, rs: &mut Response) -> Result<(), Error> {
    if rq.command != 9 {
        return Err(Error::Unimplemented);
    }
    rs.result = ResultCode(0xD281);
    write_out(rs, &[1, 2, 3, 4])
}

fn export(_: &Session, rq: &Request<'_>, rs: &mut Response) -> Result<(), Error> {
    let handle = u32::from_le_bytes(read_arg(rq, 0, 4)?.try_into().unwrap());
    rs.move_handles.handles[0] = Handle(handle);
    rs.move_handles.len = 1;
    Ok(())
}

#[test]
fn domain_exports_retain_children_and_reject_invalid_handles() {
    let mut kernel = Kernel::new();
    let mut store = SessionStore::new();
    let root = store.session_new("export", export, &mut kernel).unwrap();
    let child = store.session_new("echo", echo, &mut kernel).unwrap();
    let mut convert = cmif(5, 0, &[]);
    store.send_sync(root, &mut convert, &mut kernel).unwrap();
    let mut send = domain(1, 1);
    send[18] = 20;
    set(&mut send, 4, 13);
    set(&mut send, 48, child.0);
    store.send_sync(root, &mut send, &mut kernel).unwrap();
    assert_eq!(word(&send, 16), 1); // Domain output object count.
    assert_eq!(word(&send, 48), 2); // New child object ID.
    assert!(
        kernel
            .handles
            .get(KHandle::from_raw(child.0))
            .unwrap()
            .is_none()
    );
    let mut request = domain(2, 1);
    store.send_sync(root, &mut request, &mut kernel).unwrap();
    assert_eq!(word(&request, 40), 0xD281);
    let mut close = domain(2, 2);
    store.send_sync(root, &mut close, &mut kernel).unwrap();
    assert_eq!(store.sessions_live(), 1);
    let mut dead = domain(2, 1);
    store.send_sync(root, &mut dead, &mut kernel).unwrap();
    assert_eq!(word(&dead, 40), ResultCode::BAD_HANDLE.0);
    let mut invalid = domain(1, 1);
    invalid[18] = 20;
    set(&mut invalid, 4, 13);
    set(&mut invalid, 48, 0x12345678);
    assert_eq!(
        store.send_sync(root, &mut invalid, &mut kernel),
        Err(Error::BadHandle)
    );
    kernel.close_handle(KHandle::from_raw(root.0));
    store.drain_closed(&mut kernel);
    assert_eq!(store.sessions_live(), 0);
}

#[test]
fn cmif_tipc_sm_and_distinct_kernel_sessions() {
    let mut kernel = Kernel::new();
    let mut store = SessionStore::new();
    store.register_service("echo", echo).unwrap();
    let sm = store.connect_to_named_port("sm:", &mut kernel).unwrap();
    let mut tipc = [0; IPC_MSG_BYTES];
    set(&mut tipc, 0, 17); // TIPC GetServiceHandle, command = type - 16.
    set(&mut tipc, 4, 2);
    tipc[8..12].copy_from_slice(b"echo");
    store.send_sync(sm, &mut tipc, &mut kernel).unwrap();
    let first = Handle(word(&tipc, 12));
    // special descriptor at 8, move handle at 12, result at 16.
    assert_ne!(word(&tipc, 12), 0);
    assert_eq!(word(&tipc, 16), 0);
    let mut get = cmif(4, 1, b"echo\0\0\0\0");
    store.send_sync(sm, &mut get, &mut kernel).unwrap();
    let second = Handle(word(&get, 12));
    assert_ne!(first, second);
    assert_ne!(first, sm);
    let mut request = cmif(4, 9, &[]);
    assert_eq!(
        store.send_sync(first, &mut request, &mut kernel),
        Ok(ResultCode::OK)
    );
    assert_eq!(word(&request, 16), 0x4f434653);
    assert_eq!(word(&request, 24), 0xD281);
    assert_eq!(&request[32..36], &[1, 2, 3, 4]);
    let mut unknown = cmif(4, 100, &[]);
    assert_eq!(
        store.send_sync(second, &mut unknown, &mut kernel),
        Err(Error::UnknownCommand {
            service: "echo",
            command: 100
        })
    );
    let mut unknown = cmif(4, 1, b"audren:u");
    assert_eq!(
        store.send_sync(sm, &mut unknown, &mut kernel),
        Err(Error::UnknownService(
            ServiceName::parse("audren:u").unwrap()
        ))
    );
    assert_eq!(
        store.send_sync(Handle(0), &mut request, &mut kernel),
        Ok(ResultCode::BAD_HANDLE)
    );
}

#[test]
fn clones_share_domain_but_copy_is_independent_and_close_releases() {
    let mut kernel = Kernel::new();
    let mut store = SessionStore::new();
    let handle = store.session_new("echo", echo, &mut kernel).unwrap();
    let mut convert = cmif(5, 0, &[]);
    store.send_sync(handle, &mut convert, &mut kernel).unwrap();
    assert_eq!(word(&convert, 32), 1);
    let mut clone = cmif(5, 2, &[]);
    store.send_sync(handle, &mut clone, &mut kernel).unwrap();
    let clone = Handle(word(&clone, 12));
    assert_ne!(clone, handle);
    assert_eq!(store.sessions_live(), 1);
    let mut copy = cmif(5, 1, &1u32.to_le_bytes());
    store.send_sync(handle, &mut copy, &mut kernel).unwrap();
    let copy = Handle(word(&copy, 12));
    assert_eq!(store.sessions_live(), 2);
    let mut close_root = domain(1, 2);
    store
        .send_sync(clone, &mut close_root, &mut kernel)
        .unwrap();
    let mut dead_root = domain(1, 1);
    store
        .send_sync(handle, &mut dead_root, &mut kernel)
        .unwrap();
    assert_eq!(word(&dead_root, 40), ResultCode::BAD_HANDLE.0);
    let mut still_live = cmif(4, 9, &[]);
    store.send_sync(copy, &mut still_live, &mut kernel).unwrap();
    assert_eq!(word(&still_live, 24), 0xD281);
    kernel.close_handle(KHandle::from_raw(handle.0));
    kernel.close_handle(KHandle::from_raw(clone.0));
    store.drain_closed(&mut kernel);
    assert_eq!(store.sessions_live(), 2); // copy retains its backing object.
    kernel.close_handle(KHandle::from_raw(copy.0));
    store.drain_closed(&mut kernel);
    assert_eq!(store.sessions_live(), 0);
    assert_eq!(store.sessions_released(), 2);
}

#[test]
fn transfer_table_is_typed_and_released_by_kernel_close() {
    let mut kernel = Kernel::new();
    let mut store = SessionStore::new();
    let memory = TransferMemory {
        addr: 0x10000,
        size: 0x2000,
        perm: 3,
    };
    let handle = store.create_transfer_memory(memory, &mut kernel).unwrap();
    assert_eq!(store.transfer_memory(handle, &kernel), Ok(&memory));
    let mut bytes = cmif(4, 0, &[]);
    assert_eq!(
        store.send_sync(handle, &mut bytes, &mut kernel),
        Ok(ResultCode::BAD_HANDLE)
    );
    kernel.close_handle(KHandle::from_raw(handle.0));
    store.drain_closed(&mut kernel);
    assert_eq!(
        store.transfer_memory(handle, &kernel),
        Err(Error::BadHandle)
    );
    assert!(
        store
            .create_transfer_memory(TransferMemory { size: 1, ..memory }, &mut kernel)
            .is_err()
    );
}
