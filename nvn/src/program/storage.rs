//! Physical recording slots are rented to retained programs, not guest lists.
use crate::{Error, context::Context};
use ash::vk;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

const LANES: usize = 8;
const PAGE_SLOTS: u32 = 32;
// Retain a bounded working set of completed recordings across issue bursts.
// Active slots are owned separately and are never reclaimed to meet this cap.
const IDLE_RECORDING_SLOTS: usize = 4096;
const IDLE_PAGES_PER_LANE: usize = IDLE_RECORDING_SLOTS / (LANES * PAGE_SLOTS as usize);

static NEXT_LANE: AtomicUsize = AtomicUsize::new(0);
std::thread_local! {
    static LANE: usize = NEXT_LANE.fetch_add(1, Ordering::Relaxed) % LANES;
}

#[derive(Default)]
pub(crate) struct Storage([Mutex<Lane>; LANES]);

#[derive(Default)]
struct Lane {
    ready: BTreeMap<u64, Ready>,
    serial: u64,
    created_pages: u64,
    borrowed_pages: u64,
    lent_pages: u64,
    idle_pages: usize,
    requests: u64,
    reset_buffers: u64,
    retired_pages: u64,
}

struct Page {
    device: vk::Device,
    destroy: vk::PFN_vkDestroyCommandPool,
    pool: vk::CommandPool,
    serial: u64,
    lane: usize,
    capacity: AtomicUsize,
    recording: Mutex<()>,
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.device, self.pool, std::ptr::null()) };
    }
}

struct Ready {
    page: Arc<Page>,
    free: Vec<vk::CommandBuffer>,
}

pub(crate) struct Slot {
    page: Arc<Page>,
    buffer: vk::CommandBuffer,
}

impl Slot {
    pub(crate) fn command(&self) -> vk::CommandBuffer {
        self.buffer
    }

    pub(crate) fn record<T>(
        &self,
        record: impl FnOnce(vk::CommandBuffer) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // Vulkan requires external synchronization of the pool across
        // concurrent recording as well as reset/allocation. Already-issued
        // sibling commands may remain pending.
        let _recording = self.page.recording.lock().unwrap();
        record(self.buffer)
    }
}

impl Storage {
    /// Move a wholly idle pool, not individual pending command buffers.
    /// The old lane's free list and sole ownership certify that no recording
    /// or submission can still reference this pool.
    fn borrow_idle(&self, index: usize, serial: u64) -> Option<Ready> {
        for offset in 1..LANES {
            let lane_index = (index + offset) % LANES;
            let Ok(mut lane) = self.0[lane_index].try_lock() else {
                continue;
            };
            if lane.idle_pages == 0 {
                continue;
            }
            let candidate = lane.ready.iter().find_map(|(&id, entry)| {
                (entry.free.len() == entry.page.capacity.load(Ordering::Relaxed)
                    && Arc::strong_count(&entry.page) == 1
                    && Arc::weak_count(&entry.page) == 0)
                    .then_some(id)
            });
            if let Some(id) = candidate {
                let mut entry = lane.ready.remove(&id).unwrap();
                let page = Arc::get_mut(&mut entry.page).expect("exclusive idle command pool");
                page.lane = index;
                page.serial = serial;
                lane.idle_pages -= 1;
                lane.lent_pages += 1;
                return Some(entry);
            }
        }
        None
    }
}

impl Context {
    pub(crate) fn program_storage(&self) -> Result<Slot, Error> {
        let index = LANE.with(|lane| *lane);
        let mut lane = self.programs.0[index].lock().unwrap();
        lane.requests += 1;
        if lane.requests.is_multiple_of(1024) {
            platform::frame_trace::event(
                "nvn_program_storage",
                format_args!(
                    "lane={index} previous_requests={} pages_allocated={} reset_buffers={} idle_pages={} pages_retired={} idle_page_limit={} borrowed_pages={} lent_pages={}",
                    lane.requests - 1,
                    lane.created_pages,
                    lane.reset_buffers,
                    lane.idle_pages,
                    lane.retired_pages,
                    IDLE_PAGES_PER_LANE,
                    lane.borrowed_pages,
                    lane.lent_pages,
                ),
            );
        }
        if let Some(mut entry) = lane.ready.last_entry() {
            let ready = entry.get_mut();
            let was_idle = ready.free.len() == ready.page.capacity.load(Ordering::Relaxed);
            let buffer = ready
                .free
                .pop()
                .expect("ready command pool has a free slot");
            let page = ready.page.clone();
            if ready.free.is_empty() {
                entry.remove();
            }
            lane.idle_pages -= usize::from(was_idle);
            return Ok(Slot { page, buffer });
        }
        lane.serial = lane
            .serial
            .checked_add(1)
            .expect("command pool identity exhausted");
        let serial = lane.serial;
        drop(lane);

        if let Some(mut ready) = self.programs.borrow_idle(index, serial) {
            let buffer = ready.free.pop().expect("idle command pool");
            let page = ready.page.clone();
            let mut lane = self.programs.0[index].lock().unwrap();
            lane.borrowed_pages += 1;
            if !ready.free.is_empty() {
                lane.ready.insert(serial, ready);
            }
            return Ok(Slot { page, buffer });
        }
        // A recycled command slot consumes no new pool capacity. Check the
        // optional desktop guard only when allocating another driver pool.
        self.preflight_memory(0)?;
        let pool = unsafe {
            self.vk.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                    .queue_family_index(self.family),
                None,
            )
        }?;
        let page = Arc::new(Page {
            device: self.vk.handle(),
            destroy: self.vk.fp_v1_0().destroy_command_pool,
            pool,
            serial,
            lane: index,
            capacity: AtomicUsize::new(PAGE_SLOTS as usize),
            recording: Mutex::default(),
        });
        // No other recording can see this pool until the first tranche is
        // made available. Batch the driver requests across future programs.
        let mut free = unsafe {
            self.vk.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(PAGE_SLOTS),
            )
        }?;
        platform::frame_trace::event(
            "nvn_program_page",
            format_args!("lane={index} page={serial} slots={PAGE_SLOTS}"),
        );
        let buffer = free.pop().expect("allocated command pool tranche");
        let mut lane = self.programs.0[index].lock().unwrap();
        lane.created_pages += 1;
        lane.ready.insert(
            serial,
            Ready {
                page: page.clone(),
                free,
            },
        );
        Ok(Slot { page, buffer })
    }

    pub(crate) fn retire_program_storage(&self, slot: Slot) {
        let Slot { page, buffer } = slot;
        let reset = {
            let _recording = page.recording.lock().unwrap();
            // Reset before Compiled releases the launch's descriptor/heap
            // reservations. Only this slot has reached physical retirement.
            let reset = unsafe {
                self.vk
                    .reset_command_buffer(buffer, vk::CommandBufferResetFlags::empty())
            };
            if let Err(e) = reset {
                eprintln!("nvn: retired command buffer reset failed: {e:?}");
                unsafe { self.vk.free_command_buffers(page.pool, &[buffer]) };
            }
            reset.is_ok()
        };
        let mut lane = self.programs.0[page.lane].lock().unwrap();
        let serial = page.serial;
        let capacity = if reset {
            lane.reset_buffers += 1;
            page.capacity.load(Ordering::Relaxed)
        } else {
            page.capacity.fetch_sub(1, Ordering::Relaxed) - 1
        };
        if reset {
            lane.ready
                .entry(serial)
                .or_insert_with(|| Ready {
                    page,
                    free: Vec::new(),
                })
                .free
                .push(buffer);
        }
        if lane
            .ready
            .get(&serial)
            .is_some_and(|entry| entry.free.len() == capacity)
        {
            if lane.idle_pages < IDLE_PAGES_PER_LANE {
                lane.idle_pages += 1;
            } else {
                // A full free list certifies no recording or physical
                // submission still has a slot. Release outside the lane lock.
                let retired = lane.ready.remove(&serial);
                lane.retired_pages += 1;
                drop(lane);
                drop(retired);
            }
        }
    }
}
