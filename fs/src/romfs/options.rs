//! Caller-supplied RomFS load inputs. Nothing here reads the game tree.

use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexExpectation {
    pub file_count: u64,
    pub image_size: u64,
}

/// Where patch overlays come from. `Unset` looks beside the index directory.
#[derive(Clone, Copy, Debug)]
pub enum Patches<'a> {
    Unset,
    Disabled,
    Dir(&'a Path),
}

pub struct LoadOptions<'a> {
    pub index: &'a [u8],
    pub image: &'a Path,
    pub expected: &'a IndexExpectation,
    pub index_dir: Option<&'a Path>,
    pub patches: Patches<'a>,
    pub mods: Option<&'a Path>,
    pub wide: Option<(u32, u32)>,
    pub want_xbox: bool,
}

impl<'a> LoadOptions<'a> {
    pub fn image_only(index: &'a [u8], image: &'a Path, expected: &'a IndexExpectation) -> Self {
        Self {
            index,
            image,
            expected,
            index_dir: None,
            patches: Patches::Disabled,
            mods: None,
            wide: None,
            want_xbox: false,
        }
    }
}
