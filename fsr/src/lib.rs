//! AMD FidelityFX SDK 2.4 / FSR 4.1.2. The SDK owns inference, descriptors,
//! resources, weights, passes and history. Zelda supplies original scene inputs.
use std::fmt;

pub mod features;
pub mod sdk;
pub use features::{Facts, missing};

#[derive(Clone, Debug)]
pub enum Error {
    Requirement(&'static str),
    Vulkan(&'static str, i32),
    Sdk(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Requirement(name) => write!(f, "FSR SDK requires {name}"),
            Self::Vulkan(call, code) => write!(f, "FSR SDK {call} failed ({code})"),
            Self::Sdk(detail) => write!(f, "FSR SDK 2.4: {detail}"),
        }
    }
}

impl std::error::Error for Error {}
