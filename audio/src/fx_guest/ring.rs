//! Canonical SDK auxiliary ring: CPU header, DSP header, then int32 samples.

use crate::{Error, GuestMemory};

pub(super) struct Ring {
    base: u64,
    capacity: u32,
}

impl Ring {
    pub fn open(memory: &GuestMemory, base: u64, capacity: u32) -> Result<Self, Error> {
        if base & 3 != 0 || capacity == 0 {
            return Err(Error::Rejected(
                "audio auxiliary ring alignment or capacity",
            ));
        }
        memory.check_readable(base, 128 + u64::from(capacity) * 4)?;
        Ok(Self { base, capacity })
    }

    pub fn cpu(&self, memory: &GuestMemory, index: u64) -> Result<u32, Error> {
        memory.atomic_load_u32(self.base + index * 4)
    }

    pub fn dsp(&self, memory: &GuestMemory, index: u64) -> Result<u32, Error> {
        memory.atomic_load_u32(self.base + 64 + index * 4)
    }

    pub fn publish(&self, memory: &mut GuestMemory, index: u64, value: u32) -> Result<(), Error> {
        // SeqCst includes release publication of preceding PCM stores to guest code.
        memory.atomic_store_u32(self.base + 64 + index * 4, value)
    }

    pub fn reset(&self, memory: &mut GuestMemory) -> Result<(), Error> {
        // The SDK retains sample-counter index 2. Never reset the CPU-owned header.
        for index in [0, 1, 3] {
            self.publish(memory, index, 0)?;
        }
        Ok(())
    }

    pub fn write(&self, memory: &mut GuestMemory, start: u32, values: &[i32]) -> Result<(), Error> {
        let bytes: Vec<u8> = values
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut done = 0;
        let mut cursor = start % self.capacity;
        while done < values.len() {
            let count = (self.capacity - cursor) as usize;
            let count = count.min(values.len() - done);
            memory.write_prepared(
                self.base + 128 + u64::from(cursor) * 4,
                &bytes[done * 4..(done + count) * 4],
            )?;
            done += count;
            cursor = 0;
        }
        Ok(())
    }

    pub fn read(&self, memory: &GuestMemory, start: u32, count: usize) -> Result<Vec<i32>, Error> {
        let mut bytes = vec![0; count * 4];
        let mut done = 0;
        let mut cursor = start % self.capacity;
        while done < count {
            let take = ((self.capacity - cursor) as usize).min(count - done);
            memory.read_into(
                self.base + 128 + u64::from(cursor) * 4,
                &mut bytes[done * 4..(done + take) * 4],
            )?;
            done += take;
            cursor = 0;
        }
        Ok(bytes
            .chunks_exact(4)
            .map(|bytes| i32::from_le_bytes(bytes.try_into().unwrap()))
            .collect())
    }

    pub fn add_counter(
        &self,
        memory: &mut GuestMemory,
        index: u64,
        count: u32,
    ) -> Result<(), Error> {
        let cpu = self.cpu(memory, index)?;
        let dsp = self.dsp(memory, index)?;
        let previous = dsp.wrapping_sub(cpu);
        let next = dsp.wrapping_add(count);
        // SDK SampleCounter::Add saturates the producer on distance overflow.
        let next = if next.wrapping_sub(cpu) < previous {
            cpu.wrapping_sub(1)
        } else {
            next
        };
        self.publish(memory, index, next)
    }
}
