//! Original NVN compute programs from the movie decoder's two payloads.

use super::bnsh::Stage;
use super::container::{span, u32};
use super::{Discovery, Error};

pub(super) fn movie(
    discovery: &mut Discovery,
    name: &str,
    data: &[u8],
    pulse: &mut dyn FnMut() -> Result<(), Error>,
) -> Result<(), Error> {
    // Main +20e4d48 validates the NDVE envelope and its exact extent.
    let first_len = u32(data, 0xc)? as usize;
    let second_len = u32(data, 0x10)? as usize;
    let first_at = 0x18 + 8 * u32(data, 0x14)? as usize;
    let second_at = first_at + first_len;
    if u32(data, 4)? != 0x0ff0_0005
        || u32(data, 8)? != 0
        || second_len == 0
        || second_at + second_len != data.len()
    {
        return Err(Error("unsupported NDVE version or payload lengths".into()));
    }
    let mut retain = |label: String, control, code| {
        if !crate::ampere::is_native(control) || control.get(0x56) != Some(&5) {
            return Err(Error(format!("{label}: expected native compute control")));
        }
        discovery.program(
            &label,
            &[Stage {
                stage: crate::Stage::Compute,
                control,
                code,
            }],
            false,
            pulse,
        )
    };

    // The NDSR variant-1 movie setup uses one initial pair (+20e6200)
    // and one additional pair per four-record group (+20e5f40).
    let ndsr = span(data, first_at, first_len)?;
    let count = u32(ndsr, 0xc)? as usize;
    if span(ndsr, 0, 4)? != b"NDSR" || span(ndsr, 0x13, 1)? != [1] || count != 9 {
        return Err(Error("unsupported NDVE NDSR layout".into()));
    }
    let table_end = 0x14 + count * 8;
    span(ndsr, 0, table_end)?;
    let part = |row: usize, tag| {
        let at = 0x14 + row * 8;
        let offset = u32(ndsr, at)? as usize;
        let packed = u32(ndsr, at + 4)?;
        if packed & 0xf != tag || offset < table_end {
            return Err(Error(format!("invalid NDVE NDSR record {row}")));
        }
        span(ndsr, offset, (packed >> 4) as usize)
    };
    for row in [2, 7] {
        retain(
            format!("{name} NDSR[{row}]"),
            part(row, 6)?,
            part(row + 1, 7)?,
        )?;
    }

    // +20eada0 reads the footer and directory. The guest looks up entry
    // IDs from the selected neural network; retain the declared union,
    // without claiming that all entries execute in one configuration.
    let archive = span(data, second_at, second_len)?;
    let footer = archive
        .len()
        .checked_sub(8)
        .ok_or_else(|| Error("short NDVE RLA1 footer".into()))?;
    if u32(archive, footer + 4)? != u32::from_be_bytes(*b"RLA1") {
        return Err(Error("missing NDVE RLA1 footer".into()));
    }
    let directory = u32(archive, footer)? as usize;
    let dir = archive
        .get(directory..footer)
        .ok_or_else(|| Error("invalid NDVE RLA1 directory offset".into()))?;
    let count = u32(dir, 4)? as usize;
    if count > 64 {
        return Err(Error("too many NDVE RLA1 entries".into()));
    }
    let entries = span(dir, 8, count * 12)?;
    for entry in entries.chunks_exact(12) {
        let id = u32(entry, 0)?;
        let at = u32(entry, 4)? as usize;
        let len = u32(entry, 8)? as usize;
        let payload = span(&archive[..directory], at, len)?;
        // +20eafa0 parses auxiliary rows followed by program rows.
        // +20eb2c0 reads each program's control and code consecutively.
        let programs = u32(payload, 0)? as usize;
        let auxiliary = u32(payload, 4)? as usize;
        if programs > 16 || auxiliary > 2 {
            return Err(Error(format!("invalid NDVE RLA1 entry {id:#x} counts")));
        }
        let rows_at = 8 + auxiliary * 8;
        let rows = span(payload, rows_at, programs * 16)?;
        for (row, fields) in rows.chunks_exact(16).enumerate() {
            let at = u32(fields, 0)? as usize;
            let control_len = u32(fields, 4)? as usize;
            let code_len = u32(fields, 8)? as usize;
            if at < rows_at + rows.len() {
                return Err(Error(format!("NDVE RLA1 entry {id:#x} overlaps its table")));
            }
            retain(
                format!("{name} RLA1[{id:#x}][{row}]"),
                span(payload, at, control_len)?,
                span(payload, at + control_len, code_len)?,
            )?;
        }
    }
    Ok(())
}
