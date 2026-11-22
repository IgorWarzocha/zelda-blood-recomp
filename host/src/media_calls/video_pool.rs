//! Host-decoded pictures copied to the guest's actual NV12 plane buffers.

use audio::codec::NOT_READY;

use super::video::{arg, fault, read, run, state, write};
use super::video_output::Output;

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let pool = cpu.x[0];
        let preference = read(cpu.x[3], 12, cpu)?;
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
            cpu,
        )?;
        write(
            pool.checked_add(0x22)
                .ok_or_else(|| fault("codec pool address wraps"))?,
            &height.to_le_bytes(),
            cpu,
        )?;
        state(|state| {
            state.pools.insert(pool);
            Ok(0)
        })
    });
}

pub(super) extern "C" fn initialize_nomode(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        write(cpu.x[0], &[0; 24], cpu)?;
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
        write(cpu.x[0], &0x1000u64.to_le_bytes(), cpu)?;
        write(cpu.x[1], &0x1000u64.to_le_bytes(), cpu)?;
        Ok(0)
    });
}

pub(super) extern "C" fn properties(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let properties = state(|state| {
            let decoder = state.decoders.get(cpu.x[6]).map_err(fault)?;
            let slot = decoder
                .slots
                .get(cpu.x[7] as u32 as usize)
                .ok_or_else(|| fault("codec: output index out of range"))?;
            Ok((!slot.nv12.is_empty()).then_some((
                slot.width,
                slot.height,
                slot.pts_ns,
                slot.end_of_stream,
            )))
        })?;
        let Some((width, height, pts, end)) = properties else {
            return Ok(u64::from(NOT_READY));
        };
        // Only scalar metadata is needed. Guest visibility waits must not
        // retain the registry lock or depend on the live decoder afterwards.
        for index in 0..4 {
            if cpu.x[index] != 0 {
                write(
                    cpu.x[index],
                    &if index & 1 == 0 { width } else { height }.to_le_bytes(),
                    cpu,
                )?;
            }
        }
        if cpu.x[4] != 0 {
            write(cpu.x[4], &pts.to_le_bytes(), cpu)?;
        }
        if cpu.x[5] != 0 {
            write(cpu.x[5], &[u8::from(end)], cpu)?;
        }
        Ok(0)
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
        let output = state(|state| {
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
                // Reservation state governs the next fence, not the lifetime
                // of an already published picture retained by this read.
                .find(|(_, _, slot)| slot.pool == a[0] && !slot.nv12.is_empty())
                .map(|(decoder, index, slot)| (decoder, index, slot.clone()));
            let Some((decoder, index, slot)) = slot else {
                return Ok(None);
            };
            // Resetting a decoder drops only the registry's progress owner.
            // In-flight copies keep the exact old picture and incarnation.
            let pictures = state.pictures.entry(decoder).or_default().clone();
            let movie_source = state.movie_mut(decoder)?.source();
            Ok(Some(Output {
                decoder,
                movie_source,
                index,
                slot,
                pictures,
                audit: state.audit.clone(),
            }))
        })?;
        match output {
            Some(output) => output.copy(&a, cpu),
            None => Ok(u64::from(NOT_READY)),
        }
    });
}

pub(super) extern "C" fn native_image(cpu: *mut cpu::Cpu) {
    run(cpu, |_| {
        // This is an optional NativeImageHandle query, not a decode Result.
        // No native GPU handle exists: return null so the real NV12 plane
        // delivery path is selected, never a fabricated image or fatal import.
        Ok(0)
    });
}
