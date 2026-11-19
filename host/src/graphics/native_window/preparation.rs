//! The normal game swapchain displays shader preparation before guest entry.

use super::{BootFault, GameWindow, State, fault, frames::drawable_size};
use nvn::{Device, Presenter, Surface, TextureInfo, TextureUpload, abi as vk};
use player::preparation::{self, HEIGHT, Snapshot, Unit, WIDTH};
use std::{
    sync::Once,
    time::{Duration, Instant},
};

const EXTENT: [u32; 3] = [WIDTH, HEIGHT, 1];
const PAINT_INTERVAL: Duration = Duration::from_millis(125);

pub(in crate::graphics) struct Preparation {
    window: GameWindow,
    presenter: Presenter,
    surface: Surface,
    started: Instant,
    last_paint: Option<Instant>,
    retry_at: Option<Instant>,
    phase: String,
    size: [u32; 2],
    counts: (usize, usize),
}

impl Preparation {
    pub(in crate::graphics) fn new(device: &mut Device) -> Result<Self, BootFault> {
        let window = GameWindow::attached();
        check_window(&window)?;
        let presenter = device.presenter().map_err(fault)?;
        let surface = device
            .create_texture(TextureInfo {
                format: vk::Format::R8G8B8A8_UNORM,
                kind: vk::ImageType::TYPE_2D,
                extent: EXTENT,
                levels: 1,
                layers: 1,
                samples: 1,
                usage: vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC,
                flags: vk::ImageCreateFlags::empty(),
            })
            .map_err(fault)?;
        Ok(Self {
            window,
            presenter,
            surface,
            started: Instant::now(),
            last_paint: None,
            retry_at: None,
            phase: String::new(),
            size: [0; 2],
            counts: (0, 0),
        })
    }

    /// A zero total means the producer has not discovered the full job count.
    /// This callback can be called for every checked completion; CPU raster
    /// and Vulkan upload only run at visible progress/geometry changes.
    pub(in crate::graphics) fn update(
        &mut self,
        device: &mut Device,
        phase: &str,
        done: usize,
        total: usize,
    ) -> Result<(), BootFault> {
        check_window(&self.window)?;
        let size = drawable_size(&self.window);
        if size.contains(&0) {
            self.last_paint = None;
            self.retry_at = None;
            return Ok(());
        }
        let now = Instant::now();
        if self.retry_at.is_some_and(|deadline| now < deadline) {
            return Ok(());
        }
        let changed_phase_or_size = phase != self.phase || size != self.size;
        let complete = total != 0 && done == total;
        if let Some(previous) = self.last_paint
            && !changed_phase_or_size
            && (self.counts == (done, total) && total != 0
                || now.duration_since(previous) < PAINT_INTERVAL && !complete)
        {
            return Ok(());
        }
        let determined = total != 0 && done <= total;
        let pixels = preparation::pixels(
            &Snapshot {
                title: "Preparing shaders",
                completed: determined.then_some(done as u64),
                total: determined.then_some(total as u64),
                unit: Unit::Jobs,
                detail: phase,
                message: None,
                animate: !determined,
            },
            now.duration_since(self.started).as_secs_f64(),
        );
        device
            .upload_texture(
                &self.surface,
                &[TextureUpload {
                    level: 0,
                    layer: 0,
                    extent: EXTENT,
                    aspects: vk::ImageAspectFlags::COLOR,
                    bytes: &pixels,
                }],
            )
            .map_err(fault)?;
        let outcome = self
            .presenter
            .present(device, &self.surface, 0, size, None, 1, None, observed)
            .map_err(fault)?;
        if matches!(outcome, nvn::PresentOutcome::Scheduled(_)) {
            self.retry_at = None;
            self.last_paint = Some(now);
            self.phase.clear();
            self.phase.push_str(phase);
            self.size = size;
            self.counts = (done, total);
        } else {
            self.last_paint = None;
            self.retry_at = Some(now + PAINT_INTERVAL);
        }
        Ok(())
    }

    pub(in crate::graphics) fn finish(self, window: &mut State) -> Result<(), BootFault> {
        check_window(&self.window)?;
        window.display.adopt(self.presenter)
    }
}

fn check_window(window: &GameWindow) -> Result<(), BootFault> {
    if window.close_requested() {
        return Err(fault("game window closed during shader preparation"));
    }
    crate::presentation::check_focus().map_err(fault)
}

fn observed(sample: nvn::PresentSample) -> Result<(), String> {
    static FIRST: Once = Once::new();
    FIRST.call_once(|| {
        eprintln!(
            "nvn: shader preparation screen presented (WSI present id={})",
            sample.id
        );
    });
    Ok(())
}
