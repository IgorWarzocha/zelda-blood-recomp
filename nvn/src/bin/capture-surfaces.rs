//! Compare two captured attachments across a device-local surface overwrite.
use nvn::{ColourFormat, Device};
use std::{error::Error, fs};

fn main() -> Result<(), Box<dyn Error>> {
    // SAFETY: process entry, before this process starts a thread or opens
    // Vulkan. A value already set by the user is left unchanged.
    unsafe { native_vk::reserve_shader_disk_cache() };
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [format, width, height, before_path, after_path] = args.as_slice() else {
        return Err(
            "usage: capture-surfaces {b10g11r11|rgba8} WIDTH HEIGHT INITIAL REPLACEMENT".into(),
        );
    };
    let format = match format.as_str() {
        "b10g11r11" => ColourFormat::B10G11R11,
        "rgba8" => ColourFormat::Rgba8,
        _ => return Err("unsupported packed colour format".into()),
    };
    let width: u32 = width.parse()?;
    let height: u32 = height.parse()?;
    let size = u64::from(width)
        .checked_mul(height.into())
        .and_then(|n| n.checked_mul(4))
        .ok_or("extent overflow")?;
    let before = fs::read(before_path)?;
    let after = fs::read(after_path)?;
    if size == 0 || before.len() as u64 != size || after.len() != before.len() || before == after {
        return Err("need distinct, tightly packed captures at the declared extent".into());
    }
    let renderer =
        native_vk::GameRenderer::open().map_err(|e| format!("open GameRenderer: {e:?}"))?;
    let mut device = Device::on_renderer(&renderer)?;
    let base = 0x10000;
    let pool = device.pool(size.checked_mul(4).ok_or("allocation overflow")?, false)?;
    device.map(base, &pool, 0, pool.size())?;
    let second = base + size;
    let out = base + size * 2;
    let seed = device.compile(|r| {
        r.upload(base, &before)?;
        r.upload(second, &after)
    })?;
    device.submit(&[seed])?;
    let (surface, _) = device.import_surface(base, width, height, format)?;
    let first = device.compile(|r| r.read_surface(&surface, out))?;
    device.submit(&[first])?;
    let update = device.compile(|r| r.write_surface(second, &surface))?;
    let export = device.compile(|r| r.read_surface(&surface, out + size))?;
    let pair = [update, export];
    device.submit(&pair)?;
    let receipt = device.submit(&pair)?;
    drop(pair);
    drop(surface);
    let result = device.read(out, size * 2)?;
    let (left, right) = result.split_at(before.len());
    if left != before || right != after {
        return Err("device bytes differ from captured attachments".into());
    }
    println!(
        "device={} format={format:?} extent={width}x{height} bytes_per_surface={size} verified_surfaces=2 reused_programs=2 last_image_submission={}",
        device.name(),
        receipt.value()
    );
    Ok(())
}
