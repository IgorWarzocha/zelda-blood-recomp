//! Explain a failed resource-lifetime guard without instrumenting normal admission.
use super::*;

#[derive(Debug)]
pub struct ResourceMatch {
    pub source: usize,
    pub operation: Option<usize>,
    pub material: Option<usize>,
    pub kind: &'static str,
    pub shader_sources: Vec<String>,
}

impl ResourceMatch {
    pub(crate) fn at(
        kind: &'static str,
        operation: Option<usize>,
        material: Option<usize>,
        ops: &[Op],
    ) -> Self {
        use std::fmt::Write;
        let shader_sources = operation
            .and_then(|i| ops.get(i))
            .into_iter()
            .filter_map(|op| match op {
                Op::Launch(launch) => Some(launch.diagnostic_sources()),
                _ => None,
            })
            .flatten()
            .take(6)
            .map(|hash| {
                let mut value = String::with_capacity(64);
                for byte in hash {
                    write!(&mut value, "{byte:02x}").unwrap();
                }
                value
            })
            .collect();
        Self {
            source: 0,
            operation,
            material,
            kind,
            shader_sources,
        }
    }
}

impl Recording {
    /// Failure-only companion to `refers_to`; never replaces the admission guard.
    pub fn resource_match(&self, query: &impl crate::ResourceQuery) -> Option<ResourceMatch> {
        if self.used.values().any(|mapping| mapping.referred_by(query)) {
            return Some(ResourceMatch::at("mapping", None, None, &self.ops));
        }
        if let Some(row) = self
            .physical
            .iter()
            .find(|row| query.physical(row.access.address, row.access.size))
        {
            return Some(ResourceMatch::at(
                "physical_access",
                Some(row.index),
                None,
                &self.ops,
            ));
        }
        ops_match(&self.ops, query)
    }
}

pub(crate) fn ops_match(ops: &[Op], query: &impl ResourceQuery) -> Option<ResourceMatch> {
    for (index, op) in ops.iter().enumerate() {
        if let Op::Launch(launch) = op {
            if launch
                .physical_accesses()
                .iter()
                .any(|r| query.physical(r.address, r.size))
            {
                return Some(ResourceMatch::at("physical_access", Some(index), None, ops));
            }
            if let Some((material, owner)) = launch
                .materials()
                .iter()
                .flatten()
                .enumerate()
                .find(|(_, m)| query.material(m))
            {
                return Some(ResourceMatch::at(
                    owner.resource_role(query),
                    Some(index),
                    Some(material),
                    ops,
                ));
            }
        }
        let mut images = ImageFootprint::default();
        images.op(op);
        if images.finish().iter().any(|a| query.surface(&a.surface)) {
            return Some(ResourceMatch::at("operation_image", Some(index), None, ops));
        }
    }
    None
}
