use super::*;
use player::preparation::{HEIGHT, Snapshot, Unit, WIDTH, pixels};
use std::time::Instant;

pub(in crate::graphics) struct Screen {
    surface: vk::PreparationSurface,
    start: Instant,
}

impl Screen {
    pub fn new() -> Self {
        Self {
            surface: Default::default(),
            start: Instant::now(),
        }
    }

    pub fn show(
        &mut self,
        gpu: &mut vk::GameRenderer,
        phase: &str,
        done: usize,
        total: usize,
    ) -> Result<(), BootFault> {
        let ready = phase == "READY";
        self.surface.show(
            gpu,
            [WIDTH, HEIGHT],
            ready,
            || {
                let window = GameWindow::attached();
                if window.close_requested() {
                    return Err(fault("window closed during shader preparation"));
                }
                Ok(Some(frames::drawable_size(&window)))
            },
            || {
                let detail = if ready {
                    "Desktop: starting game".into()
                } else {
                    format!("Desktop: {}", phase.to_ascii_lowercase())
                };
                pixels(
                    &Snapshot {
                        title: if ready {
                            "Starting game"
                        } else {
                            "Preparing game"
                        },
                        completed: Some(done as u64),
                        total: (ready || total != 0).then_some(total as u64),
                        unit: Unit::Jobs,
                        detail: &detail,
                        message: None,
                        animate: !ready,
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
