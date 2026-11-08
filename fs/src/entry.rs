//! Guest `nn::fs::DirectoryEntry`.

use super::EntryKind;

/// The name occupies 769 bytes with a trailing NUL. `kind` is at 0x304 and
/// `size` at 0x308. The whole record is 0x310 bytes.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct DirectoryEntry {
    pub name: [u8; 769],
    pad0: [u8; 3],
    pub kind: EntryKind,
    pad1: [u8; 3],
    pub size: i64,
}

const _: () = {
    assert!(core::mem::size_of::<DirectoryEntry>() == 0x310);
    assert!(core::mem::offset_of!(DirectoryEntry, kind) == 0x304);
    assert!(core::mem::offset_of!(DirectoryEntry, size) == 0x308);
};

impl DirectoryEntry {
    pub const NAME_CAP: usize = 768;

    pub fn new(kind: EntryKind, size: i64) -> Self {
        Self {
            name: [0; 769],
            pad0: [0; 3],
            kind,
            pad1: [0; 3],
            size,
        }
    }

    pub fn set_name(&mut self, name: &[u8]) -> bool {
        if name.len() > Self::NAME_CAP || name.contains(&0) {
            return false;
        }
        self.name = [0; 769];
        self.name[..name.len()].copy_from_slice(name);
        true
    }

    pub fn name_bytes(&self) -> &[u8] {
        match self.name.iter().position(|byte| *byte == 0) {
            Some(end) => &self.name[..end],
            None => &self.name,
        }
    }
}

impl Default for DirectoryEntry {
    fn default() -> Self {
        Self::new(EntryKind::File, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_entry_name_stops_at_nul() {
        let mut entry = DirectoryEntry::new(EntryKind::Directory, 0);
        assert!(entry.set_name(b"slot"));
        assert_eq!(entry.name_bytes(), b"slot");
        assert!(!entry.set_name(&[b'a'; 769]));
        assert!(!entry.set_name(b"a\0b"));
    }
}
