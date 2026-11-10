//! Both shader-data ABIs feed the same immutable program/lowering path.
use super::{Error, Runtime, memory::u64_at};

impl Runtime {
    pub(super) fn shader_data(
        &self,
        address: u64,
        count: usize,
        extended: bool,
    ) -> Result<Vec<u8>, Error> {
        if count > 6 {
            return Err(Error::Argument);
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let stride = if extended { 24 } else { 16 };
        let data = self.read(address, count * stride).map_err(|error| {
            error.context(format!(
                "NVN shader-data array {address:#x}, count={count}, stride={stride}"
            ))
        })?;
        let mut plain = Vec::with_capacity(count * 16);
        for (index, entry) in data.chunks_exact(stride).enumerate() {
            // The working C adapter and actual SDK caller use {data, control,
            // reserved}, not a 16-byte array. Unknown extension payloads must
            // not be mistaken for the next stage's code address.
            if extended && u64_at(entry, 16) != 0 {
                return Err(Error::Unsupported(format!(
                    "NVNshaderDataExt stage {index} reserved field {:#x}",
                    u64_at(entry, 16)
                )));
            }
            plain.extend_from_slice(&entry[..16]);
        }
        Ok(plain)
    }
}
