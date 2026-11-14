//! Host-decoded pictures copied to the guest's actual NV12 plane buffers.

use audio::codec::NOT_READY;

use super::video::{arg, fault, read, run, state, write};
use super::video_audit::Phase;
use crate::fault::BootFault;

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let pool = cpu.x[0];
        let preference = read(cpu.x[3], 12)?;
        let width = u16::from_le_bytes(preference[8..10].try_into().unwrap())
            .checked_add(1)
            .ok_or_else(|| fault("codec: pool width overflows"))?;
        let height = u16::from_le_bytes(preference[10..12].try_into().unwrap())
            .checked_add(1)
            .ok_or_else(|| fault("codec: pool height overflows"))?;
        write(
            pool.checked_add(0x20)
                .ok_or_else(|| fault("codec pool address wraps"))?,
            &width.to_le_bytes(),
        )?;
        write(
            pool.checked_add(0x22)
                .ok_or_else(|| fault("codec pool address wraps"))?,
            &height.to_le_bytes(),
        )?;
        state(|state| {
            state.pools.insert(pool);
            Ok(0)
        })
    });
}

pub(super) extern "C" fn initialize_nomode(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        write(cpu.x[0], &[0; 24])?;
        state(|state| {
            state.pools.insert(cpu.x[0]);
            Ok(0)
        })
    });
}

pub(super) extern "C" fn finalize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(|state| {
            let pool = cpu.x[0];
            if !state.pools.remove(&pool) {
                return Err(fault("codec: finalizing unknown image pool"));
            }
            // A pool admits new registrations; it does not own output. The
            // decoder owns reserved slots, real decoded pixels and their
            // fences until decoder finalize/reinitialization. In particular,
            // movie teardown can retire the pool before draining/releasing
            // those outputs. Never cancel or erase them here.
            Ok(0)
        })
    });
}

pub(super) extern "C" fn calculate(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        // Compressed work and image storage live in the owned host decoder.
        write(cpu.x[0], &0x1000u64.to_le_bytes())?;
        write(cpu.x[1], &0x1000u64.to_le_bytes())?;
        Ok(0)
    });
}

pub(super) extern "C" fn properties(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(|state| {
            let decoder = state.decoders.get(cpu.x[6]).map_err(fault)?;
            let slot = decoder
                .slots
                .get(cpu.x[7] as u32 as usize)
                .ok_or_else(|| fault("codec: output index out of range"))?;
            if slot.nv12.is_empty() {
                return Ok(u64::from(NOT_READY));
            }
            for index in 0..4 {
                if cpu.x[index] != 0 {
                    write(
                        cpu.x[index],
                        &if index & 1 == 0 {
                            slot.width
                        } else {
                            slot.height
                        }
                        .to_le_bytes(),
                    )?;
                }
            }
            if cpu.x[4] != 0 {
                write(cpu.x[4], &slot.pts_ns.to_le_bytes())?;
            }
            if cpu.x[5] != 0 {
                write(cpu.x[5], &[u8::from(slot.end_of_stream)])?;
            }
            Ok(0)
        })
    });
}

pub(super) extern "C" fn read_nv12(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let _trace =
            platform::frame_trace::Span::begin("video_nv12", format_args!("pool={}", cpu.x[0]));
        let a: Vec<u64> = (0..12)
            .map(|index| arg(cpu, index))
            .collect::<Result<_, _>>()?;
        if a[1] != 0 {
            return Err(fault("codec: multiple images per decoder pool unsupported"));
        }
        state(|state| {
            let slot = state
                .decoders
                .decoders
                .iter()
                .flatten()
                .flat_map(|decoder| {
                    decoder
                        .slots
                        .iter()
                        .enumerate()
                        .map(move |(index, slot)| (decoder.key, index, slot))
                })
                // Reservation state governs the next completion fence, not
                // the lifetime of an already published picture. Release and
                // pool finalization must not make those real pixels vanish.
                .find(|(_, _, slot)| slot.pool == a[0] && !slot.nv12.is_empty());
            let Some((decoder, index, slot)) = slot else {
                return Ok(u64::from(NOT_READY));
            };
            let width = slot.width as usize;
            let height = slot.height as usize;
            let x = (a[2] as u16 as usize).min(width);
            let y = (a[3] as u16 as usize).min(height);
            let cols = (a[4] as u16 as usize).min(width - x);
            let rows = (a[5] as u16 as usize).min(height - y);
            let timing = state
                .audit
                .as_mut()
                .and_then(|audit| audit.begin(Phase::CopyNv12, decoder));
            let mut luma = (0usize, 0usize);
            let mut chroma = (0usize, 0usize);
            let copied = (|| {
                let _trace = platform::frame_trace::Span::begin(
                    "video_plane_copy",
                    format_args!(
                        "decoder={decoder} sequence={} pts_ns={} width={cols} height={rows}",
                        slot.sequence, slot.pts_ns
                    ),
                );
                luma = copy_rows(
                    &slot.nv12,
                    y * width + x,
                    width,
                    cols,
                    rows,
                    a[6],
                    a[7],
                    a[8],
                )?;
                let chroma_stride = 2 * width.div_ceil(2);
                chroma = copy_rows(
                    &slot.nv12,
                    width * height + (y / 2) * chroma_stride + 2 * (x / 2),
                    chroma_stride,
                    2 * cols.div_ceil(2),
                    rows.div_ceil(2),
                    a[9],
                    a[10],
                    a[11],
                )?;
                Ok(())
            })();
            // Stop before private-file formatting/IO and the full-frame histogram scan.
            let elapsed = timing.map(|started| started.elapsed());
            if let (Some(audit), Some(elapsed)) = (&mut state.audit, elapsed) {
                audit.copied(elapsed, decoder, index, slot, &a, &copied)?;
            }
            copied?;
            let delivered_cols = luma.0.min((chroma.0 / 2 * 2).saturating_sub(x % 2));
            let delivered_rows = luma.1.min((chroma.1 * 2).saturating_sub(y % 2));
            let mut nonblank = false;
            if delivered_cols > 0 && delivered_rows > 0 {
                platform::frame_trace::event(
                    "video_delivered",
                    format_args!(
                        "decoder={decoder} sequence={} pts_ns={} width={delivered_cols} height={delivered_rows}",
                        slot.sequence, slot.pts_ns
                    ),
                );
                player::movie_picture(decoder, u64::from(slot.sequence), slot.pts_ns);
                let capture_pending = state
                    .audit
                    .as_ref()
                    .is_some_and(|audit| audit.wants_frame());
                nonblank = state.pictures.delivered(
                    decoder,
                    slot,
                    super::video_progress::Region {
                        x,
                        y,
                        cols: delivered_cols,
                        rows: delivered_rows,
                    },
                    [a[6], a[9]],
                    capture_pending,
                )?;
            }
            if let Some(audit) = &mut state.audit {
                audit.observe(decoder, slot, &a, nonblank)?;
            }
            Ok(0)
        })
    });
}

fn copy_rows(
    source: &[u8],
    offset: usize,
    stride: usize,
    cols: usize,
    rows: usize,
    destination: u64,
    pitch: u64,
    size: u64,
) -> Result<(usize, usize), BootFault> {
    if destination == 0 {
        return Ok((0, 0));
    }
    let count = (cols as u64).min(pitch) as usize;
    if rows == 0 || count == 0 {
        return Ok((0, 0));
    }
    if stride == count && pitch == count as u64 {
        // Whole packed rows are one actual guest write, not thousands of
        // address-space lock/store calls. Do not include padding or a partial
        // row beyond the supplied plane size; strided crops keep the row path.
        let complete_rows = (rows as u64).min(size / count as u64) as usize;
        if complete_rows == 0 {
            return Ok((0, 0));
        }
        let length = complete_rows
            .checked_mul(count)
            .ok_or_else(|| fault("codec plane copy size wraps"))?;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| fault("codec plane source range wraps"))?;
        let bytes = source
            .get(offset..end)
            .ok_or_else(|| fault("codec: decoded NV12 plane is truncated"))?;
        write(destination, bytes)?;
        return Ok((count, complete_rows));
    }
    let mut copied_rows = 0;
    for row in 0..rows {
        let at = (row as u64)
            .checked_mul(pitch)
            .ok_or_else(|| fault("codec plane offset wraps"))?;
        if at.checked_add(count as u64).is_none_or(|end| end > size) {
            break;
        }
        let address = destination
            .checked_add(at)
            .ok_or_else(|| fault("codec plane address wraps"))?;
        let src = offset + row * stride;
        let bytes = source
            .get(src..src + count)
            .ok_or_else(|| fault("codec: decoded NV12 plane is truncated"))?;
        write(address, bytes)?;
        copied_rows += 1;
    }
    Ok((count, copied_rows))
}

pub(super) extern "C" fn native_image(cpu: *mut cpu::Cpu) {
    run(cpu, |_| {
        // This is an optional NativeImageHandle query, not a decode Result.
        // No native GPU handle exists: return null so the real NV12 plane
        // delivery path is selected, never a fabricated image or fatal import.
        Ok(0)
    });
}
