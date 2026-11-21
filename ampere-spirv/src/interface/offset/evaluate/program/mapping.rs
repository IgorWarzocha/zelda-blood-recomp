//! A reached continuation owns only its new source-to-dense translations.
//! Earlier IDs remain in the original immutable parent, never reconstructed.
use super::super::plan::rows::Rows;
use super::retention::Retained;
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Default)]
pub(super) struct Mapping {
    pub nodes: HashMap<usize, usize>,
    pub sources: Rows<usize>,
    pub words: HashMap<usize, usize>,
    pub variables: HashMap<usize, usize>,
    pub parent: Option<Arc<Retained>>,
}
impl Mapping {
    pub fn from_prefix(prefix: &Arc<Retained>) -> Self {
        Self {
            parent: Some(prefix.clone()),
            sources: prefix.activation.mapping.sources.clone(),
            ..Self::default()
        }
    }
    fn find(&self, key: usize, map: impl Fn(&Self) -> &HashMap<usize, usize>) -> Option<usize> {
        let mut current = self;
        loop {
            if let Some(&value) = map(current).get(&key) {
                return Some(value);
            }
            current = &current.parent.as_ref()?.activation.mapping;
        }
    }
    pub fn node(&self, key: usize) -> Option<usize> {
        self.find(key, |m| &m.nodes)
    }
    pub fn word(&self, key: usize) -> Option<usize> {
        self.find(key, |m| &m.words)
    }
    pub fn variable(&self, key: usize) -> Option<usize> {
        self.find(key, |m| &m.variables)
    }
}
