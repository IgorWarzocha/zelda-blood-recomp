//! Stable device tables retain scalar operands, never current guest input leases.
use super::super::{outputs::cohort, stream::Entry};
use crate::{Error, commands::Op, context::Context, generated::storage::Storage};
use ash::vk;
use std::sync::Arc;

pub(in crate::program) enum Patch {
    Report { entry: usize, word: usize },
    Compare { entry: usize, word: usize },
    Gate { entry: usize, word: usize },
    Copy { entry: usize, word: usize },
}

pub(in crate::program) struct Table {
    storage: Storage,
    words: Vec<u64>,
    patches: Vec<Patch>,
    cohort: Option<cohort::Plan>,
}

impl Table {
    pub fn new(ctx: &Arc<Context>, words: &[u64], patches: Vec<Patch>) -> Result<Self, Error> {
        Self::capture(ctx, words.to_vec(), patches, None)
    }

    pub fn capture(
        ctx: &Arc<Context>,
        words: Vec<u64>,
        patches: Vec<Patch>,
        cohort: Option<cohort::Plan>,
    ) -> Result<Self, Error> {
        let mut storage = Storage::new(ctx, words.len() as u64 * 8)?;
        storage.write_words(0, &words)?;
        Ok(Self {
            storage,
            words,
            patches,
            cohort,
        })
    }

    pub fn address(&self) -> u64 {
        self.storage.address
    }
    pub fn input_bytes(&self) -> u64 {
        self.words.len() as u64 * 8
    }
    pub fn bytes(&self) -> u64 {
        self.storage.leased_bytes()
            + (self.words.capacity() * 8) as u64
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
        let mut work = [0; 2];
        for patch in &self.patches {
            let address;
            let pair;
            let (word, values) = match *patch {
                Patch::Report { entry, word } => {
                    let (Op::Timestamp(report) | Op::SampleReport(_, report)) = entries[entry].op
                    else {
                        return Err(Error::Invalid("retained report position"));
                    };
                    address = report.dst.buffer.address + report.dst.offset;
                    reports_changed |= self.words[word] != address;
                    (word, std::slice::from_ref(&address))
                }
                Patch::Compare { entry, word } => {
                    let Op::Compare(comparison) = entries[entry].op else {
                        return Err(Error::Invalid("retained predicate position"));
                    };
                    (word, comparison.operands().as_slice())
                }
                Patch::Gate { entry, word } => {
                    let source = &entries[entry]
                        .gate
                        .ok_or(Error::Invalid("retained gate position"))?
                        .read()
                        .span;
                    address = source.buffer.address + source.offset;
                    (word, std::slice::from_ref(&address))
                }
                Patch::Copy { entry, word } => {
                    let Op::Copy { src, dst, .. } = entries[entry].op else {
                        return Err(Error::Invalid("retained copy position"));
                    };
                    pair = [
                        src.buffer.address + src.offset,
                        dst.buffer.address + dst.offset,
                    ];
                    (word, pair.as_slice())
                }
            };
            work[0] += std::mem::size_of_val(values) as u64;
            work[1] += publish_patch(&mut self.storage, &mut self.words, word, values)?;
        }
        if reports_changed && let Some(plan) = &mut self.cohort {
            let old = self.words[cohort::DIRECTORY];
            plan.refresh(&mut self.words);
            work[0] += 8;
            if self.words[cohort::DIRECTORY] != old {
                self.storage.write_words(
                    cohort::DIRECTORY,
                    &self.words[cohort::DIRECTORY..=cohort::DIRECTORY],
                )?;
                work[1] += 8;
            }
        }
        Ok(work)
    }
}

fn publish_patch(
    storage: &mut Storage,
    words: &mut [u64],
    first: usize,
    values: &[u64],
) -> Result<u64, Error> {
    let old = &mut words[first..first + values.len()];
    if *old == *values {
        return Ok(0);
    }
    // Patches borrow the original four comparison operands or one address.
    // Publishing the admitted patch needs no table scan or secondary shadow.
    storage.write_words(first, values)?;
    old.copy_from_slice(values);
    Ok(values.len() as u64 * 8)
}

/// Dynamic guest addresses are shader operands. The native dependency therefore
/// names the admitted access domains, while the current Source retains the bytes.
pub(in crate::program) fn memory(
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
