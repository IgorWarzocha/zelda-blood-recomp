use audio::{Error, opus};
use memory::{AddressSpace, GuestAddr};

use crate::active;

fn call(
    cpu: *mut cpu::Cpu,
    body: impl FnOnce(&mut super::State, &mut AddressSpace, &[u64; 32]) -> Result<u64, String>,
) {
    // SAFETY: host dispatch owns this live CPU for the duration of the call.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    let (media, space) = active::with_rest(|rest| (rest.media.clone(), rest.space.clone()));
    let result = (|| {
        let mut media = media
            .lock()
            .map_err(|_| "media lock poisoned".to_string())?;
        let mut space = space
            .lock()
            .map_err(|_| "guest memory lock poisoned".to_string())?;
        body(&mut media, &mut space, &cpu.x)
    })();
    match result {
        Ok(value) => cpu.x[0] = value,
        Err(error) => super::fail(error),
    }
}

fn result(value: Result<(), Error>) -> Result<u64, String> {
    match value {
        Ok(()) => Ok(0),
        Err(Error::InvalidArgument) => Ok(u64::from(opus::INVALID_ARGUMENT)),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) extern "C" fn work_size(cpu: *mut cpu::Cpu) {
    call(cpu, |_, _, x| {
        Ok(u64::from(opus::work_buffer_size(x[0] as i32, x[1] as i32)))
    });
}

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    call(cpu, |state, _, x| {
        result(state.opus.initialize(x[0], x[1] as i32, x[2] as i32, x[4]))
    });
}

pub(super) extern "C" fn finalize(cpu: *mut cpu::Cpu) {
    call(cpu, |state, _, x| result(state.opus.finalize(x[0])));
}

pub(super) extern "C" fn sample_rate(cpu: *mut cpu::Cpu) {
    call(cpu, |state, _, x| {
        state
            .opus
            .format(x[0])
            .map(|v| v.0 as u64)
            .map_err(|e| e.to_string())
    });
}

pub(super) extern "C" fn channel_count(cpu: *mut cpu::Cpu) {
    call(cpu, |state, _, x| {
        state
            .opus
            .format(x[0])
            .map(|v| v.1 as u64)
            .map_err(|e| e.to_string())
    });
}

pub(super) extern "C" fn reset(cpu: *mut cpu::Cpu) {
    call(cpu, |state, _, x| result(state.opus.reset(x[0])));
}

pub(super) extern "C" fn decode(cpu: *mut cpu::Cpu) {
    // SAFETY: host dispatch owns this live CPU for the duration of the call.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    match decode_cpu(cpu) {
        Ok(value) => cpu.x[0] = value,
        Err(error) => super::fail(error),
    }
}

fn decode_cpu(cpu: &mut cpu::Cpu) -> Result<u64, String> {
    let x = cpu.x;
    let invalid = u64::from(opus::INVALID_ARGUMENT);
    if x[1] == 0 || x[2] == 0 || x[3] == 0 || x[5] == 0 || x[6] < 8 {
        return Ok(invalid);
    }
    let (media, space) = active::with_rest(|rest| (rest.media.clone(), rest.space.clone()));
    crate::graphics::admit_cpu_ranges(cpu, &[(x[5], 8)]).map_err(|e| e.to_string())?;
    let mut header = [0; 8];
    space
        .lock()
        .map_err(|_| "guest memory lock poisoned".to_string())?
        .read(GuestAddr::new(x[5]), &mut header)
        .map_err(|e| e.to_string())?;
    let payload = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
    if payload as u64 > x[6] - 8 || payload > i32::MAX as usize {
        return Ok(invalid);
    }
    crate::graphics::admit_cpu_ranges(cpu, &[(x[5], payload as u64 + 8)])
        .map_err(|e| e.to_string())?;
    let (bytes, consumed, samples) = {
        let mut state = media
            .lock()
            .map_err(|_| "media lock poisoned".to_string())?;
        let space = space
            .lock()
            .map_err(|_| "guest memory lock poisoned".to_string())?;
        let (rate, channels) = state.opus.format(x[0]).map_err(|e| e.to_string())?;
        let capacity = x[4] / (2 * channels as u64);
        if capacity > i32::MAX as u64 {
            return Ok(invalid);
        }
        // Opus cannot produce more than 120 ms. Do not allocate an untrusted output capacity.
        let frames = capacity.min(rate as u64 * 120 / 1000);
        if !space.readable(GuestAddr::new(x[5]), payload as u64 + 8)
            || !space.writable(GuestAddr::new(x[3]), frames * channels as u64 * 2)
            || !space.writable(GuestAddr::new(x[1]), 8)
            || !space.writable(GuestAddr::new(x[2]), 4)
        {
            return Err("Opus buffers are not mapped with required permissions".into());
        }
        let mut pcm = vec![0i16; frames as usize * channels as usize];
        let mut input = vec![0; payload + 8];
        space
            .read(GuestAddr::new(x[5]), &mut input)
            .map_err(|e| e.to_string())?;
        let (consumed, samples) = match state.opus.decode_interleaved(x[0], &input, &mut pcm) {
            Ok(value) => value,
            Err(Error::InvalidArgument) => return Ok(invalid),
            Err(error) => return Err(error.to_string()),
        };
        let bytes: Vec<u8> = pcm[..samples as usize * channels as usize]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        (bytes, consumed, samples)
    };
    // Retain the actual result across the visibility wait. Replaying decode
    // would advance its history twice; no media/decoder/Space lock may be held.
    crate::graphics::admit_cpu_write_ranges(
        cpu,
        &[(x[3], bytes.len() as u64), (x[1], 8), (x[2], 4)],
    )
    .map_err(|e| e.to_string())?;
    let mut space = space
        .lock()
        .map_err(|_| "guest memory lock poisoned".to_string())?;
    space
        .write(GuestAddr::new(x[3]), &bytes)
        .map_err(|e| e.to_string())?;
    space
        .write(GuestAddr::new(x[1]), &consumed.to_le_bytes())
        .map_err(|e| e.to_string())?;
    space
        .write(GuestAddr::new(x[2]), &samples.to_le_bytes())
        .map_err(|e| e.to_string())?;
    Ok(0)
}
