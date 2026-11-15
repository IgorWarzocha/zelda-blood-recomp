use super::container::{pointer, span, u32};
use super::{Discovery, Error};

#[derive(Clone, Copy)]
pub(super) struct Stage<'a> {
    pub stage: crate::Stage,
    pub control: &'a [u8],
    pub code: &'a [u8],
}

const STAGES: [crate::Stage; 6] = [
    crate::Stage::Vertex,
    crate::Stage::TessControl,
    crate::Stage::TessEval,
    crate::Stage::Geometry,
    crate::Stage::Fragment,
    crate::Stage::Compute,
];

fn descriptor(data: &[u8], at: usize, slot: usize) -> Result<Stage<'_>, Error> {
    let ctl = pointer(data, at + 8)?;
    let code = pointer(data, at + 16)?;
    let code_len = u32(data, at + 24)? as usize;
    let ctl_len = u32(data, at + 28)? as usize;
    if !(0x48..=0x10000).contains(&ctl_len) || code_len == 0 || code_len > 0x400000 {
        return Err(Error(
            "BNSH stage size exceeds native program ingestion contract".into(),
        ));
    }
    let control = span(data, ctl, ctl_len)?;
    let code = span(data, code, code_len)?;
    validate(control, code)?;
    let stage = if let Some(&stage) = STAGES.get(slot) {
        stage
    } else {
        // Native extension slots are not stage ordinals: shipped task sources
        // also occupy slot 7. Keep the descriptor's actual program ownership.
        match control
            .get(0x56)
            .copied()
            .filter(|_| crate::ampere::is_native(control))
        {
            Some(6) => crate::Stage::Task,
            Some(7) => crate::Stage::Mesh,
            _ => {
                return Err(Error(
                    "BNSH extension is not a native task/mesh stage".into(),
                ))
            }
        }
    };
    Ok(Stage {
        stage,
        control,
        code,
    })
}

fn validate(control: &[u8], code: &[u8]) -> Result<(), Error> {
    if u32(control, 0)? != 0x9876_1234 {
        return Err(Error("shader control magic".into()));
    }
    let length = if crate::ampere::is_native(control) {
        u32(control, 0x44)? as usize
    } else {
        u32(control, 0x704)? as usize
    };
    if length != code.len() {
        return Err(Error("shader control/code lengths disagree".into()));
    }
    Ok(())
}

pub(super) fn bnsh(
    discovery: &mut Discovery,
    label: &str,
    data: &[u8],
    pulse: &mut dyn FnMut() -> Result<(), Error>,
) -> Result<(), Error> {
    if span(data, 0x0c, 2)? != [0xff, 0xfe] {
        return Err(Error("BNSH non-little-endian format".into()));
    }
    // Shipped BNSH 2.4.1 uses header-reserved pointers at +0x40/+0x48
    // for task/mesh. Slot 8 is inside that program header, not a new record.
    let extended_header = span(data, 8, 4)? == [1, 4, 2, 0];
    let count = u32(data, 0x7c)? as usize;
    let table = pointer(data, 0x80)?;
    span(
        data,
        table,
        count
            .checked_mul(0x40)
            .ok_or_else(|| Error("BNSH variation count overflow".into()))?,
    )?;
    for index in 0..count {
        let program = pointer(data, table + index * 0x40 + 0x10)?;
        if program == 0 {
            continue;
        }
        if extended_header {
            span(data, program, 0x50)?;
        }
        let slots = if extended_header { 9 } else { 8 };
        let mut stages = Vec::with_capacity(slots);
        for slot in 0..slots {
            let at = program
                .checked_add(8 + slot * 8)
                .ok_or_else(|| Error("BNSH program offset overflow".into()))?;
            // Other layouts may omit native extension fields.
            let ptr = match pointer(data, at) {
                Ok(ptr) => ptr,
                Err(_) if slot >= 6 => continue,
                Err(err) => return Err(err),
            };
            if ptr == 0 {
                continue;
            }
            let extracted = descriptor(data, ptr, slot);
            let source = if slot < 6 {
                extracted?
            } else {
                let Ok(source) = extracted else { continue };
                source
            };
            stages.push(source);
        }
        if !stages.is_empty() {
            discovery.program(&format!("{label} BNSH variation {index}"), &stages, pulse)?;
        }
    }
    Ok(())
}

fn native_stage(control: &[u8], code: &[u8]) -> Option<crate::Stage> {
    match control.get(0x56).copied() {
        Some(5) => return Some(crate::Stage::Compute),
        Some(6) => return Some(crate::Stage::Task),
        Some(7) => return Some(crate::Stage::Mesh),
        _ => (),
    }
    let word = u32(code, 0).ok()?;
    if !matches!(word & 31, 1 | 2) || (word >> 5) & 31 != 4 {
        return None;
    }
    match (word >> 10) & 15 {
        1 => Some(crate::Stage::Vertex),
        2 => Some(crate::Stage::TessControl),
        3 => Some(crate::Stage::TessEval),
        4 => Some(crate::Stage::Geometry),
        5 => Some(crate::Stage::Fragment),
        _ => None,
    }
}

/// BAHS stores a native code pool and relative control/code records, rather
/// than BNSH variations. Ignore candidate records inside actual control blocks.
pub(super) fn bahs(
    discovery: &mut Discovery,
    label: &str,
    data: &[u8],
    pulse: &mut dyn FnMut() -> Result<(), Error>,
) -> Result<(), Error> {
    let length = u32(data, 0x18)? as usize;
    let pool = u32(data, 0x1c)? as usize;
    span(data, pool, length)?;
    let mut found = Vec::new();
    for at in (0..pool.saturating_sub(16)).step_by(4) {
        let offset = u32(data, at)? as usize;
        let zero = u32(data, at + 4)?;
        let ctl_len = u32(data, at + 8)? as usize;
        let relative = u32(data, at + 12)? as i32 as i64;
        let ctl = at as i64 + relative;
        if zero != 0 || offset % 0x100 != 0 || !(0x48..=0x10000).contains(&ctl_len) || ctl < 0 {
            continue;
        }
        let ctl = ctl as usize;
        if ctl.checked_add(ctl_len).is_none_or(|end| end > pool) {
            continue;
        }
        let control = span(data, ctl, ctl_len)?;
        if !crate::ampere::is_native(control) {
            continue;
        }
        let code_len = u32(control, 0x44)? as usize;
        if code_len == 0
            || code_len > 0x400000
            || offset.checked_add(code_len).is_none_or(|end| end > length)
        {
            continue;
        }
        let code = span(data, pool + offset, code_len)?;
        let Some(stage) = native_stage(control, code) else {
            continue;
        };
        validate(control, code)?;
        let own_len = match u32(control, 0x30)? {
            0 => 0xd8,
            n => n as usize,
        };
        found.push((
            at,
            ctl,
            own_len,
            Stage {
                stage,
                control,
                code,
            },
        ));
    }
    let mut spans = found
        .iter()
        .map(|(_, ctl, len, _)| (*ctl, ctl + len))
        .collect::<Vec<_>>();
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in spans {
        if let Some(last) = merged.last_mut().filter(|last| start <= last.1) {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    let mut active = 0;
    // Candidate records are scanned in ascending address order. A linear walk
    // of merged control spans replaces an O(records²) exclusion scan.
    let sources = found
        .iter()
        .filter(|(at, _, _, _)| {
            while active < merged.len() && merged[active].1 <= *at {
                active += 1;
            }
            active == merged.len() || *at < merged[active].0
        })
        .map(|(at, _, _, stage)| (*at, stage))
        .collect::<std::collections::HashMap<_, _>>();
    if sources.is_empty() {
        return Err(Error(format!(
            "{label}: BAHS has no supported native shader records"
        )));
    }
    if sources
        .values()
        .any(|stage| matches!(stage.stage, crate::Stage::Task | crate::Stage::Mesh))
    {
        let kinds = sources.iter().map(|(&at, s)| (at, s.stage)).collect();
        let first = *sources.keys().min().unwrap();
        let programs = super::bahs::programs(data, first, pool, &kinds)
            .map_err(|err| Error(format!("{label}: program ownership metadata: {}", err.0)))?;
        eprintln!(
            "shader: BAHS proven program metadata archive={label} programs={} variants={}",
            programs.len(),
            programs.iter().map(|p| p.variants.len()).sum::<usize>()
        );
        for (program, group) in programs.iter().enumerate() {
            for (variant, entries) in group.variants.iter().enumerate() {
                let stages = entries.iter().map(|at| *sources[at]).collect::<Vec<_>>();
                let records = entries
                    .iter()
                    .map(|at| format!("{at:#x}"))
                    .collect::<Vec<_>>()
                    .join(",");
                discovery.program(
                    &format!(
                        "{label} BAHS program {program} {} variant {variant} records=[{records}]",
                        group.name
                    ),
                    &stages,
                    pulse,
                )?;
            }
        }
        return Ok(());
    }
    // Ordinary graphics/compute sources need no cross-stage lowering context.
    // Keep their independent path; task/mesh never take it without metadata.
    for (at, _, _, stage) in &found {
        if !sources.contains_key(at) {
            continue;
        }
        discovery.program(
            &format!("{label} BAHS record {at:#x}"),
            std::slice::from_ref(stage),
            pulse,
        )?;
    }
    Ok(())
}
