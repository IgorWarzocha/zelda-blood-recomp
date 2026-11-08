use crate::ResultCode;

/// `nn::ssl` result when no SSL service session exists (module 123, description 101).
pub const SSL_NOT_INITIALIZED: ResultCode = ResultCode::from_parts(123, 101);

/// SSL stays uninitialized. Both entry points report the SDK's no-session result.
#[derive(Debug, Default)]
pub struct Ssl {
    initialize_logged: bool,
}

impl Ssl {
    pub fn install() -> Self {
        Self::default()
    }

    pub fn initialize(&mut self) -> ResultCode {
        self.initialize_logged = true;
        SSL_NOT_INITIALIZED
    }

    pub fn finalize(&self) -> ResultCode {
        SSL_NOT_INITIALIZED
    }
}
