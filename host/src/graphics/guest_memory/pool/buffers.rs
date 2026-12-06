//! Inline guest `NVNbuffer` metadata (40 bytes inside the 48-byte SDK object).
//!
//! Physical pools stay independently protected by incarnation serial; guest
//! buffer wrappers require no host-side hash table or snapshot directory.
use super::*;

const MAGIC: [u8; 4] = *b"BUF\0";

#[derive(Clone, Copy)]
pub(super) struct Buffer {
    pub(super) object: u64,
    pub(super) pool_serial: u64,
    pub(super) offset: u64,
    pub(super) size: u64,
}

impl Buffer {
    #[inline]
    pub(super) fn encode(self) -> [u8; 40] {
        let mut bytes = [0u8; 40];
        bytes[..4].copy_from_slice(&MAGIC);
        put64(&mut bytes, 8, self.object);
        put64(&mut bytes, 16, self.offset);
        put64(&mut bytes, 24, self.size);
        put64(&mut bytes, 32, self.pool_serial);
        bytes
    }

    #[inline]
    pub(super) fn decode(obj: u64, bytes: &[u8; 40]) -> Result<Self, BootFault> {
        if bytes[..4] != MAGIC {
            return Err(fault(("unknown NVN buffer", obj)));
        }
        Ok(Self {
            object: u64_at(bytes, 8),
            offset: u64_at(bytes, 16),
            size: u64_at(bytes, 24),
            pool_serial: u64_at(bytes, 32),
        })
    }

    #[inline]
    pub(super) fn read(call: &Call<'_>, obj: u64) -> Result<Self, BootFault> {
        let bytes = call.read_array::<40>(obj)?;
        Self::decode(obj, &bytes)
    }
}

#[derive(Clone, Default)]
pub(in crate::graphics) struct Directory;

impl Directory {
    pub(in crate::graphics) fn generation(&self) -> u64 {
        0
    }

    pub(in crate::graphics) fn len(&self) -> usize {
        0
    }
}

#[derive(Clone)]
pub(super) struct Shared(Arc<Directory>);

impl Default for Shared {
    fn default() -> Self {
        Self(Arc::new(Directory))
    }
}

impl Shared {
    pub(super) fn lookup(
        &self,
        _cpu: Option<&mut cpu::Cpu>,
        obj: u64,
    ) -> Result<(u64, u64, u64, u64), BootFault> {
        let mut bytes = [0u8; 40];
        crate::active::read_guest(obj, &mut bytes)
            .map_err(|detail| BootFault::Memory { detail })?;
        let buf = Buffer::decode(obj, &bytes)?;
        Ok((buf.object, buf.pool_serial, buf.offset, buf.size))
    }

    pub(super) fn snapshot(&self) -> Result<Arc<Directory>, BootFault> {
        Ok(self.0.clone())
    }
}

impl Resources {
    pub(in crate::graphics) fn buffer_snapshot(&self) -> Result<Arc<Directory>, BootFault> {
        self.pools.buffers.snapshot()
    }
}
