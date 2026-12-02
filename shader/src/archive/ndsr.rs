use super::bnsh::Stage;
use super::container::{span, u32};
use super::{Discovery, Error};

const HEADER: usize = 0x14;
const RECORD: usize = 8;

pub(super) fn agl(
    discovery: &mut Discovery,
    name: &str,
    data: &[u8],
    pulse: &mut dyn FnMut() -> Result<(), Error>,
) -> Result<(), Error> {
    let variant = span(data, 0x13, 1)?[0];
    let fixed = match variant {
        0 => 24,
        5 | 6 => 18,
        _ => {
            eprintln!("shader: {name}: NDSR variant {variant} source discovery unsupported");
            return Ok(());
        }
    };
    let count = u32(data, 0xc)? as usize;
    count
        .checked_sub(fixed)
        .filter(|remaining| remaining % 12 == 0)
        .ok_or_else(|| Error(format!("{name}: invalid NDSR record count {count}")))?;
    let records = count
        .checked_mul(RECORD)
        .ok_or_else(|| Error(format!("{name}: NDSR table overflow")))?;
    span(data, HEADER, records)?;
    let stage = |row, tag, kind, stage| {
        let part = |row, tag| {
            let at = HEADER + row * RECORD;
            let offset = u32(data, at)? as usize;
            let packed = u32(data, at + 4)?;
            if packed & 0xf != tag || offset < HEADER + records {
                return Err(Error(format!("{name}: invalid NDSR record {row}")));
            }
            span(data, offset, (packed >> 4) as usize)
        };
        let control = part(row, tag)?;
        let code = part(row + 1, tag + 1)?;
        if !crate::ampere::is_native(control) || control.get(0x56) != Some(&kind) {
            return Err(Error(format!("{name}: invalid NDSR stage at record {row}")));
        }
        Ok(Stage {
            stage,
            control,
            code,
        })
    };
    // The main module's f51ebc loader initializes five vertex/fragment pairs.
    if variant == 0 {
        for row in (4..fixed).step_by(4) {
            discovery.program(
                &format!("{name} NDSR[{row}]"),
                &[
                    stage(row, 0, 0, crate::Stage::Vertex)?,
                    stage(row + 2, 3, 1, crate::Stage::Fragment)?,
                ],
                false,
                pulse,
            )?;
        }
    }
    // f520c4 initializes five single-compute programs. The common f52240 loop
    // reads three weight/control-code groups per iteration; only the latter
    // pair in each group goes to SetShaders.
    let fixed_compute: &[usize] = if variant == 0 {
        &[]
    } else {
        &[2, 5, 8, 11, 14]
    };
    for row in fixed_compute
        .iter()
        .copied()
        .chain((fixed + 2..count).step_by(4))
    {
        discovery.program(
            &format!("{name} NDSR[{row}]"),
            &[stage(row, 6, 5, crate::Stage::Compute)?],
            false,
            pulse,
        )?;
    }
    Ok(())
}
