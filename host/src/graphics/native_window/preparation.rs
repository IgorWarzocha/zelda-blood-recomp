use super::*;
use player::preparation::{HEIGHT, Snapshot, Unit, WIDTH, pixels};
use std::{path::PathBuf, time::Instant};

pub(in crate::graphics) struct Screen {
    surface: vk::PreparationSurface,
    start: Instant,
    cancel: Option<PathBuf>,
}

impl Screen {
    pub fn new(cancel: Option<PathBuf>) -> Self {
        Self {
            surface: Default::default(),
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
                        title: "Preparing known pipelines",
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
