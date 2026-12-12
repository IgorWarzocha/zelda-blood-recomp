//! NVN texture leases and SDL WSI are distinct. The guest renders into its
//! own images; only the accepted, ordered Vulkan blit reads them for display.

mod builder;
mod frames {
    use super::{BootFault, GameWindow, fault};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        },
        time::Duration,
    };
    #[derive(Default)]
    pub(super) struct Display {
        frames: Arc<AtomicU64>,
    }
    impl Display {
        pub fn present(
            &mut self,
            device: &mut nvn::Device,
            renderer: &mut vk::GameRenderer,
            source: &nvn::Surface,
            guest_window: u64,
            crop: Option<[u32; 4]>,
            spacing: Duration,
            credit: super::queued::Credit,
        ) -> Result<nvn::Submission, BootFault> {
            let window = GameWindow::attached();
            let overlay = crate::presentation::before().map_err(fault)?;
            let frames = self.frames.clone();
            let id = source.identity();
            let writer = source.last_write_value();
            device
            .present_attachment(
                renderer,
                source,
                crop,
                drawable_size(&window),
                overlay.as_ref(),
                spacing,
                move |result| {
                    // Drop after the actual publication or failure, never at
                    // copy acceptance. Host redraw does not hold this credit.
                    let _credit = credit;
                    match result {
                        Ok(vk::PresentOutcome::Displayed(timings)) => {
                            let frame = frames.fetch_add(1, Ordering::Relaxed) + 1;
                            if frame == 1 {
                                eprintln!("nvn: first guest image successfully presented (vk::GameRenderer, retained attachment)");
                            }
                            crate::presentation::after_native(timings).map_err(|e| {
                                eprintln!("present publication: {e}");
                                vk::Error::Device
                            })?;
                            platform::frame_trace::guest_presented(guest_window, frame, id, true, writer);
                        }
                        Ok(vk::PresentOutcome::NotDisplayed(reason)) => {
                            platform::frame_trace::event("wsi_unavailable", format_args!("reason={reason:?} window={guest_window}"));
                        }
                        Err(error) => {
                            return Err(error);
                        }
                    }
                    Ok(())
                },
            )
            .map_err(fault)
        }
    }
    pub(super) fn drawable_size(window: &GameWindow) -> [u32; 2] {
        if window.minimized() {
            [0, 0]
        } else {
            let s = window.client_size();
            [s.width.max(0) as u32, s.height.max(0) as u32]
        }
    }
}
mod preparation {
    use super::*;
    use player::preparation::{HEIGHT, Snapshot, Unit, WIDTH, pixels};
    use std::{path::PathBuf, time::Instant};

    pub(in crate::graphics) struct Screen {
        surface: vk::PreparationSurface,
        title: &'static str,
        start: Instant,
        cancel: Option<PathBuf>,
    }

    impl Screen {
        pub fn new(title: &'static str, cancel: Option<PathBuf>) -> Self {
            Self {
                surface: Default::default(),
                title,
                start: Instant::now(),
                cancel,
            }
        }

        pub fn show(
            &mut self,
            gpu: &mut vk::GameRenderer,
            phase: &str,
            done: usize,
            total: usize,
        ) -> Result<(), BootFault> {
            if let Some(path) = &self.cancel
                && path.try_exists().map_err(fault)?
            {
                return Err(fault("offline pipeline preparation cancelled"));
            }
            self.surface.show(
                gpu,
                [WIDTH, HEIGHT],
                false,
                || {
                    let window = GameWindow::attached();
                    if window.close_requested() {
                        return Err(fault("window closed during offline pipeline preparation"));
                    }
                    Ok(Some(frames::drawable_size(&window)))
                },
                || {
                    let detail = format!("Desktop: {}", phase.to_ascii_lowercase());
                    pixels(
                        &Snapshot {
                            title: self.title,
                            completed: Some(done as u64),
                            total: (total != 0).then_some(total as u64),
                            unit: Unit::Jobs,
                            detail: &detail,
                            message: Some("Close this window to cancel preparation."),
                            animate: true,
                        },
                        self.start.elapsed().as_secs_f64(),
                    )
                },
                fault,
            )
        }

        pub fn finish(self, gpu: &mut vk::GameRenderer) -> Result<(), BootFault> {
            self.surface.finish(gpu).map_err(fault)
        }
    }
}
mod queued;
pub(super) use preparation::Screen;
pub(super) use queued::{PresentJob, try_enqueue_shared};

use super::guest_commands::QueueIssue;
use super::{
    fault,
    guest_memory::TextureBinding,
    native_backend::{Call, GuestDevice},
};
use crate::fault::BootFault;
use input::window::{GameWindow, GraphicsPtr};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, atomic::AtomicUsize};

static UNCAPPED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("ZELDA_UNCAPPED_PRESENT").is_some_and(|s| s == "1"));

#[derive(Clone, Default)]
pub(in crate::graphics) struct SharedWindows(Arc<Mutex<BTreeMap<u64, Window>>>);

impl SharedWindows {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, BTreeMap<u64, Window>>, BootFault> {
        self.0
            .lock()
            .map_err(|_| fault("NVN window registry poisoned"))
    }
}

#[derive(Default)]
pub(super) struct State {
    windows: SharedWindows,
    display: frames::Display,
    present_pending: Arc<AtomicUsize>,
}

impl State {
    pub(in crate::graphics) fn shared_windows(&self) -> SharedWindows {
        self.windows.clone()
    }

    pub(in crate::graphics) fn present_pending(&self) -> Arc<AtomicUsize> {
        self.present_pending.clone()
    }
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
        let progress = crate::active::with_rest(|rest| rest.workers.graphics_progress().clone());
        queued::enqueue(guest, call, &progress)?;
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
        let mut windows = guest.window.windows.lock()?;
        if windows.contains_key(&x[0]) {
            return Err(fault(("NVN window already initialized", x[0])));
        }
        call.write(x[0], b"WIND")?;
        eprintln!(
            "nvn.window interval={} active={} textures={} uncapped={}",
            w.interval,
            w.active,
            w.textures.len(),
            *UNCAPPED
        );
        windows.insert(x[0], w);
        call.cpu.x[0] = 1;
        return Ok(true);
    }
    let mut windows = guest.window.windows.lock()?;
    if op == "Finalize" {
        if !windows.contains_key(&x[0]) {
            return Err(fault(("unknown NVN window", x[0])));
        }
        call.write(x[0], &[0; 4])?;
        windows.remove(&x[0]);
        return Ok(true);
    }
    let w = windows
        .get_mut(&x[0])
        .ok_or_else(|| fault(("unknown NVN window", x[0])))?;
    match op {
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

impl State {
    fn accept_present(&mut self, window: u64, index: u64, issue: QueueIssue) -> Result<(), BootFault> {
        let mut windows = self.windows.lock()?;
        accept_present_in(&mut windows, window, index, issue);
        Ok(())
    }
}

fn present_slot_in(
    windows: &BTreeMap<u64, Window>,
    window: u64,
    index: u64,
) -> Result<(&Window, &TextureSlot), BootFault> {
    let owner = windows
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

fn accept_present_in(
    windows: &mut BTreeMap<u64, Window>,
    window: u64,
    index: u64,
    issue: QueueIssue,
) {
    let slot = &mut windows
        .get_mut(&window)
        .expect("validated window")
        .textures[index as u32 as usize];
    slot.consumer = Some(issue);
    slot.acquired = false;
}
