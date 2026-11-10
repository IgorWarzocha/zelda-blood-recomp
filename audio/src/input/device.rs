#![allow(unsafe_code)]
use super::{Result, ResultCode as Code};
use sdl3_sys::{audio::*, stdinc::SDL_free};

pub const DEFAULT_DEVICE: u32 = SDL_AUDIO_DEVICE_DEFAULT_RECORDING.0;
#[derive(Clone, Debug)]
pub struct Device {
    pub id: u32,
    pub name: String,
}

pub fn devices() -> Result<Vec<Device>> {
    if !crate::Host::subsystem_ready() {
        return Err(Code::FAILED);
    }
    let mut count = 0;
    // SAFETY: SDL owns this allocated list until SDL_free; initialization is shared.
    unsafe {
        let ids = SDL_GetAudioRecordingDevices(&mut count);
        if ids.is_null() || count < 0 {
            if !ids.is_null() {
                SDL_free(ids.cast());
            }
            eprintln!(
                "microphone: device enumeration failed: {}",
                crate::host::sdl_error()
            );
            return Err(Code::FAILED);
        }
        let list = std::slice::from_raw_parts(ids, count as usize)
            .iter()
            .map(|&id| Device {
                id: id.0,
                name: format!("AudioVirtualInput{}", id.0),
            })
            .collect();
        SDL_free(ids.cast());
        Ok(list)
    }
}
pub fn virtual_id(name: &str) -> Option<u32> {
    if name.is_empty() || name == "TrueRawAudioIn" {
        return Some(DEFAULT_DEVICE);
    }
    let id = name
        .strip_prefix("AudioVirtualInput")?
        .parse::<u32>()
        .ok()?;
    (id != 0 && id < DEFAULT_DEVICE).then_some(id)
}
pub fn resolve(id: u32) -> Result<u32> {
    let list = devices()?;
    if (id == DEFAULT_DEVICE && !list.is_empty()) || list.iter().any(|d| d.id == id) {
        Ok(id)
    } else {
        Err(Code::NOT_FOUND)
    }
}

pub(super) struct Stream(*mut SDL_AudioStream);
// SAFETY: stream access is serialized by the capture state mutex, including drop.
unsafe impl Send for Stream {}
impl Stream {
    pub fn open(device: u32, format: u32, channels: u32, rate: u32) -> Result<Self> {
        resolve(device)?;
        let spec = SDL_AudioSpec {
            format: if format == 2 {
                SDL_AUDIO_S16LE
            } else {
                SDL_AUDIO_F32LE
            },
            channels: channels as i32,
            freq: rate as i32,
        };
        // SAFETY: valid spec and no callback; new SDL streams start paused.
        let ptr = unsafe {
            SDL_OpenAudioDeviceStream(SDL_AudioDeviceID(device), &spec, None, std::ptr::null_mut())
        };
        if ptr.is_null() {
            eprintln!("microphone: open failed: {}", crate::host::sdl_error());
            Err(Code::FAILED)
        } else {
            Ok(Self(ptr))
        }
    }
    pub fn connected(device: u32) -> bool {
        device == DEFAULT_DEVICE
            || !unsafe { SDL_GetAudioDeviceName(SDL_AudioDeviceID(device)) }.is_null()
    }
    pub fn engage(&mut self, start: bool) -> Result<()> {
        let ok = unsafe {
            if start {
                SDL_ResumeAudioStreamDevice(self.0)
            } else {
                SDL_PauseAudioStreamDevice(self.0)
            }
        };
        if !ok {
            return Err(Code::FAILED);
        }
        if !start {
            unsafe {
                SDL_ClearAudioStream(self.0);
            }
        }
        Ok(())
    }
    pub fn available(&self) -> Result<usize> {
        let n = unsafe { SDL_GetAudioStreamAvailable(self.0) };
        if n < 0 {
            Err(Code::FAILED)
        } else {
            Ok(n as usize)
        }
    }
    pub fn read(&mut self, bytes: &mut [u8]) -> Result<usize> {
        let n = unsafe {
            SDL_GetAudioStreamData(self.0, bytes.as_mut_ptr().cast(), bytes.len() as i32)
        };
        if n < 0 {
            Err(Code::FAILED)
        } else {
            Ok(n as usize)
        }
    }
    pub fn gain(&mut self, gain: f32) -> Result<()> {
        if unsafe { SDL_SetAudioStreamGain(self.0, gain) } {
            Ok(())
        } else {
            Err(Code::FAILED)
        }
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            SDL_DestroyAudioStream(self.0);
        }
    }
}

pub(super) fn cleanup_thread() {
    unsafe {
        sdl3_sys::thread::SDL_CleanupTLS();
    }
}
