use std::{fs, path::Path};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const RENDER: [u32; 2] = [1280, 720];
pub const OUTPUT: [u32; 2] = [1920, 1080];

pub struct Capture {
    pub epoch: u64,
    pub color: Vec<u8>,
    pub depth: Vec<u8>,
    pub motion: Vec<u8>,
    pub jitter: [f32; 2],
    pub reset: bool,
    pub near: f32,
    pub far: f32,
    pub fov: f32,
}

impl Capture {
    pub fn read(dir: &Path) -> Result<Self> {
        let receipt = fs::read_to_string(dir.join("receipt.txt"))?;
        let epoch: u64 = receipt
            .split_whitespace()
            .next()
            .and_then(|s| s.strip_prefix("epoch="))
            .ok_or("missing completed scene epoch")?
            .parse()?;
        for expected in [
            "hdr.raw: format=B10G11R11_UFLOAT_PACK32",
            "motion.raw: format=R16G16_SFLOAT",
            "captured-depth.raw: format=D32_SFLOAT",
            "fsr.raw: format=R16G16B16A16_SFLOAT",
        ] {
            if !receipt.lines().any(|line| line.starts_with(expected)) {
                return Err(format!("missing qualified capture format: {expected}").into());
            }
        }
        let temporal = receipt
            .lines()
            .find_map(|line| line.strip_prefix("temporal=CapturedTemporal { jitter: ["))
            .ok_or("missing captured temporal values")?;
        let (jitter, tail) = temporal.split_once(']').ok_or("invalid jitter")?;
        let (x, y) = jitter.split_once(',').ok_or("invalid jitter")?;
        let jitter: [f32; 2] = [x.trim().parse()?, y.trim().parse()?];
        let reset = match tail.split_once("gpu_reset: ").map(|(_, s)| s.trim()) {
            Some("true }") => true,
            Some("false }") => false,
            _ => return Err("invalid captured reset".into()),
        };
        let camera = fs::read(dir.join("origin-camera.raw"))?;
        if camera.len() != 336 {
            return Err("expected exact 21-row origin camera".into());
        }
        let word = |row: usize, column: usize| {
            let offset = (row * 4 + column) * 4;
            f32::from_le_bytes(camera[offset..offset + 4].try_into().unwrap())
        };
        let near = word(14, 0);
        let far = word(14, 1);
        let fov = 2.0 * (1.0 / word(8, 1)).atan();
        let expected = [-word(7, 2) * 640.0, word(8, 2) * 360.0];
        if !camera
            .chunks_exact(4)
            .all(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()).is_finite())
            || near <= 0.0
            || far <= near
            || word(8, 1) <= 0.0
            || jitter
                .iter()
                .zip(expected)
                .any(|(a, b)| !a.is_finite() || (a - b).abs() > 1e-4)
        {
            return Err("camera/temporal receipt mismatch".into());
        }
        let input = |name: &str| -> Result<Vec<u8>> {
            let bytes = fs::read(dir.join(name))?;
            if bytes.len() != (RENDER[0] * RENDER[1] * 4) as usize {
                return Err(format!("unexpected {name} size").into());
            }
            Ok(bytes)
        };
        Ok(Self {
            epoch,
            color: input("hdr.raw")?,
            depth: input("captured-depth.raw")?,
            motion: input("motion.raw")?,
            jitter,
            reset,
            near,
            far,
            fov,
        })
    }
}
