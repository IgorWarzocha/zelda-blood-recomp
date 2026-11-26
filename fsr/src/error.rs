//! Failures opening or recording FSR 4.1.1.

use std::fmt;

#[derive(Clone, Debug)]
pub enum Error {
    /// A required feature or extension is absent on the discrete AMD device.
    Requirement(&'static str),
    /// The asset directory does not contain this 4.1.1 INT8 set.
    Assets(String),
    /// A Vulkan call failed. The name is the call, the code is `VkResult`.
    Vulkan(&'static str, i32),
    /// Recording refused the frame. The command buffer must be discarded.
    Record(String),
    /// Official FSR SDK compatibility provider failure.
    Sdk(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Requirement(name) => write!(f, "FSR 4.1.1 requires {name}"),
            Self::Assets(detail) => write!(f, "FSR 4.1.1 assets: {detail}"),
            Self::Vulkan(call, code) => write!(f, "FSR 4.1.1 {call} failed ({code})"),
            Self::Record(detail) => write!(f, "FSR 4.1.1 record: {detail}"),
            Self::Sdk(detail) => write!(f, "FSR SDK 2.4: {detail}"),
        }
    }
}

impl std::error::Error for Error {}
