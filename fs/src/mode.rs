//! Guest open and directory modes.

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
}
