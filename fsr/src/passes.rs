//! The 29 dispatches and their group counts (`vk_fsr411.cpp`).

pub const PASSES: [&str; 29] = [
    "spd",
    "prepass",
    "pass0_post",
    "pass1",
    "pass1_post",
    "pass2",
    "pass2_post",
    "pass3",
    "pass3_post",
    "pass4",
    "pass4_post",
    "pass5",
    "pass5_post",
    "pass6",
    "pass6_post",
    "pass7",
    "pass7_post",
    "pass8",
    "pass8_post",
    "pass9",
    "pass9_post",
    "pass10",
    "pass10_post",
    "pass11",
    "pass11_post",
    "pass12",
    "pass12_post",
    "postpass",
    "rcas",
];

const RUN_LEVEL: [u32; 13] = [1, 1, 1, 2, 2, 2, 3, 3, 3, 3, 2, 2, 1];
const POST_LEVEL: [u32; 13] = [1, 1, 1, 2, 2, 2, 3, 3, 3, 2, 2, 1, 1];

pub fn ceil_div(a: u32, b: u32) -> u32 {
    if b == 0 {
        return 0;
    }
    a.saturating_add(b - 1) / b
}

/// Group counts for one pass. `local_x` is the shader's local size, used by the border clears.
pub fn dispatch_groups(
    name: &str,
    output: (u32, u32),
    render: (u32, u32),
    local_x: u32,
) -> Option<(u32, u32)> {
    let (ow, oh) = output;
    let (rw, rh) = render;
    let aw = ow.saturating_add(7) & !7;
    let ah = oh.saturating_add(7) & !7;
    let tier2160 = ow > 1920 || oh > 1080;
    if name == "spd" {
        return Some((ceil_div(rw, 64), ceil_div(rh, 64)));
    }
    if name == "rcas" {
        return Some((ceil_div(aw, 16), ceil_div(ah, 16)));
    }
    if name == "prepass" {
        return Some((ceil_div(aw, 16), ceil_div(ah, 16)));
    }
    if name == "postpass" {
        return Some((ceil_div(aw, 32), ceil_div(ah, 32)));
    }
    if let Some(index) = post_index(name) {
        let level = POST_LEVEL[index];
        let w = aw >> level;
        let h = ah >> level;
        let align = 4u32;
        let tier_w = if tier2160 { 3840 } else { 1920 };
        let tier_h = if tier2160 { 2160 } else { 1080 };
        let tw = (tier_w >> level) + align - 1;
        let th = tier_h >> level;
        let kx = (tw / align * align + 1 - w).min(align + 1);
        let ky = (th + 1 - h).min(1);
        let threads = (w + 1 + kx) + h + h * kx + (w + 1 + kx) * ky;
        return Some((ceil_div(threads, local_x.max(1)), 1));
    }
    let index = model_index(name)?;
    let level = RUN_LEVEL[index];
    Some((ceil_div(aw >> level, 64), ceil_div(ah >> level, 1)))
}

fn post_index(name: &str) -> Option<usize> {
    let rest = name.strip_suffix("_post")?;
    if rest == "pass0" {
        return Some(0);
    }
    let number = rest.strip_prefix("pass")?.parse::<usize>().ok()?;
    (number < POST_LEVEL.len()).then_some(number)
}

fn model_index(name: &str) -> Option<usize> {
    let number = name.strip_prefix("pass")?.parse::<usize>().ok()?;
    (number < RUN_LEVEL.len() && number > 0).then_some(number)
}
