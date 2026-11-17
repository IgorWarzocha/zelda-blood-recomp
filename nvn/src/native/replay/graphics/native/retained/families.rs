//! Bounded hypotheses from complete vertex-fetch vectors actually observed in draws.
use super::*;
use native_shader::pipeline::Key;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::PathBuf,
};

pub(super) const PER_TARGET: usize = 2;
pub(super) const CANDIDATE_LIMIT: usize = 128;
pub(super) const FAMILY_LAYOUT_LIMIT: usize = 8;

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
struct Shape {
    bindings: Vec<[u32; 3]>,
    attributes: Vec<[u32; 4]>,
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Fetch {
    shape: Shape,
    bindings: Vec<[u32; 3]>,
    pub attributes: Vec<[u32; 4]>,
}

impl Fetch {
    pub fn observed(record: &Record, recipe: &recipe::Recipe) -> Option<Self> {
        if record.mesh || !recipe.flags.contains(v::ShaderStageFlags::VERTEX) {
            return None;
        }
        let inputs = recipe.inputs.as_ref().ok()?;
        let bindings: Vec<_> = record
            .bindings
            .iter()
            .map(|b| [b.binding, b.stride, b.input_rate.as_raw() as u32])
            .collect();
        let mut seen = 0u32;
        let mut shape = Vec::new();
        let mut attributes = Vec::new();
        for a in &record.attributes {
            let slot = inputs.slots.get(a.location as usize)?;
            let bit = 1u32.checked_shl(a.location)?;
            if inputs.mask & bit == 0
                || seen & bit != 0
                || vertex::scalar(a.format) != slot.scalar
                || !bindings.iter().any(|b| b[0] == a.binding)
            {
                return None;
            }
            seen |= bit;
            shape.push([a.location, a.binding, a.offset, slot.scalar as u32]);
            attributes.push([a.location, a.binding, a.format.as_raw() as u32, a.offset]);
        }
        if seen == 0 || seen != inputs.mask {
            return None;
        }
        Some(Self {
            shape: Shape {
                bindings: bindings.clone(),
                attributes: shape,
            },
            bindings,
            attributes,
        })
    }

    pub fn compatible(&self, other: &Self) -> bool {
        self.shape == other.shape
    }

    pub fn apply(&self, record: &mut Record) {
        // The structural shape was checked against the target's current products.
        // Copy this observed whole vector, never a Cartesian product of formats.
        record.bindings = self
            .bindings
            .iter()
            .map(|b| {
                v::VertexInputBindingDescription::default()
                    .binding(b[0])
                    .stride(b[1])
                    .input_rate(v::VertexInputRate::from_raw(b[2] as i32))
            })
            .collect();
        record.attributes = self
            .attributes
            .iter()
            .map(|a| {
                v::VertexInputAttributeDescription::default()
                    .location(a[0])
                    .binding(a[1])
                    .format(v::Format::from_raw(a[2] as i32))
                    .offset(a[3])
            })
            .collect();
        record.interface_pending = false;
    }

    fn projected_key(&self, base: &Key) -> Option<Key> {
        let mut key = base.clone();
        let Key::Graphics(graphics) = &mut key else {
            return None;
        };
        graphics.bindings = self.bindings.clone();
        graphics.attributes = self.attributes.clone();
        Some(key)
    }
}

struct Support {
    donor: [u8; 32],
    requests: BTreeSet<Vec<[u8; 32]>>,
}

struct Target {
    path: PathBuf,
    source: [u8; 32],
    pending_only: bool,
    key: Key,
    fetch: Fetch,
}

pub(super) struct Candidate {
    pub path: PathBuf,
    pub source: [u8; 32],
    pub donor: [u8; 32],
    pub support: usize,
    pub pending_only: bool,
    pub key: Key,
    pub fetch: Fetch,
}

#[derive(Default)]
pub(super) struct Families {
    observed: BTreeMap<Shape, BTreeMap<Fetch, Support>>,
    targets: HashMap<Key, Target>,
    records: usize,
}

impl Families {
    pub fn observe(
        &mut self,
        path: &Path,
        source: [u8; 32],
        pending: bool,
        requests: Vec<[u8; 32]>,
        key: &Key,
        fetch: Fetch,
    ) {
        self.records += 1;
        let support = self
            .observed
            .entry(fetch.shape.clone())
            .or_default()
            .entry(fetch.clone())
            .or_insert_with(|| Support {
                donor: source,
                requests: BTreeSet::new(),
            });
        support.donor = support.donor.min(source);
        // Different fixed-state notes for one stage pair are one observation vote.
        support.requests.insert(requests);
        let replace = self
            .targets
            .get(key)
            .is_none_or(|old| (pending, source) < (old.pending_only, old.source));
        if replace {
            self.targets.insert(
                key.clone(),
                Target {
                    path: path.to_owned(),
                    source,
                    pending_only: pending,
                    key: key.clone(),
                    fetch,
                },
            );
        }
    }

    pub fn select(self, mut installed: impl FnMut(&Key) -> bool) -> Vec<Candidate> {
        let mut targets: Vec<_> = self.targets.into_values().collect();
        // Only keys without any equivalent complete observation get pending
        // priority. Persistent old v2 records never outrank their v1 equivalent.
        targets.sort_by_key(|t| (!t.pending_only, t.source));
        let targets_n = targets.len();
        let layouts: usize = self.observed.values().map(BTreeMap::len).sum();
        let mut selected = HashSet::new();
        let mut out = Vec::new();
        let mut capped = false;
        'targets: for target in targets {
            let Some(family) = self.observed.get(&target.fetch.shape) else {
                continue;
            };
            let mut choices: Vec<_> = family.iter().collect();
            choices.sort_by(|(a, sa), (b, sb)| {
                sb.requests
                    .len()
                    .cmp(&sa.requests.len())
                    .then_with(|| a.cmp(b))
            });
            let mut missing = 0;
            for (fetch, support) in choices.into_iter().take(FAMILY_LAYOUT_LIMIT) {
                if *fetch == target.fetch {
                    continue;
                }
                let Some(key) = fetch.projected_key(&target.key) else {
                    continue;
                };
                if installed(&key) || !selected.insert(key.clone()) {
                    continue;
                }
                if out.len() == CANDIDATE_LIMIT {
                    capped = true;
                    break 'targets;
                }
                out.push(Candidate {
                    path: target.path.clone(),
                    source: target.source,
                    donor: support.donor,
                    support: support.requests.len(),
                    pending_only: target.pending_only,
                    key,
                    fetch: fetch.clone(),
                });
                missing += 1;
                if missing == PER_TARGET {
                    break;
                }
            }
        }
        eprintln!(
            "nvn: observed vertex families records={} families={} layouts={layouts} targets={targets_n} selected={} per_target_limit={PER_TARGET} family_layout_limit={FAMILY_LAYOUT_LIMIT} candidate_limit={CANDIDATE_LIMIT} capped={capped}; checked numeric classes and exact binding/stride/location/offset shape, hypotheses not readiness",
            self.records,
            self.observed.len(),
            out.len(),
        );
        out
    }
}

pub(super) fn hex(identity: &[u8; 32]) -> String {
    identity.iter().map(|b| format!("{b:02x}")).collect()
}
