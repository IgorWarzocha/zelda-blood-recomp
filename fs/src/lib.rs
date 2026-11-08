//! Host filesystem, read-only RomFS, and journaled save transactions.
//!
//! Guest `nn::fs` codes, open modes, directory entries, and handle spaces follow
//! `runtime/fs.h` (MacNativeGames, MIT). [`host`] owns profile mounts, [`romfs`]
//! owns the image index and overlays, and [`save`] owns the Commit journal.
//! Nothing here opens the game image, save files, or a commit thread.

pub mod host;
pub mod romfs;
pub mod save;

/// Guest `nn::fs` result. Zero is success. Unknown codes stay intact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FsResult(u32);

impl FsResult {
    pub const SUCCESS: Self = Self(0);
    pub const PATH_NOT_FOUND: Self = Self(0x202);
    pub const ALREADY_EXISTS: Self = Self(0x402);
    pub const NOT_EMPTY: Self = Self(0x1002);
    /// RomFS open with any mode other than read.
    pub const UNSUPPORTED_OPEN: Self = Self(0x6402);
    /// RomFS rejected a handle, offset, or argument.
    pub const INVALID: Self = Self(0xe402);
    pub const TARGET_NOT_FOUND: Self = Self(0x7d402);
    pub const INVALID_ARGUMENT: Self = Self(0x2ee202);
    pub const INVALID_PATH: Self = Self(0x2ee602);
    pub const OPEN_MODE: Self = Self(0x307402);
    pub const APPEND_REQUIRED: Self = Self(0x2f5e02);

    pub const fn from_code(code: u32) -> Self {
        Self(code)
    }

    pub const fn code(self) -> u32 {
        self.0
    }

    pub const fn is_success(self) -> bool {
        self.0 == 0
    }
}

/// A scaffold operation that would touch storage, the image, or a commit thread.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallError {
    Guest(FsResult),
    Unimplemented,
}

/// `nn::fs::OpenMode`. Bits outside read, write, and append are rejected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenMode(u32);

impl OpenMode {
    pub const READ: Self = Self(1);
    pub const WRITE: Self = Self(2);
    pub const APPEND: Self = Self(4);

    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & (Self::READ.0 | Self::WRITE.0) == 0 || bits & !7 != 0 {
            None
        } else {
            Some(Self(bits))
        }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// RomFS accepts this and no other mode.
    pub const fn is_read_only(self) -> bool {
        self.0 == Self::READ.0
    }
}

/// `nn::fs::OpenDirectoryMode`, including the host `FS_DIR_NO_FILE_SIZE` flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectoryMode(u32);

impl DirectoryMode {
    pub const DIRECTORIES: u32 = 1;
    pub const FILES: u32 = 2;
    pub const NO_FILE_SIZE: u32 = 0x8000_0000;

    pub const fn from_bits(mode: u32) -> Option<Self> {
        if mode & 3 != 0 && mode & !(3 | Self::NO_FILE_SIZE) == 0 {
            Some(Self(mode))
        } else {
            None
        }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn lists_directories(self) -> bool {
        self.0 & Self::DIRECTORIES != 0
    }

    pub const fn lists_files(self) -> bool {
        self.0 & Self::FILES != 0
    }

    pub const fn omits_file_size(self) -> bool {
        self.0 & Self::NO_FILE_SIZE != 0
    }
}

/// `nn::fs::DirectoryEntryType`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i8)]
pub enum EntryKind {
    Directory = 0,
    File = 1,
}

/// Guest `nn::fs::DirectoryEntry`. The name occupies 769 bytes with a trailing NUL.
/// `kind` is at 0x304 and `size` at 0x308. The whole record is 0x310 bytes.
/// Names longer than 768 bytes are not representable.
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

/// Guest `nn::fs::WriteOption`. Bit 0 (`Flush`) asks for a durable write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WriteOption(i32);

impl WriteOption {
    pub const FLUSH: Self = Self(1);

    pub const fn from_bits(bits: i32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> i32 {
        self.0
    }

    pub const fn flush(self) -> bool {
        self.0 & 1 != 0
    }
}

/// Guest file or directory handle. The high 32 bits select the table.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Handle(u64);

impl Handle {
    pub const ROMFS_FILE_BASE: u64 = 0x1_0000_0000;
    pub const HOST_FILE_BASE: u64 = 0x2_0000_0000;
    pub const HOST_DIRECTORY_BASE: u64 = 0x3_0000_0000;
    pub const ROMFS_DIRECTORY_BASE: u64 = 0x4_0000_0000;

    /// RomFS file slots. Slot 0 is never issued.
    pub const ROMFS_FILE_SLOTS: u64 = 65536;
    pub const ROMFS_DIRECTORY_SLOTS: u64 = 256;
    pub const HOST_FILE_SLOTS: u64 = 1024;
    pub const HOST_DIRECTORY_SLOTS: u64 = 256;

    pub const fn raw(self) -> u64 {
        self.0
    }

    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn classify(self) -> Option<HandleClass> {
        let handle = self.0;
        if handle > Self::ROMFS_FILE_BASE && handle < Self::ROMFS_FILE_BASE + Self::ROMFS_FILE_SLOTS
        {
            Some(HandleClass::RomfsFile {
                slot: (handle - Self::ROMFS_FILE_BASE) as u32,
            })
        } else if handle >= Self::HOST_FILE_BASE
            && handle < Self::HOST_FILE_BASE + Self::HOST_FILE_SLOTS
        {
            Some(HandleClass::HostFile {
                slot: (handle - Self::HOST_FILE_BASE) as u32,
            })
        } else if handle >= Self::HOST_DIRECTORY_BASE
            && handle < Self::HOST_DIRECTORY_BASE + Self::HOST_DIRECTORY_SLOTS
        {
            Some(HandleClass::HostDirectory {
                slot: (handle - Self::HOST_DIRECTORY_BASE) as u32,
            })
        } else if handle >= Self::ROMFS_DIRECTORY_BASE
            && handle < Self::ROMFS_DIRECTORY_BASE + Self::ROMFS_DIRECTORY_SLOTS
        {
            Some(HandleClass::RomfsDirectory {
                slot: (handle - Self::ROMFS_DIRECTORY_BASE) as u32,
            })
        } else {
            None
        }
    }

    pub const fn is_romfs_file(self) -> bool {
        matches!(self.classify(), Some(HandleClass::RomfsFile { .. }))
    }

    pub const fn is_romfs_directory(self) -> bool {
        matches!(self.classify(), Some(HandleClass::RomfsDirectory { .. }))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandleClass {
    RomfsFile { slot: u32 },
    HostFile { slot: u32 },
    HostDirectory { slot: u32 },
    RomfsDirectory { slot: u32 },
}

/// `nn::account::Uid` as two little-endian words. Save directories print high, then low.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct AccountUid {
    pub low: u64,
    pub high: u64,
}

impl AccountUid {
    pub fn directory_name(self) -> String {
        format!("{:016x}{:016x}", self.high, self.low)
    }
}

/// `nn::ApplicationId`, passed in one register.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ApplicationId(pub u64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_mode_rejects_empty_and_unknown_bits() {
        assert!(OpenMode::from_bits(0).is_none());
        assert!(OpenMode::from_bits(4).is_none());
        assert!(OpenMode::from_bits(8).is_none());
        let mode = OpenMode::from_bits(OpenMode::READ.bits() | OpenMode::WRITE.bits()).unwrap();
        assert!(mode.contains(OpenMode::WRITE));
        assert!(OpenMode::READ.is_read_only());
        assert!(!mode.is_read_only());
    }

    #[test]
    fn directory_mode_keeps_only_known_bits() {
        assert!(DirectoryMode::from_bits(0).is_none());
        assert!(DirectoryMode::from_bits(4).is_none());
        let mode =
            DirectoryMode::from_bits(DirectoryMode::FILES | DirectoryMode::NO_FILE_SIZE).unwrap();
        assert!(mode.lists_files());
        assert!(!mode.lists_directories());
        assert!(mode.omits_file_size());
    }

    #[test]
    fn handles_use_the_guest_ranges() {
        assert_eq!(
            Handle::from_raw(Handle::ROMFS_FILE_BASE).classify(),
            None,
            "RomFS file slot 0 is not a handle"
        );
        assert_eq!(
            Handle::from_raw(Handle::ROMFS_FILE_BASE + 1).classify(),
            Some(HandleClass::RomfsFile { slot: 1 })
        );
        assert_eq!(
            Handle::from_raw(Handle::ROMFS_FILE_BASE + Handle::ROMFS_FILE_SLOTS).classify(),
            None
        );
        assert_eq!(
            Handle::from_raw(Handle::HOST_FILE_BASE).classify(),
            Some(HandleClass::HostFile { slot: 0 })
        );
        assert_eq!(
            Handle::from_raw(Handle::HOST_DIRECTORY_BASE + 255).classify(),
            Some(HandleClass::HostDirectory { slot: 255 })
        );
        assert_eq!(
            Handle::from_raw(Handle::ROMFS_DIRECTORY_BASE).classify(),
            Some(HandleClass::RomfsDirectory { slot: 0 })
        );
    }

    #[test]
    fn directory_entry_name_stops_at_nul() {
        let mut entry = DirectoryEntry::new(EntryKind::Directory, 0);
        assert!(entry.set_name(b"slot"));
        assert_eq!(entry.name_bytes(), b"slot");
        assert!(!entry.set_name(&[b'a'; 769]));
        assert!(!entry.set_name(b"a\0b"));
    }

    #[test]
    fn save_directory_prints_high_then_low() {
        let uid = AccountUid {
            low: 0x11,
            high: 0x22,
        };
        assert_eq!(uid.directory_name(), "00000000000000220000000000000011");
    }
}
