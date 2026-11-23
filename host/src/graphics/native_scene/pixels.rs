//! Compare three ordered cuts in the same guest scene epoch, without inferring
//! a canvas-to-window composition edge from adjacent receipts.
use crate::fault::BootFault;
use nvn::{
    Device, Recording, Surface,
    scene::{ImageSamples, PresentPixelReport, ScenePixelSamples},
};

const START_SCENE: u64 = 8;
const MAX_SCENES: u64 = 32;

pub(super) struct Capture {
    pub(super) join: Join,
    pub(super) samples: ScenePixelSamples,
}

pub(in crate::graphics) struct Join {
    pub epoch: u64,
    pub scene: u64,
    pub hdr_id: u64,
    pub hdr_writer: Option<u64>,
    pub canvas_id: Option<u64>,
    pub canvas_writer: Option<u64>,
    pub(super) quality: Option<std::path::PathBuf>,
    pub(super) grid: bool,
    pub(super) world: Option<String>,
    pub(super) depth_source: Option<std::sync::Arc<super::depth_probe::Sample>>,
}

impl Capture {
    pub(super) fn begin(
        enabled: bool,
        epoch: u64,
        scene: u64,
        hdr: &Surface,
        quality: Option<std::path::PathBuf>,
    ) -> Option<Self> {
        let grid = enabled && (START_SCENE..START_SCENE + MAX_SCENES).contains(&scene);
        (grid || quality.is_some()).then(|| Self {
            join: Join {
                epoch,
                scene,
                hdr_id: hdr.identity(),
                // The original prefix has flushed before this companion marker.
                hdr_writer: hdr.last_write_value(),
                canvas_id: None,
                canvas_writer: None,
                quality,
                grid,
                world: None,
                depth_source: None,
            },
            samples: ScenePixelSamples::with_grid(grid),
        })
    }

    pub(super) fn hdr(&mut self, device: &Device, hdr: &Surface) -> Option<ImageSamples> {
        if !self.join.grid {
            return None;
        }
        if self.join.hdr_writer.is_none() {
            eprintln!(
                "nvn.scene_pixels epoch={} hdr=unknown(no_writer)",
                self.join.epoch
            );
            return None;
        }
        let sample = prepare(device, hdr, self.join.epoch, "hdr")?;
        self.samples.hdr(&sample);
        Some(sample)
    }

    pub(super) fn canvas(
        &mut self,
        device: &Device,
        recording: &mut Recording,
        canvas: &Surface,
    ) -> Result<(), BootFault> {
        self.join.canvas_id = Some(canvas.identity());
        if self.join.grid
            && let Some(sample) = prepare(device, canvas, self.join.epoch, "canvas")
        {
            device
                .record(recording, |recorder| recorder.record_image_samples(&sample))
                .map_err(super::fault)?;
            self.samples.canvas(&sample);
        }
        Ok(())
    }
}

impl Join {
    pub(in crate::graphics) fn report(
        &self,
        window: u64,
        source: u64,
        writer: Option<u64>,
        wsi: &str,
        frame: Option<u64>,
        mut report: Option<PresentPixelReport>,
    ) {
        if self.quality.is_some() {
            super::quality::publish(
                self,
                source,
                writer,
                wsi,
                frame,
                report.as_mut().and_then(|r| r.fsr.take()),
            );
        }
        if !self.grid {
            return;
        }
        let fade = report.as_ref().and_then(|r| r.fade.as_ref());
        eprintln!(
            "nvn.scene_fade epoch={} scene={} guest_frame={frame:?} wsi={wsi} cut={fade:?}",
            self.epoch, self.scene,
        );
        let fmt = |sample| match sample {
            Some(Ok(summary)) => format!("{summary:?}"),
            Some(Err(error)) => format!("unknown({error})"),
            None => "unknown".into(),
        };
        let (hdr, canvas, window_source) = match report {
            Some(r) => (fmt(r.hdr), fmt(r.canvas), fmt(r.window_source)),
            None => (fmt(None), fmt(None), fmt(None)),
        };
        eprintln!(
            "nvn.scene_pixels epoch={} scene={} guest_window={window:#x} guest_frame={frame:?} wsi={wsi} hdr_id={:#x} hdr_writer={:?} canvas_id={:?} canvas_writer={:?} window_id={source:#x} window_writer={writer:?} hdr={hdr} canvas={canvas} window_source={window_source} composition=unknown; zero sampled RGB does not prove a black frame",
            self.epoch,
            self.scene,
            self.hdr_id,
            self.hdr_writer,
            self.canvas_id,
            self.canvas_writer,
        );
    }
}

fn prepare(device: &Device, source: &Surface, epoch: u64, cut: &str) -> Option<ImageSamples> {
    match ImageSamples::new(device, source, None) {
        Ok(sample) => Some(sample),
        Err(error) => {
            eprintln!("nvn.scene_pixels epoch={epoch} {cut}=unknown({error})");
            None
        }
    }
}
