//! Runtime-qualified roots for the private high-resolution domain experiment.
use shader::native::ScenePostprocessStage;

pub(super) struct Parameters {
    pub(super) words: Vec<(usize, u32)>,
    pub(super) groups: Option<[u32; 3]>,
}

/// Offsets address compute driver C0, including its sixteen-byte header.
/// Matching roots qualify this experiment; they do not prove equivalence of
/// the model's neighbourhoods or its chosen tiling at a different resolution.
pub(super) fn parameters(
    stage: ScenePostprocessStage,
    driver: &[u8],
    old_input: [u32; 2],
    new_input: [u32; 2],
    output: [u32; 2],
    original_groups: [u32; 3],
) -> Result<Parameters, String> {
    if [old_input, new_input, output]
        .into_iter()
        .flatten()
        .any(|n| !(2..=65535).contains(&n))
    {
        return Err("scene root domain must be within 2..=65535".into());
    }
    let roots = Roots(driver);
    let mut plan = Parameters {
        words: Vec::new(),
        groups: None,
    };
    use ScenePostprocessStage::*;
    match stage {
        TileClassify | TileResolve | Pack => {
            // Guest f14e3720 pushes the same scalar block before all three
            // dispatches. C0+20/+24 describe the external lookup, not the scene.
            roots.zero(&[0x60, 0x64, 0x70, 0x74])?;
            bounds(&roots, &mut plan, old_input, new_input)?;
            for (at, old, new) in [
                (0x10, old_input[0], new_input[0]),
                (0x14, old_input[1], new_input[1]),
            ] {
                roots.expect(at, (1.0 / old as f32).to_bits())?;
                plan.words.push((at, (1.0 / new as f32).to_bits()));
            }
            if stage == TileClassify {
                plan.groups = Some([new_input[0].div_ceil(32), new_input[1].div_ceil(24), 1]);
            } else if stage == Pack {
                // Original body +0x30..0x70: x=16*CTA.x+(tid&7),
                // y=16*CTA.y+(tid>>3), second x=x+8. Both stores are bounded.
                plan.groups = Some([new_input[0].div_ceil(16), new_input[1].div_ceil(16), 1]);
            }
        }
        Neural => neural(
            &roots,
            &mut plan,
            old_input,
            new_input,
            output,
            original_groups,
        )?,
        Composite => return Err("fragment composite has no compute root overlay".into()),
    }
    Ok(plan)
}

struct Roots<'a>(&'a [u8]);

impl Roots<'_> {
    fn word(&self, at: usize) -> Result<u32, String> {
        let bytes = self
            .0
            .get(at..at + 4)
            .ok_or_else(|| format!("scene driver root C0+{at:x} missing"))?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn expect(&self, at: usize, expected: u32) -> Result<(), String> {
        let actual = self.word(at)?;
        if actual != expected {
            return Err(format!(
                "scene root C0+{at:x}: {actual:08x} != {expected:08x}"
            ));
        }
        Ok(())
    }

    fn zero(&self, offsets: &[usize]) -> Result<(), String> {
        for &at in offsets {
            self.expect(at, 0)?;
        }
        Ok(())
    }
}

fn bounds(
    roots: &Roots<'_>,
    plan: &mut Parameters,
    old: [u32; 2],
    new: [u32; 2],
) -> Result<(), String> {
    for axis in 0..2 {
        let at = 0x68 + axis * 4;
        roots.expect(at, old[axis] - 1)?;
        plan.words.push((at, new[axis] - 1));
    }
    Ok(())
}

fn neural(
    roots: &Roots<'_>,
    plan: &mut Parameters,
    old: [u32; 2],
    new: [u32; 2],
    output: [u32; 2],
    original_groups: [u32; 3],
) -> Result<(), String> {
    roots.zero(&[0x10, 0x14, 0x20, 0x24])?;
    for axis in 0..2 {
        roots.expect(0x18 + axis * 4, old[axis] - 1)?;
        roots.expect(0x28 + axis * 4, output[axis] - 1)?;
        roots.expect(0x70 + axis * 4, output[axis])?;
        roots.expect(0x78 + axis * 4, (1.0 / output[axis] as f32).to_bits())?;
    }
    if original_groups[2] != 1 {
        return Err("neural original dispatch Z is not one".into());
    }
    let mut tile = [0; 2];
    for axis in 0..2 {
        let candidates: Vec<_> = (1..=255)
            .filter(|&a| old[axis].div_ceil(a) == original_groups[axis])
            .collect();
        if candidates.len() != 1 {
            return Err("neural dispatch does not uniquely identify its model tile bytes".into());
        }
        tile[axis] = candidates[0];
    }
    let mut promoted: Option<Vec<(usize, u32)>> = None;
    // The descriptor encodes n,m in two nibbles. Enumerate rather than infer
    // their ratio with a division that loses original f32 rounding.
    for n in 1..=16 {
        for m in 1..=16 {
            let before = neural_words(old, n, m);
            if !before
                .iter()
                .all(|&(at, bits)| roots.word(at).ok() == Some(bits))
            {
                continue;
            }
            let q = [tile[0] / n, tile[1] / n];
            let u = [q[0] * m, q[1] * m];
            let Some(old_k) = model_k(old[1], output[1], tile[1], u[1], q[1] >> 2) else {
                continue;
            };
            let Some(old_tiles) = model_tiles(q, u, old_k) else {
                continue;
            };
            if !old_tiles
                .iter()
                .all(|&(at, bits)| roots.word(at).ok() == Some(bits))
            {
                continue;
            }
            let new_k = model_k(new[1], output[1], tile[1], u[1], q[1] >> 2)
                .ok_or("original neural model cannot tile the promoted domain")?;
            let new_tiles = model_tiles(q, u, new_k)
                .ok_or("original neural model has nonpositive promoted tile strides")?;
            let mut after = neural_words(new, n, m);
            after.extend(new_tiles);
            if promoted.as_ref().is_some_and(|prior| *prior != after) {
                return Err("neural model candidates disagree on promoted roots".into());
            }
            promoted = Some(after);
        }
    }
    let words = promoted.ok_or_else(|| {
        let words: Vec<_> = (0x10..0x80).step_by(4).map(|at| roots.word(at)).collect();
        format!(
            "neural roots do not match the original full-input writer: input={old:?} output={output:?} groups={original_groups:?} model_tile={tile:?} C0[0x10..0x80]={words:08x?}"
        )
    })?;
    for axis in 0..2 {
        plan.words.push((0x18 + axis * 4, new[axis] - 1));
    }
    plan.groups = Some([new[0].div_ceil(tile[0]), new[1].div_ceil(tile[1]), 1]);
    // Keep the selected model's weights, but recompute its K-dependent output
    // tiling with the guest equations. Selection among other models is not
    // reproduced by this explicitly qualified sampling-domain experiment.
    plan.words.extend(words);
    Ok(())
}

fn model_k(input_h: u32, output_h: u32, ay: u32, u: u32, quarter: u32) -> Option<u32> {
    let numerator = output_h.checked_mul(ay)?;
    let ceil = |denominator: u32| {
        // Guest computes (B*Ay-1+denominator)/denominator with u32 ALU.
        // Admit only its nonwrapping positive domain.
        numerator
            .checked_sub(1)?
            .checked_add(denominator)?
            .checked_div(denominator)
    };
    if u == 0 || ceil(u)? > input_h {
        return None;
    }
    let mut k = 0u32;
    loop {
        let denominator = u.checked_sub(k.checked_mul(quarter)?)?;
        if denominator == 0 {
            return None;
        }
        if ceil(denominator)? >= input_h {
            return Some(k);
        }
        if quarter == 0 {
            return None;
        }
        k += 1;
    }
}

fn model_tiles(q: [u32; 2], u: [u32; 2], k: u32) -> Option<Vec<(usize, u32)>> {
    let mut words = Vec::with_capacity(6);
    for axis in 0..2 {
        let stride = u[axis].checked_sub((q[axis] >> 2).checked_mul(k)?)?;
        if stride == 0 {
            return None;
        }
        words.push((0x58 + axis * 4, stride));
        let scale = u[axis] as f32 / stride as f32;
        words.push((0x60 + axis * 4, scale.to_bits()));
        // f14e4020 writes the FMA destination from the model tile scale,
        // not from the earlier valid-input/physical-texture ratio at C0+48.
        words.push((0x68 + axis * 4, scale.mul_add(0.5, -0.5).to_bits()));
    }
    Some(words)
}

fn neural_words(extent: [u32; 2], n: u32, m: u32) -> Vec<(usize, u32)> {
    let mut words = Vec::with_capacity(10);
    for axis in 0..2 {
        let size = extent[axis] as f32;
        let valid = (extent[axis] - 1) as f32;
        let ratio = valid / size;
        for (base, value) in [
            (0x30, 1.0 / size),
            (0x38, n as f32 / (size * m as f32)),
            (0x40, n as f32 / (valid * m as f32)),
            (0x48, ratio),
            (0x50, 0.5 / size),
        ] {
            words.push((base + axis * 4, value.to_bits()));
        }
    }
    words
}
