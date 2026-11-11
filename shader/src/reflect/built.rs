//! Descriptor while reflection is still checking it.

use crate::types::Resource;

pub(crate) struct Built {
    pub binding: u16,
    pub slot: i16,
    pub sampler_type: u16,
    pub format: u8,
    pub flags: u8,
    pub cbuf_slot: i8,
    pub handle: u16,
    pub count: u16,
    pub separate: bool,
    pub native_table: u8,
    pub native_view_binding: u16,
    pub native_word_code: Vec<u32>,
    pub native_byte_mask: u32,
    pub native_byte_residue: u32,
    pub pointer_offsets: Vec<u32>,
    pub pointer_bad: bool,
}

impl Built {
    pub(crate) fn into_resource(self) -> Resource {
        Resource {
            set: 0,
            binding: self.binding,
            slot: self.slot,
            sampler_type: self.sampler_type,
            format: self.format,
            flags: self.flags,
            cbuf_slot: self.cbuf_slot,
            handle: self.handle,
            count: self.count,
            separate: self.separate,
            native_table: self.native_table,
            native_view_binding: self.native_view_binding,
            native_word_code: self.native_word_code,
            native_byte_mask: self.native_byte_mask,
            native_byte_residue: self.native_byte_residue,
            pointer_offsets: self.pointer_offsets,
        }
    }

    pub(crate) fn pointer_count(&self) -> u32 {
        if self.pointer_bad {
            255
        } else {
            self.pointer_offsets.len() as u32
        }
    }
}
