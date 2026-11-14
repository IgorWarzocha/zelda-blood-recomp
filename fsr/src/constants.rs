//! Per-frame constant buffers: MLSR, SPD, and RCAS.

#[repr(C)]
#[derive(Clone, Copy)]
struct Mlsr {
    inv_size: [f32; 2],
    scale: [f32; 2],
    inv_scale: [f32; 2],
    jitter: [f32; 2],
    mv_scale: [f32; 2],
    tex_size: [f32; 2],
    max_render_size: [f32; 2],
    mv_jitter_cancellation: [f32; 2],
    width: u32,
    height: u32,
    reset: u32,
    width_lr: u32,
    height_lr: u32,
    pre_exposure: f32,
    previous_pre_exposure: f32,
    rcas_enabled: u32,
    rcas_sharpness: f32,
    pad: f32,
}

// The owned GPU temporal shader patches these words without changing private assets.
const _: () = {
    assert!(std::mem::offset_of!(Mlsr, jitter) == 24);
    assert!(std::mem::offset_of!(Mlsr, reset) == 72);
    assert!(std::mem::offset_of!(Mlsr, previous_pre_exposure) == 88);
    assert!(std::mem::size_of::<Mlsr>() == 104);
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Spd {
    mips: u32,
    work_groups: u32,
    offset: [u32; 2],
    inv_input_size: [f32; 2],
    pre_exposure: f32,
    pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rcas {
    config: [u32; 4],
    pre_exposure: f32,
    pad: [u32; 3],
}

pub struct Pack {
    pub mlsr: Vec<u8>,
    pub spd: Vec<u8>,
    pub rcas: Vec<u8>,
}

pub fn pack(
    output: (u32, u32),
    render: (u32, u32),
    jitter: [f32; 2],
    motion_scale: [f32; 2],
    pre_exposure: f32,
    previous_pre_exposure: f32,
    reset: bool,
    sharpen: bool,
    sharpness: f32,
) -> Pack {
    let (ow, oh) = output;
    let (rw, rh) = render;
    let scale_x = ow as f32 / rw as f32;
    let scale_y = oh as f32 / rh as f32;
    let mlsr = Mlsr {
        inv_size: [1.0 / ow as f32, 1.0 / oh as f32],
        scale: [scale_x, scale_y],
        inv_scale: [1.0 / scale_x, 1.0 / scale_y],
        jitter,
        mv_scale: [motion_scale[0] / rw as f32, motion_scale[1] / rh as f32],
        tex_size: [ow as f32, oh as f32],
        max_render_size: [ow as f32, oh as f32],
        mv_jitter_cancellation: [0.0, 0.0],
        width: ow,
        height: oh,
        reset: u32::from(reset),
        width_lr: rw,
        height_lr: rh,
        pre_exposure,
        previous_pre_exposure,
        rcas_enabled: u32::from(sharpen),
        rcas_sharpness: sharpness,
        pad: 0.0,
    };
    let mut mips = 0u32;
    let mut extent = rw.max(rh);
    while extent > 1 && mips < 12 {
        extent >>= 1;
        mips += 1;
    }
    let spd = Spd {
        mips,
        work_groups: super::passes::ceil_div(rw, 64) * super::passes::ceil_div(rh, 64),
        offset: [0, 0],
        inv_input_size: [1.0 / rw as f32, 1.0 / rh as f32],
        pre_exposure,
        pad: 0.0,
    };
    let amount = sharpness.clamp(0.0, 1.0);
    let linear = (-(2.0 - 2.0 * amount)).exp2();
    let mut config = [0u32; 4];
    config[0] = linear.to_bits();
    let half = u32::from(float_to_half(linear));
    config[1] = half | (half << 16);
    let rcas = Rcas {
        config,
        pre_exposure,
        pad: [0, 0, 0],
    };
    Pack {
        mlsr: bytes(&mlsr),
        spd: bytes(&spd),
        rcas: bytes(&rcas),
    }
}

fn bytes<T>(value: &T) -> Vec<u8> {
    let ptr = value as *const T as *const u8;
    unsafe { std::slice::from_raw_parts(ptr, std::mem::size_of::<T>()) }.to_vec()
}

/// Round to nearest even, matching the C helper. Denormals become zero.
fn float_to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mant = bits & 0x7f_ffff;
    if exp <= 0 {
        return sign;
    }
    if exp >= 31 {
        return sign | 0x7c00;
    }
    let mut half = sign as u32 | ((exp as u32) << 10) | (mant >> 13);
    let rest = mant & 0x1fff;
    if rest > 0x1000 || (rest == 0x1000 && half & 1 == 1) {
        half += 1;
    }
    half as u16
}
