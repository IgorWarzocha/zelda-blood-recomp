//! Stable device tables retain scalar operands, never current guest input leases.
use super::super::{outputs::cohort, regions::Entry};
use crate::{Error, commands::Op, context::Context, generated::storage::Storage};
use ash::vk;
use std::sync::Arc;

pub(super) enum Patch {
    Report {
        entry: usize,
        word: usize,
    },
    Compare {
        entry: usize,
        word: usize,
        mirror: u64,
    },
    Gate {
        entry: usize,
        word: usize,
        mirror: u64,
    },
}

pub(super) struct Table {
    storage: Storage,
    words: Vec<u64>,
    bytes: Vec<u8>,
    previous: Vec<u8>,
    patches: Vec<Patch>,
    cohort: Option<cohort::Plan>,
}

impl Table {
    pub fn new(ctx: &Arc<Context>, words: &[u64], patches: Vec<Patch>) -> Result<Self, Error> {
        Self::capture(ctx, words.to_vec(), patches, None)
    }

    pub fn reports(
        ctx: &Arc<Context>,
        mut words: Vec<u64>,
        patches: Vec<Patch>,
        count: usize,
    ) -> Result<Self, Error> {
        let cohort = cohort::Plan::append(&mut words, count);
        Self::capture(ctx, words, patches, cohort)
    }

    fn capture(
        ctx: &Arc<Context>,
        words: Vec<u64>,
        patches: Vec<Patch>,
        cohort: Option<cohort::Plan>,
    ) -> Result<Self, Error> {
        let bytes = words
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect::<Vec<_>>();
        let mut storage = Storage::new(ctx, 16 + bytes.len() as u64, None)?;
        let mut previous = Vec::new();
        storage.write_changed(&bytes, 8, &mut previous)?;
        Ok(Self {
            storage,
            words,
            bytes,
            previous,
            patches,
            cohort,
        })
    }

    pub fn address(&self) -> u64 {
        self.storage.address + 16
    }
    pub fn input_bytes(&self) -> u64 {
        self.bytes.len() as u64
    }
    pub fn bytes(&self) -> u64 {
        self.storage.leased_bytes()
            + (self.words.capacity() * 8 + self.bytes.capacity() + self.previous.capacity()) as u64
            + (self.patches.capacity() * std::mem::size_of::<Patch>()) as u64
            + self.cohort.as_ref().map_or(0, cohort::Plan::bytes)
    }

    pub fn cohort_work(&self) -> [u64; 3] {
        self.cohort
            .as_ref()
            .map_or([0; 3], |plan| plan.work(&self.words))
    }

    pub fn update(&mut self, entries: &[Entry<'_>]) -> Result<[u64; 2], Error> {
        let mut reports_changed = false;
        for patch in &self.patches {
            match *patch {
                Patch::Report { entry, word } => {
                    let (Op::Timestamp(report) | Op::SampleReport(_, report)) = entries[entry].op
                    else {
                        return Err(Error::Invalid("retained report position"));
                    };
                    let address = report.dst.buffer.address + report.dst.offset;
                    reports_changed |= self.words[word] != address;
                    self.words[word] = address;
                }
                Patch::Compare {
                    entry,
                    word,
                    mirror,
                } => {
                    let Op::Compare(comparison) = entries[entry].op else {
                        return Err(Error::Invalid("retained predicate position"));
                    };
                    self.words[word..word + 8].copy_from_slice(
                        &comparison
                            .tape_words(mirror)
                            .ok_or(Error::Invalid("retained diagnostic predicate"))?,
                    );
                }
                Patch::Gate {
                    entry,
                    word,
                    mirror,
                } => {
                    let source = &entries[entry]
                        .gate
                        .ok_or(Error::Invalid("retained gate position"))?
                        .read()
                        .span;
                    self.words[word..word + 8].copy_from_slice(&[
                        5,
                        source.buffer.address + source.offset,
                        mirror,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ]);
                }
            }
        }
        if reports_changed && let Some(plan) = &mut self.cohort {
            plan.refresh(&mut self.words);
        }
        for (dst, word) in self.bytes.chunks_exact_mut(8).zip(&self.words) {
            dst.copy_from_slice(&word.to_ne_bytes());
        }
        let written = self
            .storage
            .write_changed(&self.bytes, 8, &mut self.previous)?;
        Ok([self.bytes.len() as u64, written as u64])
    }
}

/// Dynamic guest addresses are shader operands. The native dependency therefore
/// names the admitted access domains, while the current Source retains the bytes.
pub(super) fn memory(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    src: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
) {
    let memory = [vk::MemoryBarrier2::default()
        .src_stage_mask(src)
        .src_access_mask(src_access)
        .dst_stage_mask(dst)
        .dst_access_mask(dst_access)];
    unsafe {
        ctx.vk
            .cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().memory_barriers(&memory));
    }
}
