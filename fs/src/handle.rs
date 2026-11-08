//! Guest file and directory handles. The high 32 bits select the table.

/// Guest file or directory handle.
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
