use crate::*;

fn put(bytes: &mut [u8], index: usize, value: u32) {
    bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn tipc_pid_handles_and_all_descriptor_classes() {
    let mut bytes = [0; IPC_MSG_BYTES];
    put(&mut bytes, 0, 25 | 1 << 16 | 1 << 20 | 1 << 24 | 1 << 28);
    put(&mut bytes, 1, 1 << 31 | 2 << 10 | 2);
    put(&mut bytes, 2, 1 | 1 << 1 | 1 << 5);
    put(&mut bytes, 3, 0x76543210);
    put(&mut bytes, 4, 0xfedcba98);
    put(&mut bytes, 5, 0x1001);
    put(&mut bytes, 6, 0x1002);
    put(&mut bytes, 7, 0x20 << 16 | 3 << 12 | 2 << 6 | 5);
    put(&mut bytes, 8, 0x12345678);
    for i in 0..3 {
        put(&mut bytes, 9 + i * 3, 0x100 + i as u32);
        put(&mut bytes, 10 + i * 3, 0x2000 + i as u32);
        put(&mut bytes, 11 + i * 3, 3 << 28 | 2 << 24 | 1 << 2);
    }
    put(&mut bytes, 18, 0x11223344);
    put(&mut bytes, 19, 0x55667788);
    put(&mut bytes, 20, 0xaabbccdd);
    put(&mut bytes, 21, 0x80 << 16 | 0x34);
    let frame = parse_message(&bytes, false).unwrap();
    let rq = frame.request;
    assert_eq!(rq.command, 9);
    assert_eq!(rq.pid, Some(0xfedcba9876543210));
    assert_eq!(rq.copy.handles[0], Handle(0x1001));
    assert_eq!(rq.move_handles.handles[0], Handle(0x1002));
    assert_eq!(
        rq.x.buffers[0],
        Buffer {
            addr: 0x2312345678,
            size: 0x20,
            index: 5
        }
    );
    assert_eq!(
        rq.a.buffers[0],
        Buffer {
            addr: 0x1300002000,
            size: 0x200000100,
            index: 0
        }
    );
    assert_eq!(rq.b.buffers[0].size, 0x200000101);
    assert_eq!(rq.w.buffers[0].size, 0x200000102);
    assert_eq!(
        rq.c.buffers[0],
        Buffer {
            addr: 0x34aabbccdd,
            size: 0x80,
            index: 0
        }
    );
    assert_eq!(rq.data, &[0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55]);
}

#[test]
fn malformed_frames_and_response_overflow_are_rejected() {
    let mut bytes = [0; IPC_MSG_BYTES];
    put(&mut bytes, 0, 4);
    put(&mut bytes, 1, 8);
    put(&mut bytes, 4, 0x49434653);
    assert!(parse_message(&bytes, false).is_ok());
    for len in 0..40 {
        assert!(parse_message(&bytes[..len], false).is_err());
    }
    put(&mut bytes, 1, 0x3ff);
    assert!(parse_message(&bytes, false).is_err());
    put(&mut bytes, 1, 8);
    put(&mut bytes, 0, 4 | 9 << 16);
    assert!(parse_message(&bytes, false).is_err());
    put(&mut bytes, 0, 4);
    put(&mut bytes, 4, 0);
    assert!(parse_message(&bytes, false).is_err()); // No magic-word-zero success.
    put(&mut bytes, 4, 0x49434653);
    assert!(parse_message(&bytes, true).is_err()); // Not a domain header.
    put(&mut bytes, 1, 1 << 31);
    put(&mut bytes, 2, 9 << 1);
    assert!(parse_message(&bytes, false).is_err());
    let mut response = Response::default();
    response.data_size = 256;
    let before = bytes;
    assert!(encode_response(&mut bytes, false, &response, None).is_err());
    assert_eq!(bytes, before);
    response.data_size = 0;
    response.copy.len = 9;
    assert!(encode_response(&mut bytes, true, &response, None).is_err());
    let name = ServiceName::parse("audren:u").unwrap();
    assert!(format!("{:?}", Error::UnknownService(name)).contains("audren:u"));
    let mut descriptor = [0; IPC_MSG_BYTES];
    put(&mut descriptor, 0, 16 | 1 << 16);
    put(&mut descriptor, 2, 1 << 16 | 8 << 6); // X buffer starts at 2^39.
    assert!(parse_message(&descriptor, false).is_err());
    put(&mut descriptor, 2, 0x20 << 16 | 7 << 6 | 15 << 12);
    put(&mut descriptor, 3, 0xfffffff0); // Range crosses the address-space limit.
    assert!(parse_message(&descriptor, false).is_err());
}

#[test]
fn response_pointer_and_domain_object_layout() {
    let mut bytes = [0; IPC_MSG_BYTES];
    let mut response = Response::default();
    response.result = ResultCode(0xD281);
    response.c_out.len = 1;
    response.c_out.buffers[0] = Buffer {
        addr: 0x2312345678,
        size: 32,
        index: 5,
    };
    write_out(&mut response, &[1, 2, 3]).unwrap();
    encode_response(&mut bytes, false, &response, Some(&[2, 3])).unwrap();
    assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 2);
    assert_eq!(&bytes[32..36], b"SFCO");
    assert_eq!(&bytes[48..51], &[1, 2, 3]);
    assert_eq!(&bytes[52..60], &[2, 0, 0, 0, 3, 0, 0, 0]);
    assert_eq!(
        u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
        32 << 16 | 3 << 12 | 2 << 6 | 5
    );
}
