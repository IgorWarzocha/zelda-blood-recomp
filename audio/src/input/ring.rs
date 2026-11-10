use super::{PAYLOAD_OFFSET, READ_OFFSET, Result, ResultCode as Code, WRITE_OFFSET};
use memory::{AddressSpace, GuestAddr};
use std::sync::{Arc, Mutex};

pub(super) struct Ring {
    memory: Arc<Mutex<AddressSpace>>,
    base: u64,
    bytes: u64,
    pub slots: u32,
    pub frame_bytes: u32,
    producer: u32,
}
impl Ring {
    pub fn new(memory: Arc<Mutex<AddressSpace>>, base: u64, bytes: u64) -> Result<Self> {
        if base == 0
            || base & 4095 != 0
            || bytes & 4095 != 0
            || !(0x2000..=64 * 1024 * 1024).contains(&bytes)
            || base.checked_add(bytes).is_none()
        {
            return Err(Code::INVALID_MEMORY);
        }
        {
            let space = memory.lock().map_err(|_| Code::FAILED)?;
            if !space.readable(GuestAddr::new(base), bytes)
                || !space.writable(GuestAddr::new(base), bytes)
            {
                return Err(Code::INVALID_MEMORY);
            }
        }
        Ok(Self {
            memory,
            base,
            bytes,
            slots: 0,
            frame_bytes: 0,
            producer: 0,
        })
    }
    pub fn configure(&mut self, frames: u32, frame_bytes: u32) -> Result<()> {
        if frames == 0
            || frames > 480000
            || PAYLOAD_OFFSET + (frames as u64 + 1) * frame_bytes as u64 > self.bytes
        {
            return Err(Code::BUFFER_TOO_SMALL);
        }
        self.slots = frames + 1;
        self.frame_bytes = frame_bytes;
        let mut memory = self.memory.lock().map_err(|_| Code::FAILED)?;
        let write = memory
            .atomic_load_u32(GuestAddr::new(self.base + WRITE_OFFSET))
            .map_err(|_| Code::INVALID_MEMORY)?;
        let read = memory
            .atomic_load_u32(GuestAddr::new(self.base + READ_OFFSET))
            .map_err(|_| Code::INVALID_MEMORY)?;
        if read >= self.slots || write >= self.slots {
            return Err(Code::INVALID_MEMORY);
        }
        // Clear only the fault byte, preserving the neighboring reserved bytes.
        let fault = GuestAddr::new(self.base + 0x1008);
        let mut old = memory
            .atomic_load_u32(fault)
            .map_err(|_| Code::INVALID_MEMORY)?;
        loop {
            let value = old & !0xff;
            if memory
                .compare_exchange_u32(fault, &mut old, value)
                .map_err(|_| Code::INVALID_MEMORY)?
            {
                break;
            }
        }
        self.producer = write;
        Ok(())
    }
    pub fn filled(&self) -> Result<u32> {
        let memory = self.memory.lock().map_err(|_| Code::FAILED)?;
        let read = memory
            .atomic_load_u32(GuestAddr::new(self.base + READ_OFFSET))
            .map_err(|_| Code::FAILED)?;
        let write = memory
            .atomic_load_u32(GuestAddr::new(self.base + WRITE_OFFSET))
            .map_err(|_| Code::FAILED)?;
        if read >= self.slots || write != self.producer {
            return Err(Code::INVALID_MEMORY);
        }
        Ok((write + self.slots - read) % self.slots)
    }
    pub fn publish(&mut self, pcm: &[u8]) -> Result<()> {
        if pcm.len() % self.frame_bytes as usize != 0 {
            return Err(Code::FAILED);
        }
        let frames = pcm.len() as u32 / self.frame_bytes;
        if frames > self.slots - 1 - self.filled()? {
            return Err(Code::FAILED);
        }
        let first = frames.min(self.slots - self.producer) as usize * self.frame_bytes as usize;
        let mut memory = self.memory.lock().map_err(|_| Code::FAILED)?;
        memory
            .write(
                GuestAddr::new(
                    self.base + PAYLOAD_OFFSET + self.producer as u64 * self.frame_bytes as u64,
                ),
                &pcm[..first],
            )
            .map_err(|_| Code::FAILED)?;
        if first < pcm.len() {
            memory
                .write(GuestAddr::new(self.base + PAYLOAD_OFFSET), &pcm[first..])
                .map_err(|_| Code::FAILED)?;
        }
        let next = (self.producer + frames) % self.slots;
        // Hardware atomic release-or-stronger publication, shared with the guest SDK.
        memory
            .atomic_store_u32(GuestAddr::new(self.base + WRITE_OFFSET), next)
            .map_err(|_| Code::FAILED)?;
        self.producer = next;
        Ok(())
    }
    pub fn discarded(&self, frames: u32) -> Result<()> {
        self.memory
            .lock()
            .map_err(|_| Code::FAILED)?
            .atomic_add_u32(GuestAddr::new(self.base + 0x1000), frames)
            .map_err(|_| Code::FAILED)?;
        Ok(())
    }
    pub fn fault(&self) {
        if let Ok(mut memory) = self.memory.lock() {
            // Atomic RMW preserves the reserved bytes adjacent to the fault byte.
            let addr = GuestAddr::new(self.base + 0x1008);
            if let Ok(mut old) = memory.atomic_load_u32(addr) {
                loop {
                    let value = old | 1;
                    match memory.compare_exchange_u32(addr, &mut old, value) {
                        Ok(true) | Err(_) => break,
                        Ok(false) => {}
                    }
                }
            }
        }
    }
}
