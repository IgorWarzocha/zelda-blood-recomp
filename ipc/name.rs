use crate::Error;

/// `GetServiceHandle` passes the name in 8 bytes.
pub const SERVICE_NAME_LEN: usize = 8;
/// `ConnectToNamedPort` reads a name of at most 12 bytes.
pub const PORT_NAME_LEN: usize = 12;
/// The only named port the C runtime serves.
pub const SM_PORT: &str = "sm:";

/// Eight-byte service name accepted by `sm:` `GetServiceHandle`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ServiceName {
    bytes: [u8; SERVICE_NAME_LEN],
}

impl std::fmt::Debug for ServiceName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ServiceName")
            .field(&String::from_utf8_lossy(self.as_bytes()))
            .finish()
    }
}

impl ServiceName {
    pub fn parse(name: &str) -> Result<Self, Error> {
        let bytes = name.as_bytes();
        if bytes.is_empty()
            || bytes.len() > SERVICE_NAME_LEN
            || bytes.contains(&0)
            || !name.is_ascii()
        {
            return Err(Error::InvalidServiceName);
        }
        let mut stored = [0u8; SERVICE_NAME_LEN];
        stored[..bytes.len()].copy_from_slice(bytes);
        Ok(Self { bytes: stored })
    }

    pub fn as_bytes(&self) -> &[u8] {
        let end = self
            .bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(SERVICE_NAME_LEN);
        &self.bytes[..end]
    }
}
