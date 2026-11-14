//! Handles copied at record time, including Deferred's initial operand image.
use crate::record::*;

pub(super) fn decode(name: &str, x: &[u64; 32], bytes: &[u8]) -> Body {
    let mut handles = [0; 32];
    for (handle, bytes) in handles.iter_mut().zip(bytes.chunks_exact(8)) {
        *handle = u64::from_le_bytes(bytes.try_into().unwrap());
    }
    let record = BindHandles {
        stage: x[1] as i32,
        first: x[2] as i32,
        count: x[3] as i32,
        handles: if name.ends_with("Deferred") {
            Operand::Deferred {
                source: GuestAddr::new(x[4]),
                captured: handles,
            }
        } else {
            Operand::Immediate(handles)
        },
    };
    if name.contains("Images") {
        Body::BindImg(record)
    } else if name.contains("Samplers") {
        Body::BindSamp(record)
    } else {
        Body::BindTex(record)
    }
}
