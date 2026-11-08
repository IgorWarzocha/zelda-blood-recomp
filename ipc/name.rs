use crate::Error;

/// `GetServiceHandle` passes the name in 8 bytes.
pub const SERVICE_NAME_LEN: usize = 8;
/// `ConnectToNamedPort` reads a name of at most 12 bytes.
pub const PORT_NAME_LEN: usize = 12;
/// The only named port the C runtime serves.
pub const SM_PORT: &str = "sm:";

/// Eight-byte service name accepted by `sm:` `GetServiceHandle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceName {
    bytes: [u8; SERVICE_NAME_LEN],
}

impl ServiceName {
    pub fn parse(name: &str) -> Result<Self, Error> {
        let bytes = name.as_bytes();
        if bytes.is_empty() || bytes.len() > SERVICE_NAME_LEN {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_name_is_eight_bytes() {
        assert!(ServiceName::parse("").is_err());
        assert!(ServiceName::parse("audren:u!").is_err());
        assert_eq!(ServiceName::parse("audren:u").unwrap().as_bytes(), b"audren:u");
        assert_eq!(ServiceName::parse("prepo:u").unwrap().as_bytes(), b"prepo:u");
    }
}
