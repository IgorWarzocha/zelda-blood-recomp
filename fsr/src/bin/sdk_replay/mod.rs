mod capture;
mod gpu;
use ash::vk;
use capture::{Capture, OUTPUT, RENDER, Result};
use fsr::sdk::{SdkCamera, SdkFrame, SdkUpscaler};
use gpu::{Buffer, Commands, Gpu, Image};
use std::{fs, path::PathBuf};

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() < 8 {
        return Err("usage: sdk-replay <adapter.so> <SDK DLL dir> <frame-ms> <sharpness> <metres-per-unit> <output-dir> <epoch-dir> <next-epoch-dir> [...]".into());
    }
    let scalar =
        |i: usize| -> Result<f32> { Ok(args[i].to_str().ok_or("scalar must be UTF-8")?.parse()?) };
    let delta_ms = scalar(2)?;
    let sharpness = scalar(3)?;
    let meters_per_unit = scalar(4)?;
    if !delta_ms.is_finite()
        || delta_ms <= 0.0
        || !meters_per_unit.is_finite()
        || meters_per_unit <= 0.0
        || !(0.0..=1.0).contains(&sharpness)
    {
        return Err("invalid replay parameters".into());
    }
    let output_dir = PathBuf::from(&args[5]);
    // Existing private capture directory and a new private output directory.
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(&output_dir)?;
    let gpu = Gpu::open()?;
    let input = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
    let color = Image::new(
        &gpu,
        RENDER,
        vk::Format::B10G11R11_UFLOAT_PACK32,
        input,
        vk::ImageAspectFlags::COLOR,
    )?;
    let depth = Image::new(
        &gpu,
        RENDER,
        vk::Format::D32_SFLOAT,
        input | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
        vk::ImageAspectFlags::DEPTH,
    )?;
    let motion = Image::new(
        &gpu,
        RENDER,
        vk::Format::R16G16_SFLOAT,
        input,
        vk::ImageAspectFlags::COLOR,
    )?;
    let output = Image::new(
        &gpu,
        OUTPUT,
        vk::Format::R16G16B16A16_SFLOAT,
        vk::ImageUsageFlags::STORAGE
            | vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST,
        vk::ImageAspectFlags::COLOR,
    )?;
    let plane = (RENDER[0] * RENDER[1] * 4) as usize;
    let upload = Buffer::new(&gpu, plane * 3, vk::BufferUsageFlags::TRANSFER_SRC)?;
    let readback = Buffer::new(
        &gpu,
        (OUTPUT[0] * OUTPUT[1] * 8) as usize,
        vk::BufferUsageFlags::TRANSFER_DST,
    )?;
    let mut sdk = unsafe {
        SdkUpscaler::from_device(
            &PathBuf::from(&args[0]),
            &PathBuf::from(&args[1]),
            &gpu.instance,
            gpu.physical,
            gpu.device.handle(),
            RENDER,
            OUTPUT,
            gpu.clone(),
        )?
    };
    // Commands drop first, including on failure, before destroying the provider.
    let cmd = Commands::new(&gpu)?;
    use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as S};
    let mut previous: Option<u64> = None;
    for path in &args[6..] {
        let capture = Capture::read(&PathBuf::from(path))?;
        if previous.is_some_and(|epoch| epoch.checked_add(1) != Some(capture.epoch)) {
            return Err("captures must be consecutive, in original guest epoch order".into());
        }
        let first = previous.is_none();
        upload.write([&capture.color, &capture.depth, &capture.motion])?;
        cmd.begin()?;
        for (index, image) in [&color, &depth, &motion].into_iter().enumerate() {
            image.transition(
                cmd.raw,
                if first {
                    L::UNDEFINED
                } else {
                    L::SHADER_READ_ONLY_OPTIMAL
                },
                L::TRANSFER_DST_OPTIMAL,
                if first { A::NONE } else { A::SHADER_READ },
                A::TRANSFER_WRITE,
                if first { S::NONE } else { S::COMPUTE_SHADER },
                S::COPY,
            );
            unsafe {
                gpu.device.cmd_copy_buffer_to_image(
                    cmd.raw,
                    upload.raw,
                    image.raw,
                    L::TRANSFER_DST_OPTIMAL,
                    &[image.region((index * plane) as u64)],
                )
            };
            image.transition(
                cmd.raw,
                L::TRANSFER_DST_OPTIMAL,
                L::SHADER_READ_ONLY_OPTIMAL,
                A::TRANSFER_WRITE,
                A::SHADER_READ,
                S::COPY,
                S::COMPUTE_SHADER,
            );
        }
        output.transition(
            cmd.raw,
            if first {
                L::UNDEFINED
            } else {
                L::TRANSFER_SRC_OPTIMAL
            },
            L::TRANSFER_DST_OPTIMAL,
            if first { A::NONE } else { A::TRANSFER_READ },
            A::TRANSFER_WRITE,
            if first { S::NONE } else { S::COPY },
            S::CLEAR,
        );
        // Sentinel detects untouched pixels, even when memory is recycled from the previous replay.
        unsafe {
            gpu.device.cmd_clear_color_image(
                cmd.raw,
                output.raw,
                L::TRANSFER_DST_OPTIMAL,
                &vk::ClearColorValue {
                    float32: [f32::NAN; 4],
                },
                &[vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1)],
            )
        };
        output.transition(
            cmd.raw,
            L::TRANSFER_DST_OPTIMAL,
            L::GENERAL,
            A::TRANSFER_WRITE,
            A::SHADER_WRITE,
            S::CLEAR,
            S::COMPUTE_SHADER,
        );
        // The previous dispatch's persistent SDK resources must be visible to the next.
        let history = vk::MemoryBarrier2::default()
            .src_stage_mask(S::COMPUTE_SHADER)
            .src_access_mask(A::SHADER_WRITE)
            .dst_stage_mask(S::COMPUTE_SHADER)
            .dst_access_mask(A::SHADER_READ | A::SHADER_WRITE);
        unsafe {
            gpu.device.cmd_pipeline_barrier2(
                cmd.raw,
                &vk::DependencyInfo::default().memory_barriers(&[history]),
            )
        };
        cmd.finish()?;
        cmd.begin()?;
        let frame = SdkFrame {
            command: cmd.raw,
            color: color.sdk,
            depth: depth.sdk,
            motion: motion.sdk,
            output: output.sdk,
            camera: SdkCamera {
                jitter: capture.jitter,
                reset: u32::from(first || capture.reset),
                fov_y: capture.fov,
                near_plane: capture.near,
                far_plane: capture.far,
                valid: 1,
            },
            motion_scale: [1.0; 2],
            meters_per_unit,
            delta_ms,
            pre_exposure: 1.0,
            sharpness,
            sharpen: 1,
        };
        let start = std::time::Instant::now();
        unsafe { sdk.record(&frame)? };
        let record_ms = start.elapsed().as_secs_f64() * 1000.0;
        cmd.finish()?;
        let completed_ms = start.elapsed().as_secs_f64() * 1000.0;
        cmd.begin()?;
        output.transition(
            cmd.raw,
            L::GENERAL,
            L::TRANSFER_SRC_OPTIMAL,
            A::SHADER_WRITE,
            A::TRANSFER_READ,
            S::COMPUTE_SHADER,
            S::COPY,
        );
        unsafe {
            gpu.device.cmd_copy_image_to_buffer(
                cmd.raw,
                output.raw,
                L::TRANSFER_SRC_OPTIMAL,
                readback.raw,
                &[output.region(0)],
            );
            let host = vk::BufferMemoryBarrier2::default()
                .buffer(readback.raw)
                .size(vk::WHOLE_SIZE)
                .src_stage_mask(S::COPY)
                .src_access_mask(A::TRANSFER_WRITE)
                .dst_stage_mask(S::HOST)
                .dst_access_mask(A::HOST_READ)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
            gpu.device.cmd_pipeline_barrier2(
                cmd.raw,
                &vk::DependencyInfo::default().buffer_memory_barriers(&[host]),
            );
        }
        cmd.finish()?;
        let bytes = readback.read()?;
        // Reject unwritten/constant/nonfinite RGB output instead of equating API success with pixels.
        let mut low = [f32::INFINITY; 3];
        let mut high = [f32::NEG_INFINITY; 3];
        for pixel in bytes.chunks_exact(8) {
            for (i, channel) in pixel[..6].chunks_exact(2).enumerate() {
                let value = half(u16::from_le_bytes(channel.try_into().unwrap()));
                if !value.is_finite() {
                    return Err("SDK emitted nonfinite RGB".into());
                }
                low[i] = low[i].min(value);
                high[i] = high[i].max(value);
            }
        }
        if (0..3).all(|i| high[i] <= low[i]) {
            return Err("SDK emitted constant RGB".into());
        }
        fs::write(
            output_dir.join(format!("epoch-{}-sdk.raw", capture.epoch)),
            bytes,
        )?;
        eprintln!(
            "epoch={} reset={} record_ms={record_ms:.3} record_submit_wait_ms={completed_ms:.3} rgb_min={low:?} rgb_max={high:?}",
            capture.epoch, frame.camera.reset
        );
        previous = Some(capture.epoch);
    }
    Ok(())
}

fn half(value: u16) -> f32 {
    let sign = if value & 0x8000 == 0 { 1.0 } else { -1.0 };
    let mantissa = (value & 1023) as f32;
    match (value >> 10) & 31 {
        0 => sign * mantissa * 2.0f32.powi(-24),
        31 => f32::NAN,
        exponent => sign * (1.0 + mantissa / 1024.0) * 2.0f32.powi(exponent as i32 - 15),
    }
}
