//! Private one-shot capture of the scene that actually reaches guest present.
use super::pixels::Join;
use nvn::scene::{CapturedColor, CapturedFsr};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

const ENV: &str = "ZELDA_NVN_FSR_CAPTURE_DIR";

pub(super) fn pass_cuts_enabled() -> bool {
    std::env::var_os("ZELDA_NVN_FSR_PASS_CUTS").is_some_and(|v| v == "1")
}

pub(in crate::graphics) fn world_input_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os(ENV).is_some()
            && std::env::var_os("ZELDA_NVN_FSR_WORLD_INPUTS").is_some_and(|v| v == "1")
    })
}

#[derive(Default)]
pub(super) struct World {
    waiting: Option<PathBuf>,
    active: Option<(PathBuf, u64, u64)>,
    pub(super) depth: Option<std::sync::Arc<super::depth_probe::Sample>>,
}

impl World {
    pub(super) fn new(path: Option<&Path>) -> Self {
        if world_input_enabled()
            && let Some(path) = path
        {
            eprintln!(
                "FSR world capture waiting: touch {}",
                path.join("arm-world").display()
            );
            Self {
                waiting: Some(path.to_owned()),
                ..Self::default()
            }
        } else {
            Self::default()
        }
    }

    pub(super) fn next_epoch(&mut self, device: &mut nvn::Device, epoch: u64) {
        self.depth = None;
        if let Some(path) = &self.waiting {
            match path.join("arm-world").try_exists() {
                Ok(true) => {
                    self.active = self.waiting.take().and_then(|path| {
                        let end = epoch.checked_add(1)?;
                        eprintln!("FSR world capture armed: guest epochs {epoch} and {end}");
                        Some((path, epoch, end))
                    });
                }
                Ok(false) => {}
                Err(error) => {
                    self.waiting = None;
                    eprintln!("FSR world capture trigger unavailable: {error}");
                }
            }
        }
        if let Some((_, first, last)) = &self.active {
            if (*first..=*last).contains(&epoch) {
                device.begin_scene_world_trace(epoch);
            } else {
                self.active = None;
                device.end_scene_world_trace();
            }
        }
    }

    pub(super) fn directory(&self, epoch: u64) -> Option<PathBuf> {
        let (root, first, last) = self.active.as_ref()?;
        (*first..=*last)
            .contains(&epoch)
            .then(|| root.join(format!("epoch-{epoch}")))
    }

    pub(super) fn capture_depth(
        &mut self,
        device: &nvn::Device,
        epoch: u64,
        candidate: &super::depth_probe::Candidate,
    ) -> Option<nvn::Program> {
        if self.depth.is_some() || self.directory(epoch).is_none() {
            return None;
        }
        match candidate.compile(device) {
            Ok((program, read)) => {
                self.depth = Some(std::sync::Arc::new(read));
                Some(program)
            }
            Err(error) => {
                eprintln!("FSR world capture epoch={epoch}: pre-depth read unavailable: {error}");
                None
            }
        }
    }

    pub(super) fn join_depth(&mut self, actual: &nvn::scene::SceneOrigin) {
        if self
            .depth
            .as_ref()
            .is_some_and(|sample| !sample.joins(actual))
        {
            self.depth = None;
        }
    }
}

pub(super) fn configure(input: [u32; 2], output: [u32; 2]) -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os(ENV)?);
    if input != [1280, 720] || output != [1920, 1080] {
        eprintln!("FSR capture declined: expected Quality 1280x720 -> 1920x1080");
        return None;
    }
    if !path.is_absolute() || !path.is_dir() {
        eprintln!("FSR capture declined: {ENV} must name an existing absolute private directory");
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o077 == 0)
        {
            eprintln!("FSR capture declined: {ENV} must be private (chmod 700)");
            return None;
        }
    }
    eprintln!("FSR capture waiting: touch {}", path.join("arm").display());
    Some(path)
}

pub(super) fn take_armed(path: &mut Option<PathBuf>) -> Option<PathBuf> {
    match path.as_ref()?.join("arm").try_exists() {
        Ok(true) => path.take(),
        Ok(false) => None,
        Err(error) => {
            *path = None;
            eprintln!("FSR capture trigger unavailable: {error}");
            None
        }
    }
}

pub(super) fn publish(
    join: &Join,
    source: u64,
    writer: Option<u64>,
    wsi: &str,
    frame: Option<u64>,
    captured: Option<CapturedFsr>,
) {
    let Some(path) = join.quality.clone() else {
        return;
    };
    let (Some(hdr_writer), Some(captured)) = (join.hdr_writer, captured) else {
        eprintln!(
            "FSR capture epoch={} withheld: no stable HDR writer or fault-validated handoff",
            join.epoch
        );
        return;
    };
    let mut receipt = format!(
        "epoch={} scene={} hdr_id={:#x} hdr_writer={hdr_writer} canvas_id={:?} canvas_writer={:?} window_id={source:#x} window_writer={writer:?} wsi={wsi} displayed_guest_frame={frame:?}\n",
        join.epoch, join.scene, join.hdr_id, join.canvas_id, join.canvas_writer,
    );
    let world = join.world.clone();
    let depth_source = join.depth_source.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("fsr-capture".into())
        .spawn(move || {
            let result = (|| {
                use std::fmt::Write as _;
                if let Some(world) = world {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::DirBuilderExt;
                        fs::DirBuilder::new().mode(0o700).create(&path)?;
                    }
                    #[cfg(not(unix))]
                    fs::create_dir(&path)?;
                    create(&path.join("world-lineage.txt"))?.write_all(world.as_bytes())?;
                    let origin_projection = captured
                        .with_origin_camera(|bytes| {
                            create(&path.join("origin-camera.raw"))?.write_all(bytes)?;
                            Ok::<_, io::Error>(super::depth_probe::projection(bytes))
                        })
                        .map_err(|e| io::Error::other(e.to_string()))??;
                    if let Some(source) = depth_source {
                        // This matched probe was issued before the origin
                        // marker on the same queue. The fault-validated
                        // retained-present completion covers that prefix.
                        let projection = unsafe {
                            source.read.with_completed_bytes(|bytes| {
                                create(&path.join("pre-depth-c3.raw"))?.write_all(bytes)?;
                                Ok::<_, io::Error>(super::depth_probe::projection(bytes))
                            })
                        }.map_err(|e| io::Error::other(e.to_string()))??;
                        writeln!(receipt, "pre-depth-c3.raw: exact 176 bytes physical={:#x}; before selected original VS 794d8482… draw", source.address).unwrap();
                        writeln!(receipt, "pre_depth_projection={projection:?} origin_projection={origin_projection:?}").unwrap();
                    } else {
                        writeln!(receipt, "pre-depth-c3.raw unavailable: no qualified pair-matching source").unwrap();
                    }
                }
                match captured.temporal() {
                    Ok(temporal) => writeln!(receipt, "temporal={temporal:?}").unwrap(),
                    Err(error) => writeln!(receipt, "temporal unavailable: {error}").unwrap(),
                }
                match captured.timing() {
                    Ok(timing) => writeln!(receipt, "gpu_timestamp_envelopes={timing:?}").unwrap(),
                    Err(error) => writeln!(receipt, "gpu timestamps unavailable: {error}").unwrap(),
                }
                dump(&path, "hdr.raw", &captured.hdr, &mut receipt)?;
                dump(&path, "fsr.raw", &captured.upscaled, &mut receipt)?;
                if let Some(()) = captured
                    .with_pass_colors(|before_rcas, reprojected| -> io::Result<()> {
                        create(&path.join("fsr-pre-rcas.raw"))?.write_all(before_rcas)?;
                        create(&path.join("fsr-reprojected.raw"))?.write_all(reprojected)?;
                        Ok(())
                    })
                    .map_err(|error| io::Error::other(error.to_string()))?
                    .transpose()?
                {
                    writeln!(receipt, "fsr-pre-rcas.raw: packed RGBA16F 1920×1080; original MLSR output used by RCAS").unwrap();
                    writeln!(receipt, "fsr-reprojected.raw: packed RGBA16F 1920×1080; history RGB selected by packaged FSR prepass, alpha is not a validity mask").unwrap();
                }
                dump_motion(&path, &captured, &mut receipt)?;
                match captured.window {
                    Ok(ref image) => dump(&path, "window-source.raw", image, &mut receipt)?,
                    Err(error) => writeln!(receipt, "window source unavailable: {error}").unwrap(),
                }
                create(&path.join("receipt.txt"))?.write_all(receipt.as_bytes())
            })();
            match result {
                Ok(()) => eprintln!("FSR capture complete: {}", path.display()),
                Err(error) => eprintln!("FSR capture failed at {}: {error}", path.display()),
            }
        })
    {
        eprintln!("FSR capture writer unavailable: {error}");
    }
}

fn dump(dir: &Path, name: &str, image: &CapturedColor, receipt: &mut String) -> io::Result<()> {
    use std::fmt::Write as _;
    let mut file = create(&dir.join(name))?;
    image
        .with_bytes(|bytes| file.write_all(bytes))
        .map_err(|error| io::Error::other(error.to_string()))??;
    let area = image.area();
    writeln!(
        receipt,
        "{name}: format={:?} xywh={area:?} tightly_packed",
        image.format(),
    )
    .unwrap();
    Ok(())
}

fn create(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

fn dump_motion(dir: &Path, capture: &CapturedFsr, receipt: &mut String) -> io::Result<()> {
    use std::fmt::Write as _;
    let mut file = create(&dir.join("motion.raw"))?;
    let (invalid, total, reasons) = capture
        .with_motion(|bytes, flow, depth| -> io::Result<_> {
            file.write_all(bytes)?;
            create(&dir.join("motion-flow.raw"))?.write_all(flow)?;
            create(&dir.join("captured-depth.raw"))?.write_all(depth)?;
            // scene_motion.comp emits 4 * renderExtent as its reject sentinel.
            // Binary16(5120), binary16(2880) for this capture's fixed Quality extent.
            let reject = [0x00, 0x6d, 0xa0, 0x69];
            let invalid = bytes
                .chunks_exact(4)
                .filter(|p| *p == reject.as_slice())
                .count();
            let mut reasons = [0usize; 9];
            for pixel in flow.chunks_exact(8) {
                let word = u16::from_le_bytes([pixel[6], pixel[7]]);
                let exponent = (word >> 10) & 31;
                let reason = match word {
                    0 => 0,
                    0x3c00..=0x5000 | 0x5400 | 0x5800 => {
                        ((1024 + (word & 1023)) >> (25 - exponent)) as usize
                    }
                    _ => 256,
                };
                for (bit, count) in reasons.iter_mut().enumerate() {
                    *count += usize::from(reason & (1 << bit) != 0);
                }
            }
            Ok((invalid, bytes.len() / 4, reasons))
        })
        .map_err(|error| io::Error::other(error.to_string()))??;
    writeln!(
        receipt,
        "motion.raw: format=R16G16_SFLOAT xywh=[0, 0, 1280, 720] tightly_packed sentinel_pixels={invalid}/{total}",
    )
    .unwrap();
    writeln!(
        receipt,
        "motion-flow.raw: RGBA16F xy=raw_jittered_camera_displacement z=qualified w=reject_mask_or_camera; counts [radiance_mismatch, unused, unused, depth_mismatch, reset, invalid_geometry, accepted_camera, accepted_same_layer, invalid_mask]={reasons:?}",
    ).unwrap();
    writeln!(receipt, "captured-depth.raw: format=D32_SFLOAT xywh=[0, 0, 1280, 720] tightly_packed; exact FSR slot").unwrap();
    Ok(())
}
