//! The sole foreign boundary; buffers are copied before releasing the C++ result.
#![allow(unsafe_code)]

use super::Error;

#[repr(C)]
#[derive(Default)]
struct ResultBuffer {
    instructions: *mut u64,
    instruction_count: usize,
    offsets: *mut u32,
    offset_count: usize,
    error_offset: usize,
}

unsafe extern "C" {
    fn zelda_ampere_lower(code: *const u8, size: usize, kind: u32, out: *mut ResultBuffer) -> i32;
    fn zelda_ampere_free(out: *mut ResultBuffer);
}

pub(super) fn lower(code: &[u8], kind: u32) -> Result<(Vec<u64>, Vec<u32>), Error> {
    let mut result = ResultBuffer::default();
    let ok = unsafe { zelda_ampere_lower(code.as_ptr(), code.len(), kind, &mut result) };
    if ok == 0 {
        return Err(Error::Instruction {
            offset: result.error_offset,
        });
    }
    let instructions = if result.instruction_count == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(result.instructions, result.instruction_count) }
            .to_vec()
    };
    let offsets = if result.offset_count == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(result.offsets, result.offset_count) }.to_vec()
    };
    unsafe { zelda_ampere_free(&mut result) };
    Ok((instructions, offsets))
}
