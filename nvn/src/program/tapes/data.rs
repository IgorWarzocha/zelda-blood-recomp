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
        let mut storage = Storage::new(ctx, 16 + words.len() as u64 * 8, None)?;
        storage.write_words(0, &words)?;
        Ok(Self {
            storage,
            words,
            patches,
            cohort,
        })
    }

    pub fn address(&self) -> u64 {
        self.storage.address + 16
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
            let (word, count, values) = match *patch {
                Patch::Report { entry, word } => {
                    let (Op::Timestamp(report) | Op::SampleReport(_, report)) = entries[entry].op
                    else {
                        return Err(Error::Invalid("retained report position"));
                    };
                    let address = report.dst.buffer.address + report.dst.offset;
                    reports_changed |= self.words[word] != address;
                    (word, 1, [address, 0, 0, 0, 0, 0, 0, 0])
                }
                Patch::Compare {
                    entry,
                    word,
                    mirror,
                } => {
                    let Op::Compare(comparison) = entries[entry].op else {
                        return Err(Error::Invalid("retained predicate position"));
                    };
                    (
                        word,
                        8,
                        comparison
                            .tape_words(mirror)
                            .ok_or(Error::Invalid("retained diagnostic predicate"))?,
                    )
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
                    (
                        word,
                        8,
                        [
                            5,
                            source.buffer.address + source.offset,
                            mirror,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ],
                    )
                }
            };
            work[0] += count as u64 * 8;
            work[1] += publish_patch(&mut self.storage, &mut self.words, word, &values[..count])?;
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
    // Patches are one destination word or one eight-word helper command.
    // Publishing the admitted patch needs no table scan or secondary shadow.
    storage.write_words(first, values)?;
    old.copy_from_slice(values);
    Ok(values.len() as u64 * 8)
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
