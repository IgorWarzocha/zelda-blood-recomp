//! Private one-shot capture of the scene that actually reaches guest present.
use super::pixels::Join;
use nvn::scene::{CapturedColor, CapturedFsr};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

const ENV: &str = "ZELDA_NVN_FSR_CAPTURE_DIR";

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
    if let Err(error) = std::thread::Builder::new()
        .name("fsr-capture".into())
        .spawn(move || {
            let result = (|| {
                use std::fmt::Write as _;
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
    let (invalid, total) = capture
        .with_motion(|bytes| -> io::Result<_> {
            file.write_all(bytes)?;
            // scene_motion.comp emits 4 * renderExtent as its reject sentinel.
            // Binary16(5120), binary16(2880) for this capture's fixed Quality extent.
            let reject = [0x00, 0x6d, 0xa0, 0x69];
            let invalid = bytes
                .chunks_exact(4)
                .filter(|p| *p == reject.as_slice())
                .count();
            Ok((invalid, bytes.len() / 4))
        })
        .map_err(|error| io::Error::other(error.to_string()))??;
    writeln!(
        receipt,
        "motion.raw: format=R16G16_SFLOAT xywh=[0, 0, 1280, 720] tightly_packed sentinel_pixels={invalid}/{total}",
    )
    .unwrap();
    Ok(())
}
