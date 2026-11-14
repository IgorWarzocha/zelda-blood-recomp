//! Immediate pushes own captured bytes; deferred pushes retain their source.
use crate::{CommandBuffer, record::GuestAddr};

pub(super) fn emit(command: &mut CommandBuffer, name: &str, x: &[u64; 32], bytes: &[u8]) {
    let compute = name.contains("Compute");
    let deferred = name.ends_with("Deferred");
    let size = (x[3] as u32).min(256);
    if deferred {
        command.push_constants_deferred(
            compute,
            x[1] as i32,
            x[2] as i32,
            GuestAddr::new(x[4]),
            size,
        );
    } else {
        command.push_constants(compute, x[1] as i32, x[2] as i32, bytes);
    }
}
