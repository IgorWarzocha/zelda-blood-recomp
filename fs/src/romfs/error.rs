//! Why a RomFS image could not be loaded.

use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadError {
    IndexSize,
    IndexDigest,
    IndexFormat,
    IndexLayout,
    ImageMissing,
    ImageSize,
    ImageDigest,
    ImageChanged,
    Manifest,
    OverlayPath,
    OverlayMissing,
    OverlaySize,
    OverlayDigest,
    OverlayOriginal,
    OverlayDuplicate,
    OverlayAdded,
    /// `index.json` is missing or unreadable.
    PreparedMissing,
    /// `index.json` is not a verified file list for the image.
    PreparedManifest,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LoadError::IndexSize => "RomFS index has an unexpected size",
            LoadError::IndexDigest => "RomFS index digest does not match",
            LoadError::IndexFormat => "RomFS index format is not TOTKRFS1",
            LoadError::IndexLayout => "RomFS index layout is inconsistent",
            LoadError::ImageMissing => "RomFS image is missing",
            LoadError::ImageSize => "RomFS image size does not match the index",
            LoadError::ImageDigest => "RomFS image digest does not match",
            LoadError::ImageChanged => "RomFS image changed while it was checked",
            LoadError::Manifest => "RomFS overlay manifest is unreadable",
            LoadError::OverlayPath => "RomFS overlay path is not relative",
            LoadError::OverlayMissing => "RomFS overlay names a file the index lacks",
            LoadError::OverlaySize => "RomFS overlay size does not match its manifest",
            LoadError::OverlayDigest => "RomFS overlay digest does not match its manifest",
            LoadError::OverlayOriginal => "RomFS overlay original digest does not match",
            LoadError::OverlayDuplicate => "RomFS overlays replace the same file",
            LoadError::OverlayAdded => "RomFS overlay adds a path the index already has",
            LoadError::PreparedMissing => "prepared RomFS index.json is missing",
            LoadError::PreparedManifest => "prepared RomFS index.json is not a verified file list",
        })
    }
}

impl std::error::Error for LoadError {}
