//! Buffer ranges are copied at record time, including Deferred entry points.
use crate::{CommandBuffer, record::*};

pub(super) fn emit(command: &mut CommandBuffer, name: &str, x: &[u64; 32], bytes: &[u8]) {
    let first = x[2] as i32 as usize;
    for (index, range) in bytes.chunks_exact(16).enumerate() {
        let binding = BindBuffer {
            stage: x[1] as i32,
            index: (first + index) as i32,
            address: GuestAddr::new(u64::from_le_bytes(range[..8].try_into().unwrap())),
            size: u64::from_le_bytes(range[8..].try_into().unwrap()),
        };
        command.emit(if name.contains("Uniform") {
            Body::BindUbo(binding)
        } else {
            Body::BindSsbo(binding)
        });
    }
}
