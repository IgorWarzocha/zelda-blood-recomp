//! AMD FidelityFX SDK 2.4 / FSR 4.1.2. The SDK owns inference, descriptors,
//! resources, weights, passes and history. Zelda supplies original scene inputs.
mod error;
pub mod features;
pub mod sdk;
pub use error::Error;
pub use features::{Facts, missing};
