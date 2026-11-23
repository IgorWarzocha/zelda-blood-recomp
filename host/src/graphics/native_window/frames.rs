use super::{BootFault, GameWindow, fault};
use crate::graphics::native_scene::PixelJoin;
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
        interval: u32,
        pixels: Option<(PixelJoin, nvn::scene::ScenePixelSamples)>,
        credit: Option<super::queued::Credit>,
    ) -> Result<nvn::Submission, BootFault> {
        let window = GameWindow::attached();
        if window.close_requested() {
            return Err(fault("game window closed"));
        }
        let overlay = crate::presentation::before().map_err(fault)?;
        let frames = self.frames.clone();
        let lineage = device.postprocess_lineage().cloned();
        let id = source.identity();
        let writer = source.last_write_value();
        let spacing = if interval > 1 {
            Duration::from_nanos(u64::from(interval) * 1_000_000_000 / 60)
        } else {
            Duration::ZERO
        };
        let (join, samples) = pixels.unzip();
        if let Some(join) = &join {
            eprintln!(
                "nvn.scene_pixels queued_for_wsi epoch={} scene={} guest_window={guest_window:#x} window_id={id:#x} window_writer={writer:?}; outcome pending",
                join.epoch, join.scene,
            );
        }
        device
            .present_attachment(
                renderer,
                source,
                crop,
                drawable_size(&window),
                overlay.as_ref(),
                spacing,
                samples,
                move |result, report| {
                    // Drop after the actual publication or failure, never at
                    // copy acceptance. Host redraw does not hold this credit.
                    let _credit = credit;
                    match result {
                        Ok(vk::PresentOutcome::Displayed(timings)) => {
                            let frame = frames.fetch_add(1, Ordering::Relaxed) + 1;
                            if let Some(lineage) = &lineage {
                                lineage.presented(id, writer, Some(frame), "displayed");
                            }
                            if frame == 1 {
                                eprintln!("nvn: first guest image successfully presented (vk::GameRenderer, retained attachment)");
                            }
                            if let Some(join) = &join {
                                join.report(guest_window, id, writer, "accepted", Some(frame), report);
                            }
                            crate::presentation::after_native(timings).map_err(|e| {
                                eprintln!("present publication: {e}");
                                vk::Error::Device
                            })?;
                            platform::frame_trace::guest_presented(guest_window, frame, id, true, writer);
                        }
                        Ok(vk::PresentOutcome::NotDisplayed(reason)) => {
                            if let Some(lineage) = &lineage {
                                lineage.presented(id, writer, None, &format!("{reason:?}"));
                            }
                            if let Some(join) = &join {
                                join.report(guest_window, id, writer, &format!("{reason:?}"), None, report);
                            }
                            platform::frame_trace::event("wsi_unavailable", format_args!("reason={reason:?} window={guest_window}"));
                        }
                        Err(error) => {
                            if let Some(lineage) = &lineage {
                                lineage.presented(id, writer, None, &format!("{error:?}"));
                            }
                            if let Some(join) = &join {
                                join.report(guest_window, id, writer, &format!("error({error:?})"), None, None);
                            }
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
