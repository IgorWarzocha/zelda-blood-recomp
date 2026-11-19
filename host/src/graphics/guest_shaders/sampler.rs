use super::*;
use nvn::abi as vk;

const PARAMETERS: usize = 44;

pub(super) fn native(
    p: &[u8; PARAMETERS],
    caps: &nvn::GpuCaps,
) -> Result<vk::SamplerCreateInfo<'static>, BootFault> {
    if p[0] > 5 || p[1] > 1 || p[5] > 1 || !(1..=8).contains(&p[6]) || p[7] != 0 {
        return Err(fault(
            "unsupported NVN sampler filter, comparison or reduction mode",
        ));
    }
    let f = |at: usize| f32::from_le_bytes(p[at..at + 4].try_into().unwrap());
    let wrap = |mode| {
        Ok(match mode {
            // The native shader applies the missing legacy wrap transforms
            // using the raw modes attached to each compiled sampler element.
            0 | 2 | 4 | 5 => vk::SamplerAddressMode::CLAMP_TO_BORDER,
            1 => vk::SamplerAddressMode::REPEAT,
            3 if caps.mirror_clamp => vk::SamplerAddressMode::MIRROR_CLAMP_TO_EDGE,
            3 => return Err(fault("NVN sampler mirror-clamp feature is unavailable")),
            6 => vk::SamplerAddressMode::MIRRORED_REPEAT,
            7 => vk::SamplerAddressMode::CLAMP_TO_EDGE,
            _ => return Err(fault("invalid NVN sampler wrap mode")),
        })
    };
    let border = match [f(24), f(28), f(32), f(36)] {
        [0., 0., 0., 0.] => vk::BorderColor::FLOAT_TRANSPARENT_BLACK,
        [0., 0., 0., 1.] => vk::BorderColor::FLOAT_OPAQUE_BLACK,
        [1., 1., 1., 1.] => vk::BorderColor::FLOAT_OPAQUE_WHITE,
        _ => return Err(fault("unsupported NVN custom sampler border")),
    };
    let filter = |linear| {
        if linear {
            vk::Filter::LINEAR
        } else {
            vk::Filter::NEAREST
        }
    };
    let (min_lod, max_lod) = (f(8), if p[0] < 2 { 0. } else { f(12) });
    if ![min_lod, max_lod, f(16), f(20)]
        .into_iter()
        .all(f32::is_finite)
        || min_lod > max_lod
    {
        return Err(fault("invalid NVN sampler LOD or anisotropy"));
    }
    if f(16).abs() > caps.limits.max_sampler_lod_bias
        || (f(20) > 1.0
            && (caps.core.sampler_anisotropy == 0 || f(20) > caps.limits.max_sampler_anisotropy))
    {
        return Err(fault(
            "NVN sampler exceeds consuming device's LOD or anisotropy limits",
        ));
    }
    Ok(vk::SamplerCreateInfo::default()
        .min_filter(filter(p[0] & 1 != 0))
        .mag_filter(filter(p[1] != 0))
        .mipmap_mode(if p[0] >= 4 {
            vk::SamplerMipmapMode::LINEAR
        } else {
            vk::SamplerMipmapMode::NEAREST
        })
        .address_mode_u(wrap(p[2])?)
        .address_mode_v(wrap(p[3])?)
        .address_mode_w(wrap(p[4])?)
        .mip_lod_bias(f(16))
        .min_lod(min_lod)
        .max_lod(max_lod)
        .anisotropy_enable(f(20) > 1.)
        .max_anisotropy(f(20).max(1.))
        .compare_enable(p[5] != 0)
        .compare_op(vk::CompareOp::from_raw(i32::from(p[6]) - 1))
        .border_color(border))
}

pub(crate) fn parameters(
    call: &Call<'_>,
    address: u64,
    builder: bool,
) -> Result<[u8; PARAMETERS], BootFault> {
    if builder {
        let start = address
            .checked_add(8)
            .ok_or_else(|| fault("NVN sampler builder address"))?;
        return call.read_array::<PARAMETERS>(start);
    }
    let object = call.read_array::<{ PARAMETERS + 4 }>(address)?;
    if &object[..4] != b"SMP\0" {
        return Err(fault(format!("uninitialized NVN sampler {address:#x}")));
    }
    Ok(object[4..].try_into().unwrap())
}

fn query(call: &mut Call<'_>, name: &str) -> Result<bool, BootFault> {
    let (builder, kind) = if let Some(kind) = name.strip_prefix("nvnSamplerBuilderGet") {
        (true, kind)
    } else if let Some(kind) = name.strip_prefix("nvnSamplerGet") {
        (false, kind)
    } else {
        return Ok(false);
    };
    let x = call.cpu.x;
    if builder && kind == "Device" {
        call.cpu.x[0] = u64::from_le_bytes(call.read_array::<8>(x[0])?);
        return Ok(true);
    }
    let integer_fields: &[usize] = match kind {
        "MinMagFilter" => &[0, 1],
        "WrapMode" => &[2, 3, 4],
        "Compare" => &[5, 6],
        "LodClamp" | "LodBias" | "MaxAnisotropy" | "BorderColor" | "ReductionFilter" => &[],
        "LodSnap" if builder => &[],
        _ => return Ok(false),
    };
    let p = parameters(call, x[0], builder)?;
    if !integer_fields.is_empty() {
        for (&field, &output) in integer_fields.iter().zip(&x[1..]) {
            call.write(output, &u32::from(p[field]).to_le_bytes())?;
        }
        return Ok(true);
    }
    let float = |offset: usize| f32::from_le_bytes(p[offset..offset + 4].try_into().unwrap());
    match kind {
        "LodClamp" => {
            call.write(x[1], &p[8..12])?;
            call.write(x[2], &p[12..16])?;
        }
        "LodBias" => call.cpu.set_vsf32(0, float(16)),
        "MaxAnisotropy" => call.cpu.set_vsf32(0, float(20)),
        "BorderColor" => call.write(x[1], &p[24..40])?,
        "LodSnap" => call.cpu.set_vsf32(0, float(40)),
        "ReductionFilter" => call.cpu.x[0] = u64::from(p[7]),
        _ => unreachable!("query kind checked above"),
    }
    Ok(true)
}

pub(in crate::graphics) fn invoke(call: &mut Call<'_>, name: &str) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let address = x[0];
    let at = |offset| {
        address
            .checked_add(offset)
            .ok_or_else(|| fault("NVN sampler address"))
    };
    let float = |i: usize| (call.cpu.v[i] as u32).to_le_bytes();
    match name {
        "nvnDeviceGetTextureHandle" if x[1] < 1 << 20 && x[2] < 1 << 12 => {
            call.cpu.x[0] = x[1] | (x[2] << 20)
        }
        "nvnDeviceGetImageHandle" | "nvnDeviceGetTexelFetchHandle" if x[1] < 1 << 20 => {
            call.cpu.x[0] = x[1]
        }
        "nvnDeviceGetSeparateTextureHandle" => call.cpu.x[0] = (x[1] as i32 as i64) as u64,
        "nvnDeviceGetSeparateSamplerHandle" => call.cpu.x[0] = ((x[1] as i32 as i64) as u64) << 20,
        "nvnDeviceGetTextureHandle"
        | "nvnDeviceGetImageHandle"
        | "nvnDeviceGetTexelFetchHandle" => {
            return Err(fault("NVN handle slot exceeds encoded range"));
        }
        "nvnSamplerBuilderSetDefaults" => {
            let device = call.read_array::<8>(address)?;
            let mut bytes = [0; 56];
            bytes[..8].copy_from_slice(&device);
            bytes[8..16].copy_from_slice(&[4, 1, 1, 1, 1, 0, 2, 0]);
            bytes[16..20].copy_from_slice(&(-1000f32).to_le_bytes());
            bytes[20..24].copy_from_slice(&1000f32.to_le_bytes());
            bytes[28..32].copy_from_slice(&1f32.to_le_bytes());
            call.write(address, &bytes)?;
        }
        "nvnSamplerBuilderSetDevice" => call.write(address, &x[1].to_le_bytes())?,
        "nvnSamplerBuilderSetMinMagFilter" => call.write(at(8)?, &[x[1] as u8, x[2] as u8])?,
        "nvnSamplerBuilderSetWrapMode" => {
            call.write(at(10)?, &[x[1] as u8, x[2] as u8, x[3] as u8])?
        }
        "nvnSamplerBuilderSetCompare" => call.write(at(13)?, &[x[1] as u8, x[2] as u8])?,
        "nvnSamplerBuilderSetReductionFilter" if x[1] <= 2 => call.write(at(15)?, &[x[1] as u8])?,
        "nvnSamplerBuilderSetReductionFilter" => {
            return Err(fault("invalid sampler reduction mode"));
        }
        "nvnSamplerBuilderSetLodClamp" => {
            let mut bounds = [0; 8];
            bounds[..4].copy_from_slice(&float(0));
            bounds[4..].copy_from_slice(&float(1));
            call.write(at(16)?, &bounds)?;
        }
        "nvnSamplerBuilderSetLodBias" => call.write(at(24)?, &float(0))?,
        "nvnSamplerBuilderSetMaxAnisotropy" => call.write(at(28)?, &float(0))?,
        "nvnSamplerBuilderSetBorderColor" => call.write(at(32)?, &call.read(x[1], 16)?)?,
        "nvnSamplerBuilderSetLodSnap" => call.write(at(48)?, &float(0))?,
        "nvnSamplerInitialize" => {
            let mut object = [0; PARAMETERS + 4];
            object[..4].copy_from_slice(b"SMP\0");
            object[4..].copy_from_slice(&parameters(call, x[1], true)?);
            call.write(address, &object)?;
            call.cpu.x[0] = 1;
        }
        "nvnSamplerFinalize" => call.write(address, &[0; 4])?,
        _ => return query(call, name),
    }
    Ok(true)
}
