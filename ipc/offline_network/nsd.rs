use crate::ResultCode;

/// `nn::nsd` result when no service environment is configured (module 141, description 7).
pub const NSD_UNAVAILABLE: ResultCode = ResultCode::from_parts(141, 7);
pub const ENVIRONMENT_IDENTIFIER_LEN: usize = 8;

/// Clears a mapped identifier so the caller cannot format uninitialized stack.
pub fn environment_identifier(out: Option<&mut [u8; ENVIRONMENT_IDENTIFIER_LEN]>) -> ResultCode {
    if let Some(out) = out {
        out.fill(0);
    }
    NSD_UNAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_is_unavailable_and_empty() {
        let mut name = [0xABu8; 8];
        assert_eq!(environment_identifier(Some(&mut name)), NSD_UNAVAILABLE);
        assert_eq!(name, [0; 8]);
        assert_eq!(environment_identifier(None), NSD_UNAVAILABLE);
        assert_eq!(NSD_UNAVAILABLE, ResultCode::from_parts(141, 7));
    }
}
