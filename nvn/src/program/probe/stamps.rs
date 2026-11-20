//! Recorded endpoint markers are reusable only after their owning submit retires.
use crate::{Error, context::Context};
use ash::vk;
use std::{collections::VecDeque, sync::Arc};

pub(super) const MAX_PENDING: usize = 32;
pub(super) const MAX_PENDING_MARKS: usize = 512;
const MAX_IDLE: usize = 32;
const MAX_IDLE_MARKS: usize = 512;

pub(super) struct Stamps {
    pub ctx: Arc<Context>,
    pub marks: Vec<vk::CommandBuffer>,
    pool: vk::CommandPool,
    queries: vk::QueryPool,
}

impl Stamps {
    fn new(ctx: &Arc<Context>, capacity: usize) -> Result<Self, Error> {
        if !(1..=64).contains(&ctx.caps.timestamp_bits) {
            return Err(Error::Invalid("no queue timestamp support"));
        }
        let d = &ctx.vk;
        let count = capacity as u32;
        let pool = unsafe {
            d.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(ctx.family),
                None,
            )
        }?;
        let mut s = Self {
            ctx: ctx.clone(),
            pool,
            queries: vk::QueryPool::null(),
            marks: Vec::new(),
        };
        unsafe {
            s.queries = d.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(count),
                None,
            )?;
            s.marks = d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(count),
            )?;
            for (i, &cmd) in s.marks.iter().enumerate() {
                d.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
                if i == 0 {
                    d.cmd_reset_query_pool(cmd, s.queries, 0, count);
                }
                d.cmd_write_timestamp2(
                    cmd,
                    vk::PipelineStageFlags2::ALL_COMMANDS,
                    s.queries,
                    i as u32,
                );
                d.end_command_buffer(cmd)?;
            }
        }
        Ok(s)
    }

    pub fn results(&self, times: &mut [u64]) -> Result<(), vk::Result> {
        unsafe {
            self.ctx.vk.get_query_pool_results(
                self.queries,
                0,
                times,
                vk::QueryResultFlags::TYPE_64,
            )
        }
    }
}

impl Drop for Stamps {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_command_pool(self.pool, None);
            self.ctx.vk.destroy_query_pool(self.queries, None);
        }
    }
}

#[derive(Default)]
pub(super) struct Cache {
    idle: VecDeque<Stamps>,
    idle_marks: usize,
    created: u64,
    reused: u64,
    overflow: u64,
}

impl Cache {
    pub fn acquire(&mut self, ctx: &Arc<Context>, capacity: usize) -> Result<Stamps, Error> {
        if let Some(i) = self.idle.iter().position(|s| s.marks.len() == capacity) {
            self.idle_marks -= capacity;
            self.reused += 1;
            Ok(self.idle.remove(i).unwrap())
        } else {
            let stamps = Stamps::new(ctx, capacity)?;
            self.created += 1;
            Ok(stamps)
        }
    }

    pub fn recycle(&mut self, stamps: Stamps) {
        let capacity = stamps.marks.len();
        while self.idle.len() == MAX_IDLE || self.idle_marks + capacity > MAX_IDLE_MARKS {
            let oldest = self.idle.pop_front().expect("idle marker capacity");
            self.idle_marks -= oldest.marks.len();
            self.overflow += 1;
        }
        self.idle_marks += capacity;
        self.idle.push_back(stamps);
    }

    pub fn report(&self, pressure_skips: u64, peak_pending: usize, peak_marks: usize) {
        eprintln!(
            "nvn.probe_storage created={} reused={} cache_full_drops={} pressure_skips={pressure_skips} peak_pending={peak_pending} peak_pending_marks={peak_marks} idle={} idle_marks={}",
            self.created,
            self.reused,
            self.overflow,
            self.idle.len(),
            self.idle_marks,
        );
    }
}
