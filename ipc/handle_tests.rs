use crate::*;
use kernel::{Handle as KHandle, Kernel};

fn set(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn request(kind: u32, copies: &[Handle], moves: &[Handle]) -> [u8; IPC_MSG_BYTES] {
    let mut bytes = [0; IPC_MSG_BYTES];
    set(&mut bytes, 0, kind);
    set(
        &mut bytes,
        8,
        (copies.len() as u32) << 1 | (moves.len() as u32) << 5,
    );
    let mut pos = 12;
    for handle in copies.iter().chain(moves) {
        set(&mut bytes, pos, handle.0);
        pos += 4;
    }
    let raw_start = pos;
    if kind == 4 {
        pos = pos.next_multiple_of(16);
        set(&mut bytes, pos, 0x49434653);
        set(&mut bytes, pos + 8, 9);
        pos += 16;
    }
    set(&mut bytes, 4, 1 << 31 | ((pos - raw_start) / 4) as u32);
    bytes
}

fn unreachable_handler(_: &Session, _: &Request<'_>, _: &mut Response) -> Result<(), Error> {
    panic!("invalid/unsupported handle request reached service");
}

fn borrow(_: &Session, rq: &Request<'_>, rs: &mut Response) -> Result<(), Error> {
    assert_eq!(rq.copy.len, 1);
    rs.result = ResultCode(0xD281);
    Ok(())
}

#[test]
fn request_moves_fail_before_dispatch_without_consuming_objects() {
    for kind in [4, 25] {
        let mut kernel = Kernel::new();
        let mut store = SessionStore::new();
        let root = store
            .session_new("root", unreachable_handler, &mut kernel)
            .unwrap();
        let child = store.session_new("child", borrow, &mut kernel).unwrap();
        let memory = TransferMemory {
            addr: 0x10000,
            size: 0x1000,
            perm: 3,
        };
        let transfer = store.create_transfer_memory(memory, &mut kernel).unwrap();
        for moved in [child, transfer, root] {
            let mut message = request(kind, &[], &[moved]);
            let original = message;
            assert_eq!(
                store.send_sync(root, &mut message, &mut kernel),
                Err(Error::UnsupportedRequestMoves)
            );
            assert_eq!(message, original);
            assert!(
                kernel
                    .handles
                    .get(KHandle::from_raw(moved.0))
                    .unwrap()
                    .is_some()
            );
            assert_eq!(store.sessions_live(), 2);
            assert_eq!(store.sessions_released(), 0);
            assert_eq!(store.transfer_memory(transfer, &kernel), Ok(&memory));
        }
        for handle in [child, transfer, root] {
            kernel.close_handle(KHandle::from_raw(handle.0));
        }
        store.drain_closed(&mut kernel);
        assert_eq!(store.sessions_live(), 0);
        assert_eq!(store.sessions_released(), 2);
        assert_eq!(
            store.transfer_memory(transfer, &kernel),
            Err(Error::BadHandle)
        );
    }
}

#[test]
fn copied_handles_are_borrowed_until_the_caller_closes_them() {
    for kind in [4, 25] {
        let mut kernel = Kernel::new();
        let mut store = SessionStore::new();
        let root = store.session_new("borrow", borrow, &mut kernel).unwrap();
        let child = store
            .session_new("child", unreachable_handler, &mut kernel)
            .unwrap();
        let mut message = request(kind, &[child], &[]);
        assert_eq!(
            store.send_sync(root, &mut message, &mut kernel),
            Ok(ResultCode::OK)
        );
        assert!(
            kernel
                .handles
                .get(KHandle::from_raw(child.0))
                .unwrap()
                .is_some()
        );
        assert_eq!(store.sessions_live(), 2);
        assert_eq!(store.sessions_released(), 0);
        kernel.close_handle(KHandle::from_raw(child.0));
        store.drain_closed(&mut kernel);
        assert_eq!(store.sessions_live(), 1);
        assert_eq!(store.sessions_released(), 1);
        let mut stale = request(kind, &[child], &[]);
        assert_eq!(
            store.send_sync(root, &mut stale, &mut kernel),
            Ok(ResultCode::BAD_HANDLE)
        );
    }
}

#[test]
fn duplicate_and_invalid_moves_do_not_dispatch_or_consume_handles() {
    let mut kernel = Kernel::new();
    let mut store = SessionStore::new();
    let root = store
        .session_new("root", unreachable_handler, &mut kernel)
        .unwrap();
    let child = store
        .session_new("child", unreachable_handler, &mut kernel)
        .unwrap();
    for kind in [4, 25] {
        for (copies, moves) in [(vec![child], vec![child]), (vec![], vec![child, child])] {
            let mut message = request(kind, &copies, &moves);
            assert_eq!(
                store.send_sync(root, &mut message, &mut kernel),
                Err(Error::Malformed("duplicate moved handle"))
            );
        }
        let mut invalid = request(kind, &[], &[Handle(0)]);
        assert_eq!(
            store.send_sync(root, &mut invalid, &mut kernel),
            Ok(ResultCode::BAD_HANDLE)
        );
    }
    assert!(
        kernel
            .handles
            .get(KHandle::from_raw(child.0))
            .unwrap()
            .is_some()
    );
    assert_eq!(store.sessions_live(), 2);
    assert_eq!(store.sessions_released(), 0);
}

#[test]
fn response_copy_move_overlap_is_rejected_without_consuming_handle() {
    fn overlap(_: &Session, rq: &Request<'_>, rs: &mut Response) -> Result<(), Error> {
        rs.copy = rq.copy;
        rs.move_handles = rq.copy;
        Ok(())
    }
    let mut kernel = Kernel::new();
    let mut store = SessionStore::new();
    let root = store.session_new("overlap", overlap, &mut kernel).unwrap();
    let child = store
        .session_new("child", unreachable_handler, &mut kernel)
        .unwrap();
    let mut message = request(4, &[child], &[]);
    assert_eq!(
        store.send_sync(root, &mut message, &mut kernel),
        Err(Error::Malformed("duplicate moved handle"))
    );
    assert!(
        kernel
            .handles
            .get(KHandle::from_raw(child.0))
            .unwrap()
            .is_some()
    );
    kernel.close_handle(KHandle::from_raw(child.0));
    store.drain_closed(&mut kernel);
    assert_eq!(store.sessions_live(), 1);
    assert_eq!(store.sessions_released(), 1);
}
