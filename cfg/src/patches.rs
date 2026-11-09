//! Code-patch sets.
//!
//! The generator lifts both the original and the replacement at every patched
//! site. [`PatchTable::switch`] picks one when the site runs. This crate does
//! not embed `patches.h` and does not map guest memory. [`PatchTable::init`] is
//! a build with no sets. [`PatchTable::with_sets`] takes the generated table.
//! The caller reads image words and, after `Ok`, writes each replacement and
//! commits the 4 KiB page.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{Error, Result};
use crate::settings::Settings;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PatchId(u16);

impl PatchId {
    pub const fn from_index(index: u16) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u16 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatchSet {
    pub name: &'static str,
    pub env: &'static str,
    pub default_on: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageWord {
    pub address: u64,
    pub original: u32,
    pub replacement: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatchPage;

impl PatchPage {
    pub const BYTES: usize = 4096;
    pub const FRAME_RATIO: usize = 0;
    pub const FRAME_SECONDS: usize = 4;
    pub const FRAME_INTERVAL: usize = 8;
    pub const SCENE_SIZE: usize = 16;
    pub const OUTPUT_SIZE: usize = 32;
    pub const RENDERER_OR_DISPLAY: usize = 40;
    pub const SWAPCHAIN_SIZE: usize = 48;
    pub const ASPECT: usize = 56;
    pub const FOV_FACTOR: usize = 60;
}

#[derive(Debug)]
struct PatchInner {
    sets: Vec<PatchSet>,
    on: Vec<AtomicBool>,
    page: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct PatchShared {
    inner: Arc<PatchInner>,
}

impl PatchShared {
    pub(crate) fn id(&self, name: &str) -> Option<PatchId> {
        self.inner
            .sets
            .iter()
            .position(|set| set.name == name)
            .map(|index| PatchId(index as u16))
    }

    pub(crate) fn enabled(&self, id: PatchId) -> bool {
        self.inner
            .on
            .get(usize::from(id.0))
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    pub(crate) fn switch(&self, id: PatchId, on: bool) {
        if let Some(flag) = self.inner.on.get(usize::from(id.0)) {
            flag.store(on, Ordering::Relaxed);
        }
    }

    pub(crate) fn page(&self) -> Option<u64> {
        self.inner.page
    }
}

#[derive(Debug)]
pub struct PatchTable {
    shared: PatchShared,
}

impl PatchTable {
    pub fn init(settings: &Settings) -> Result<Self> {
        Self::with_sets(settings, &[], None, &[], |_| None)
    }

    pub fn with_sets(
        settings: &Settings,
        sets: &[PatchSet],
        page: Option<u64>,
        image: &[ImageWord],
        read_word: impl Fn(u64) -> Option<u32>,
    ) -> Result<Self> {
        for word in image {
            if read_word(word.address) != Some(word.original) {
                return Err(Error::ImageConflict {
                    address: word.address,
                });
            }
        }
        if sets.iter().any(|set| set.name == "oot_native1080") {
            settings.note_oot();
        }
        let page = if sets.is_empty() {
            None
        } else {
            Some(page.ok_or(Error::NoPatchPage)?)
        };
        let mut on = Vec::with_capacity(sets.len());
        for set in sets {
            on.push(AtomicBool::new(initial_on(settings, set)?));
        }
        Ok(Self {
            shared: PatchShared {
                inner: Arc::new(PatchInner {
                    sets: sets.to_vec(),
                    on,
                    page,
                }),
            },
        })
    }

    pub(crate) fn shared(&self) -> PatchShared {
        self.shared.clone()
    }

    pub fn id(&self, name: &str) -> Result<Option<PatchId>> {
        Ok(self.shared.id(name))
    }

    pub fn enabled(&self, id: PatchId) -> Result<bool> {
        Ok(self.shared.enabled(id))
    }

    pub fn disable(&mut self, id: PatchId) -> Result<()> {
        self.shared.switch(id, false);
        Ok(())
    }

    pub fn switch(&mut self, id: PatchId, on: bool) -> Result<()> {
        self.shared.switch(id, on);
        Ok(())
    }

    pub fn page(&self) -> Result<Option<u64>> {
        Ok(self.shared.page())
    }
}

fn initial_on(settings: &Settings, set: &PatchSet) -> Result<bool> {
    if settings.meta(set.env)?.is_some() {
        return settings.boolean(set.env);
    }
    Ok(match settings.get(set.env)? {
        Some(value) if !value.is_empty() => value != "0",
        _ => set.default_on,
    })
}
