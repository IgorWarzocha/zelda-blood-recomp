//! NVN texture leases and SDL WSI are distinct. The guest renders into its
//! own images; only the accepted, ordered Vulkan blit reads them for display.

mod builder;
mod frames;
mod preparation;
mod queued;
pub(super) use preparation::Screen;
pub(super) use queued::PresentJob;

use super::guest_commands::QueueIssue;
use super::{
    fault,
    guest_memory::TextureBinding,
    native_backend::{Call, GuestDevice},
};
use crate::fault::BootFault;
use input::window::{GameWindow, GraphicsPtr};
use std::collections::BTreeMap;
use std::sync::{Arc, atomic::AtomicBool};

#[derive(Default)]
pub(super) struct State {
    windows: BTreeMap<u64, Window>,
    display: frames::Display,
    present_pending: Arc<AtomicBool>,
}

struct Window {
    native: u64,
    interval: u32,
    active: usize,
    next: usize,
    crop: Option<[u32; 4]>,
    textures: Vec<TextureSlot>,
}

struct TextureSlot {
    binding: TextureBinding,
    acquired: bool,
    consumer: Option<QueueIssue>,
}

pub(super) fn open_renderer(cache: &std::path::Path) -> Result<vk::GameRenderer, BootFault> {
    let names = GameWindow::attached().instance_extensions();
    if names.is_empty() {
        return Err(fault("SDL game window is not available"));
    }
    vk::GameRenderer::open_retained_presenter(
        names,
        create_surface,
        &cache.join("vulkan-pipelines"),
    )
    .map_err(fault)
}

fn create_surface(instance: u64) -> u64 {
    GameWindow::attached()
        .surface(GraphicsPtr(instance as usize))
        .0 as u64
}

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    if let Some(op) = name.strip_prefix("nvnWindowBuilder") {
        builder::invoke(call, op)?;
        return Ok(true);
    }
    if name == "nvnQueuePresentTexture" {
        if queued::enabled() {
            let progress =
                crate::active::with_rest(|rest| rest.workers.graphics_progress().clone());
            queued::enqueue(guest, call, &progress)?;
            return Ok(true);
        }
        if !guest.commands.defer_queue_issue(call, x[0])? {
            present(guest, x[0], x[1], x[2], call.cpu.pc)?;
        }
        return Ok(true);
    }
    let Some(op) = name.strip_prefix("nvnWindow") else {
        return Ok(false);
    };
    if op == "Initialize" {
        let b = builder::Builder::read(call, x[1])?;
        let textures = b
            .textures
            .into_iter()
            .map(|id| {
                Ok(TextureSlot {
                    binding: guest.resources.texture(id, 0)?,
                    acquired: false,
                    consumer: None,
                })
            })
            .collect::<Result<Vec<_>, BootFault>>()?;
        let w = Window {
            native: b.native,
            interval: b.interval,
            active: b.active,
            next: 0,
            crop: None,
            textures,
        };
        if guest.window.windows.contains_key(&x[0]) {
            return Err(fault(("NVN window already initialized", x[0])));
        }
        call.write(x[0], b"WIND")?;
        guest.window.windows.insert(x[0], w);
        call.cpu.x[0] = 1;
        return Ok(true);
    }
    let w = guest
        .window
        .windows
        .get_mut(&x[0])
        .ok_or_else(|| fault(("unknown NVN window", x[0])))?;
    match op {
        "Finalize" => {
            call.write(x[0], &[0; 4])?;
            guest.window.windows.remove(&x[0]);
        }
        "GetNativeWindow" => call.cpu.x[0] = w.native,
        "GetPresentInterval" => call.cpu.x[0] = u64::from(w.interval),
        "GetNumTextures" => call.cpu.x[0] = w.textures.len() as u64,
        "GetNumActiveTextures" => call.cpu.x[0] = w.active as u64,
        "GetCrop" => {
            let [width, height] = w.extent();
            let crop = w.crop.unwrap_or([0, 0, width, height]);
            let mut bytes = [0; 16];
            for (dst, value) in bytes.chunks_exact_mut(4).zip(crop) {
                dst.copy_from_slice(&value.to_le_bytes());
            }
            call.write(x[1], &bytes)?;
        }
        "SetPresentInterval" => w.interval = builder::interval(x[1])?,
        "SetNumActiveTextures" => {
            w.active = builder::active_count(x[1], w.textures.len())?;
            w.next %= w.active;
        }
        "SetCrop" => w.crop = w.parse_crop(x[1..5].try_into().unwrap())?,
        "AcquireTexture" => {
            let next = (0..w.active)
                .map(|i| (w.next + i) % w.active)
                .find(|&i| !w.textures[i].acquired);
            let Some(index) = next else {
                call.cpu.x[0] = 1;
                return Ok(true);
            };
            let slot = &mut w.textures[index];
            let consumer = slot.consumer.clone();
            if x[1] != 0 {
                guest
                    .commands
                    .sync_fence(x[1], consumer.unwrap_or_else(|| QueueIssue::issued(None)))?;
            } else if let Some(consumer) = consumer {
                consumer.defer_completion(call)?;
            }
            call.write(x[2], &(index as u32).to_le_bytes())?;
            slot.acquired = true;
            w.next = (index + 1) % w.active;
            call.cpu.x[0] = 0;
        }
        _ => return Err(fault(format!("unsupported native Window{op}"))),
    }
    Ok(true)
}

impl Window {
    fn extent(&self) -> [u32; 2] {
        let desc = &self.textures[0].binding.desc;
        [desc.width, desc.height]
    }

    fn parse_crop(&self, raw: [u64; 4]) -> Result<Option<[u32; 4]>, BootFault> {
        let crop = raw.map(|v| v as i32);
        if crop == [0; 4] {
            return Ok(None);
        }
        if crop.iter().any(|&v| v < 0) || crop[2] == 0 || crop[3] == 0 {
            return Err(fault(("invalid NVN window crop", crop)));
        }
        Ok(Some(crop.map(|v| v as u32)))
    }
}

fn present(
    guest: &mut GuestDevice,
    queue: u64,
    window: u64,
    index: u64,
    pc: u64,
) -> Result<(), BootFault> {
    let (owner, slot) = guest.window.present_slot(window, index)?;
    PresentJob::new(window, owner, slot)?.issue_inline(guest, queue, index, pc)
}

impl State {
    fn present_slot(&self, window: u64, index: u64) -> Result<(&Window, &TextureSlot), BootFault> {
        let owner = self
            .windows
            .get(&window)
            .ok_or_else(|| fault(("unknown NVN window", window)))?;
        let index = index as u32 as usize;
        let slot = owner
            .textures
            .get(index)
            .filter(|slot| slot.acquired)
            .ok_or_else(|| {
                fault((
                    "NVN QueuePresentTexture: texture not acquired",
                    window,
                    index,
                ))
            })?;
        Ok((owner, slot))
    }

    fn accept_present(&mut self, window: u64, index: u64, issue: QueueIssue) {
        let slot = &mut self
            .windows
            .get_mut(&window)
            .expect("validated window")
            .textures[index as u32 as usize];
        slot.consumer = Some(issue);
        slot.acquired = false;
    }
}
