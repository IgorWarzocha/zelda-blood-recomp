//! Original immutable input groups retain their geometry and admission recipe.
//! Composition borrows those groups instead of rebuilding each physical row.
use super::PhysicalUse;
use std::sync::{Arc, OnceLock};

mod plan;
pub(crate) use plan::Plan;

#[derive(Clone, Default)]
pub struct PhysicalInputs(Inputs);

#[derive(Clone, Default)]
enum Inputs {
    #[default]
    Empty,
    One(Arc<Group>),
    Joined(Arc<Owner>),
}

struct Owner {
    groups: Box<[Arc<Group>]>,
    len: usize,
    flat: OnceLock<Box<[PhysicalUse]>>,
}

struct Group {
    rows: Box<[PhysicalUse]>,
    plan: OnceLock<Option<Box<Plan>>>,
}

impl From<Vec<PhysicalUse>> for PhysicalInputs {
    fn from(rows: Vec<PhysicalUse>) -> Self {
        if rows.is_empty() {
            return Self::default();
        }
        Self(Inputs::One(Arc::new(Group {
            rows: rows.into_boxed_slice(),
            plan: OnceLock::new(),
        })))
    }
}

impl FromIterator<PhysicalUse> for PhysicalInputs {
    fn from_iter<T: IntoIterator<Item = PhysicalUse>>(rows: T) -> Self {
        rows.into_iter().collect::<Vec<_>>().into()
    }
}

impl PhysicalInputs {
    /// Retain each original group in operand order. No row, mapping, upload
    /// owner or canonical effect is rebuilt when another stage is appended.
    pub fn join(inputs: impl IntoIterator<Item = Self>) -> Self {
        let mut inputs = inputs.into_iter().filter(|input| !input.is_empty());
        let Some(first) = inputs.next() else {
            return Self::default();
        };
        let Some(second) = inputs.next() else {
            return first;
        };
        let mut groups = first.original_groups().to_vec();
        let mut len = first.len();
        for input in std::iter::once(second).chain(inputs) {
            len += input.len();
            groups.extend(input.original_groups().iter().cloned());
        }
        Self(Inputs::Joined(Arc::new(Owner {
            groups: groups.into_boxed_slice(),
            len,
            flat: OnceLock::new(),
        })))
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            Inputs::Empty => 0,
            Inputs::One(group) => group.rows.len(),
            Inputs::Joined(owner) => owner.len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn last(&self) -> Option<&PhysicalUse> {
        self.original_groups().last()?.rows.last()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &PhysicalUse> + Clone {
        Iter {
            groups: self.original_groups().iter(),
            rows: [].iter(),
            remaining: self.len(),
        }
    }

    /// Contiguous indexing is reserved for scene transformations. Ordinary
    /// admission, lifetime queries and recording consume the original groups.
    pub fn as_slice(&self) -> &[PhysicalUse] {
        match &self.0 {
            Inputs::Empty => &[],
            Inputs::One(group) => &group.rows,
            Inputs::Joined(owner) => owner.flat.get_or_init(|| self.iter().cloned().collect()),
        }
    }

    fn original_groups(&self) -> &[Arc<Group>] {
        match &self.0 {
            Inputs::Empty => &[],
            Inputs::One(group) => std::slice::from_ref(group),
            Inputs::Joined(owner) => &owner.groups,
        }
    }

    pub(crate) fn groups(&self) -> impl Iterator<Item = (&[PhysicalUse], Option<&Plan>)> {
        self.original_groups().iter().map(|group| {
            // A singleton has no duplicate mappings or ranges to remove.
            if group.rows.len() == 1 {
                return (group.rows.as_ref(), None);
            }
            let plan = group
                .plan
                .get_or_init(|| Plan::new(&group.rows).map(Box::new));
            (group.rows.as_ref(), plan.as_deref())
        })
    }

    /// Charge the owned rows and a bound on their lazy admission metadata.
    /// Compositions share their child groups rather than duplicating rows.
    pub(crate) fn metadata_bytes(&self) -> usize {
        let joined = match &self.0 {
            Inputs::Joined(owner) => {
                std::mem::size_of::<Owner>()
                    + 2 * std::mem::size_of::<usize>()
                    + std::mem::size_of_val(owner.groups.as_ref())
                    + owner.len * std::mem::size_of::<PhysicalUse>()
            }
            _ => 0,
        };
        joined
            + self
                .original_groups()
                .iter()
                .map(|group| {
                    std::mem::size_of::<Group>()
                        + 2 * std::mem::size_of::<usize>()
                        + std::mem::size_of_val(group.rows.as_ref())
                        + if group.rows.len() == 1 {
                            0
                        } else {
                            Plan::reserved_bytes(&group.rows)
                        }
                })
                .sum::<usize>()
    }
}

#[derive(Clone)]
struct Iter<'a> {
    groups: std::slice::Iter<'a, Arc<Group>>,
    rows: std::slice::Iter<'a, PhysicalUse>,
    remaining: usize,
}

impl<'a> Iterator for Iter<'a> {
    type Item = &'a PhysicalUse;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(row) = self.rows.next() {
                self.remaining -= 1;
                return Some(row);
            }
            self.rows = self.groups.next()?.rows.iter();
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for Iter<'_> {}
