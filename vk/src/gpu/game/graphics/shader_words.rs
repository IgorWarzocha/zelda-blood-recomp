//! Driver recipes retain immutable caller-owned code without copying modules.
use std::{ops::Deref, sync::Arc};

/// An owner whose shader words stay unchanged for its entire lifetime.
/// Compiler integrations can retain their own artifact Arc without making the
/// Vulkan crate depend on a particular compiler or artifact representation.
pub trait ShaderWordSource: Send + Sync {
    fn words(&self) -> &[u32];
}

pub struct ShaderWords(Box<dyn ShaderWordSource>);

impl ShaderWords {
    pub fn retain(source: impl ShaderWordSource + 'static) -> Self {
        Self(Box::new(source))
    }
}

impl Deref for ShaderWords {
    type Target = [u32];

    fn deref(&self) -> &Self::Target {
        self.0.words()
    }
}

impl ShaderWordSource for Vec<u32> {
    fn words(&self) -> &[u32] {
        self
    }
}

impl From<Vec<u32>> for ShaderWords {
    fn from(words: Vec<u32>) -> Self {
        Self::retain(words)
    }
}

impl ShaderWordSource for Arc<[u32]> {
    fn words(&self) -> &[u32] {
        self
    }
}

impl From<Arc<[u32]>> for ShaderWords {
    fn from(words: Arc<[u32]>) -> Self {
        Self::retain(words)
    }
}
