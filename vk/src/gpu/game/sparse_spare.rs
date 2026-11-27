//! Freed sparse virtual addresses, kept for the next pool of the same size.
use super::super::buffer::accounting::Allocation;
use super::super::buffer::sparse::{KeptVa, Statistics};
use ash::vk;
use std::collections::VecDeque;
use std::sync::Arc;

pub(super) struct Spares {
    cap_bytes: u64,
    held: u64,
    idle: VecDeque<KeptVa>,
    doomed: VecDeque<KeptVa>,
    pending_free: VecDeque<(u64, Vec<vk::DeviceMemory>, Allocation, u64)>,
    taken: u64,
    statistics: Arc<Statistics>,
    kept: u64,
    destroyed: u64,
    reported_keep: bool,
}

impl Spares {
    pub(super) fn new(limits: &vk::PhysicalDeviceLimits, statistics: Arc<Statistics>) -> Self {
        let requested = match std::env::var("ZELDA_SPARSE_SPARE_MB") {
            Err(std::env::VarError::NotPresent) => 4096u64,
            Ok(text) => match text.trim().parse::<u64>() {
                Ok(value) => value,
                Err(_) => {
                    eprintln!(
                        "vk: ZELDA_SPARSE_SPARE_MB must be an integer number of MB (0 destroys sparse buffers at once); keeping 4096"
                    );
                    4096
                }
            },
            Err(_) => 4096,
        };
        let bytes = requested.saturating_mul(1024 * 1024);
        let quarter = limits.sparse_address_space_size / 4;
        let cap_bytes = if requested == 0 || quarter == 0 {
            0
        } else {
            bytes.min(quarter)
        };
        let cap_mb = cap_bytes / (1024 * 1024);
        if cap_bytes == 0 {
            eprintln!(
                "vk: sparse pool buffers are destroyed at once (ZELDA_SPARSE_SPARE_MB={requested}, sparse address space quarter={quarter:#x})"
            );
        } else {
            eprintln!(
                "vk: sparse pool buffers are kept for the next buffer of their size, up to {cap_mb} MB of address space (ZELDA_SPARSE_SPARE_MB=0 destroys them at once; the cap also stays within a quarter of sparseAddressSpaceSize)"
            );
        }
        Self {
            cap_bytes,
            held: 0,
            idle: VecDeque::new(),
            doomed: VecDeque::new(),
            pending_free: VecDeque::new(),
            taken: 0,
            statistics,
            kept: 0,
            destroyed: 0,
            reported_keep: false,
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.cap_bytes != 0
    }

    pub(super) fn needs_reap(&self) -> bool {
        !self.pending_free.is_empty() || !self.doomed.is_empty()
    }

    pub(super) fn note_destroyed(&mut self, count: u64) {
        self.destroyed += count;
    }

    pub(super) fn take(&mut self, size: u64, usage: vk::BufferUsageFlags) -> Option<KeptVa> {
        let index = self
            .idle
            .iter()
            .rposition(|kept| kept.size == size && kept.usage == usage)?;
        let kept = self.idle.remove(index).expect("spare index");
        self.held = self.held.saturating_sub(kept.size);
        self.taken += 1;
        Some(kept)
    }

    pub(super) fn hold_free(
        &mut self,
        value: u64,
        memories: Vec<vk::DeviceMemory>,
        mut charge: Allocation,
        bytes: u64,
    ) {
        if memories.is_empty() {
            self.statistics
                .physical
                .fetch_sub(bytes, std::sync::atomic::Ordering::Relaxed);
            charge.release();
            return;
        }
        self.pending_free
            .push_back((value, memories, charge, bytes));
    }

    /// `completed` is the sparse timeline value already reached. A spare whose
    /// unbind is still in flight can be taken, but it cannot be destroyed yet.
    pub(super) fn retain(&mut self, device: &ash::Device, kept: Vec<KeptVa>, completed: u64) {
        self.kept += kept.len() as u64;
        for item in kept {
            self.held = self.held.saturating_add(item.size);
            self.idle.push_back(item);
        }
        while self.held > self.cap_bytes {
            let Some(oldest) = self.idle.pop_front() else {
                break;
            };
            self.held = self.held.saturating_sub(oldest.size);
            self.retire(device, oldest, completed);
        }
        if !self.reported_keep || self.kept.is_power_of_two() {
            self.reported_keep = true;
            self.log();
        }
    }

    pub(super) fn reap(&mut self, device: &ash::Device, completed: u64) {
        let mut pending = VecDeque::new();
        while let Some((value, memories, mut charge, bytes)) = self.pending_free.pop_front() {
            if value <= completed {
                self.statistics
                    .physical
                    .fetch_sub(bytes, std::sync::atomic::Ordering::Relaxed);
                charge.release();
                free_memories(device, memories);
            } else {
                pending.push_back((value, memories, charge, bytes));
            }
        }
        self.pending_free = pending;
        let mut doomed = VecDeque::new();
        while let Some(kept) = self.doomed.pop_front() {
            if kept.unbind <= completed {
                self.destroyed += 1;
                kept.destroy(device, Vec::new());
            } else {
                doomed.push_back(kept);
            }
        }
        self.doomed = doomed;
    }

    pub(super) fn destroy_all(&mut self, device: &ash::Device) {
        for (_, memories, mut charge, bytes) in self.pending_free.drain(..) {
            self.statistics
                .physical
                .fetch_sub(bytes, std::sync::atomic::Ordering::Relaxed);
            charge.release();
            free_memories(device, memories);
        }
        for kept in self.idle.drain(..).chain(self.doomed.drain(..)) {
            kept.destroy(device, Vec::new());
        }
        self.held = 0;
    }

    fn retire(&mut self, device: &ash::Device, kept: KeptVa, completed: u64) {
        if kept.unbind <= completed {
            self.destroyed += 1;
            kept.destroy(device, Vec::new());
        } else {
            self.doomed.push_back(kept);
        }
    }

    fn log(&self) {
        eprintln!(
            "vk: sparse pool buffers: {} taken from the spares, {} made new; {} kept as spares, {} destroyed; {} spares now, {} bytes of address space",
            self.taken,
            self.statistics
                .made
                .load(std::sync::atomic::Ordering::Relaxed),
            self.kept,
            self.destroyed,
            self.idle.len(),
            self.held
        );
    }
}

fn free_memories(device: &ash::Device, memories: Vec<vk::DeviceMemory>) {
    for memory in memories {
        unsafe { device.free_memory(memory, None) };
    }
}
