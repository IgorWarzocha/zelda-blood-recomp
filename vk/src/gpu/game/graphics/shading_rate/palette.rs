//! Select or factor an NV coarse-rate palette into KHR primitive and attachment rates.
use super::super::ShadingRateState;
use ash::vk;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Selector {
    DefaultZero,
    Constant(u8),
    Dynamic,
}
pub type Factors = (ShadingRateState, [u32; 16]);

pub fn decode_row(palette: u64, row: usize) -> Result<[u32; 16], String> {
    let mut rates = [0; 16];
    for (column, rate) in rates.iter_mut().enumerate() {
        let nvn = (palette >> (column * 4)) & 15;
        *rate = match nvn {
            5 => 0,
            6 => 4,
            7 => 1,
            8 => 5,
            9 => 9,
            10 => 6,
            11 => 10,
            _ => {
                return Err(format!(
                    "NVN shading-rate palette {row} entry {column} rate {nvn} needs zero/supersample invocations, not KHR coarse shading"
                ));
            }
        };
    }
    Ok(rates)
}

pub fn factor_table(words: &[u64; 16]) -> Result<Factors, String> {
    let mut table = [[0; 16]; 16];
    for (row, rates) in table.iter_mut().enumerate() {
        *rates = decode_row(words[row], row)?;
    }
    if table.iter().all(|row| *row == table[0]) {
        return Ok((Default::default(), table[0]));
    }
    // KHR combines primitive and image rates componentwise. Factor the
    // complete table, not just observed indices or a guessed selector. For
    // MIN the tight factors are row/column maxima; MAX is its dual.
    for minimum in [true, false] {
        let mut primitive = [if minimum { 0 } else { 10 }; 16];
        let mut attachment = primitive;
        for row in 0..16 {
            for column in 0..16 {
                primitive[row] = combine(primitive[row], table[row][column], !minimum);
                attachment[column] = combine(attachment[column], table[row][column], !minimum);
            }
        }
        if (0..16)
            .all(|r| (0..16).all(|c| combine(primitive[r], attachment[c], minimum) == table[r][c]))
        {
            return Ok((
                ShadingRateState {
                    primitive_rates: primitive,
                    combiner: if minimum {
                        vk::FragmentShadingRateCombinerOpKHR::MIN
                    } else {
                        vk::FragmentShadingRateCombinerOpKHR::MAX
                    },
                },
                attachment,
            ));
        }
    }
    // Nonseparable palettes still admit useful coverage-preserving native
    // approximations. MAX(row minima, column minima) is always finer. Also
    // try each actual row as a MIN image factor, then choose the largest
    // safe primitive factors and grow the image factor under those limits.
    // This bounded 16-row search is not exact invocation emulation.
    let mut primitive = [10; 16];
    let mut attachment = primitive;
    for r in 0..16 {
        for c in 0..16 {
            primitive[r] = combine(primitive[r], table[r][c], true);
            attachment[c] = combine(attachment[c], table[r][c], true);
        }
    }
    let mut best = (primitive, attachment, false);
    let mut best_score = score(&table, &best)?;
    for anchor in table {
        let primitive = std::array::from_fn(|r| safe_factor(anchor.into_iter().zip(table[r])));
        let attachment = std::array::from_fn(|c| {
            safe_factor(primitive.into_iter().zip(table.map(|row| row[c])))
        });
        let candidate = (primitive, attachment, true);
        let candidate_score = score(&table, &candidate)?;
        if candidate_score > best_score {
            best = candidate;
            best_score = candidate_score;
        }
    }
    let (primitive, attachment, minimum) = best;
    let mut refined = 0;
    let mut coarse = 0;
    let mut extra = 1;
    for r in 0..16 {
        for c in 0..16 {
            let native = combine(primitive[r], attachment[c], minimum);
            refined += usize::from(native != table[r][c]);
            coarse += usize::from(native != 0);
            extra = extra.max(area(table[r][c]) / area(native));
        }
    }
    static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!(
            "nvn.shading_rate_fallback: nonseparable palettes use conservative finer native {} factors; first_table refined_entries={refined}/256 coarse_entries={coarse}/256 fragment_invocations_up_to={extra}x before device-rate refinement; all coverage retained, invocation frequency/derivatives/interpolation/side effects may differ; palettes={:016x?}",
            if minimum { "MIN" } else { "MAX" },
            words
        );
    }
    Ok((
        ShadingRateState {
            primitive_rates: primitive,
            combiner: if minimum {
                vk::FragmentShadingRateCombinerOpKHR::MIN
            } else {
                vk::FragmentShadingRateCombinerOpKHR::MAX
            },
        },
        attachment,
    ))
}

fn combine(a: u32, b: u32, minimum: bool) -> u32 {
    let component = |a: u32, b: u32| if minimum { a.min(b) } else { a.max(b) };
    (component(a >> 2, b >> 2) << 2) | component(a & 3, b & 3)
}

/// Largest MIN factor satisfying min(factor, other) <= target on each axis.
fn safe_factor(pairs: impl Iterator<Item = (u32, u32)>) -> u32 {
    let (mut x, mut y) = (2, 2);
    for (other, target) in pairs {
        if other >> 2 > target >> 2 {
            x = x.min(target >> 2);
        }
        if other & 3 > target & 3 {
            y = y.min(target & 3);
        }
    }
    (x << 2) | y
}

fn area(rate: u32) -> u32 {
    1 << ((rate >> 2) + (rate & 3))
}

/// Score saved invocations against full rate; validate all 256 entries before
/// any approximate factorization can reach native pipeline specialization.
fn score(table: &[[u32; 16]; 16], candidate: &([u32; 16], [u32; 16], bool)) -> Result<u32, String> {
    let mut saved = 0;
    for r in 0..16 {
        for c in 0..16 {
            let rate = combine(candidate.0[r], candidate.1[c], candidate.2);
            let target = table[r][c];
            if rate >> 2 > target >> 2 || rate & 3 > target & 3 {
                return Err(
                    "NVN conservative shading-rate factors exceeded a guest palette entry".into(),
                );
            }
            saved += 16 - 16 / area(rate);
        }
    }
    Ok(saved)
}

pub fn selector_words(words: &[u32]) -> Selector {
    let mut output = false;
    let mut selectors = 0u16;
    let mut at = 5;
    while let Some(&word) = words.get(at) {
        let n = (word >> 16) as usize;
        if n == 0 || at + n > words.len() {
            return Selector::Dynamic;
        }
        match word & 0xffff {
            // SPIR-V annotations precede function bodies. Source functions can
            // be large, but cannot introduce another BuiltIn or SpecId.
            54 => break,
            71 if n == 4 && words[at + 2] == 11 && words[at + 3] == 4432 => {
                output = true;
            }
            72 if n == 5 && words[at + 3] == 11 && words[at + 4] == 4432 => {
                output = true;
            }
            71 if n == 4 && words[at + 2] == 1 => {
                let id = words[at + 3];
                if (0x5652_0000..0x5652_0010).contains(&id) {
                    selectors |= 1 << (id - 0x5652_0000);
                }
            }
            _ => {}
        }
        at += n;
    }
    if !output {
        Selector::DefaultZero
    } else if selectors.count_ones() == 1 {
        Selector::Constant(selectors.trailing_zeros() as u8)
    } else {
        Selector::Dynamic
    }
}
