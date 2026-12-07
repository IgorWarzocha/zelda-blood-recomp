//! Resource-free receipts for each original image storage mapping.
//! The mapping writer revokes affected owners. Consumers retain compositions,
//! including empty sparse coverage, without rebuilding unchanged geometry.
//! Replacement and weak-owner removal revoke the original storage incarnation.
use super::*;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Default)]
pub(in crate::graphics::guest_memory) struct Proof(Option<Arc<Node>>);

enum Node {
    Owner(AtomicBool),
    Joined(Box<[Proof]>),
}

impl Proof {
    fn owner() -> Self {
        Self(Some(Arc::new(Node::Owner(AtomicBool::new(true)))))
    }

    pub(in crate::graphics::guest_memory) fn join(rows: impl IntoIterator<Item = Self>) -> Self {
        let mut first: Option<Arc<Node>> = None;
        let mut second: Option<Arc<Node>> = None;
        let mut many: Vec<Proof> = Vec::new();
        for row in rows {
            let Some(node) = row.0 else {
                continue;
            };
            if many.is_empty() {
                match &first {
                    None => {
                        first = Some(node);
                        continue;
                    }
                    Some(a) if Arc::ptr_eq(a, &node) => continue,
                    Some(_) => {}
                }
                match &second {
                    None => {
                        second = Some(node);
                        continue;
                    }
                    Some(b) if Arc::ptr_eq(b, &node) => continue,
                    Some(_) => {}
                }
                many.reserve(4);
                many.push(Self(first.take()));
                many.push(Self(second.take()));
                many.push(Self(Some(node)));
            } else if many.len() <= 8 {
                if !many
                    .iter()
                    .any(|old| Arc::ptr_eq(old.0.as_ref().unwrap(), &node))
                {
                    many.push(Self(Some(node)));
                }
            } else {
                many.push(Self(Some(node)));
            }
        }
        if !many.is_empty() {
            if many.len() > 8 {
                many.sort_unstable_by_key(|row| Arc::as_ptr(row.0.as_ref().unwrap()) as usize);
                many.dedup_by_key(|row| Arc::as_ptr(row.0.as_ref().unwrap()) as usize);
            }
            return Self(Some(Arc::new(Node::Joined(many.into_boxed_slice()))));
        }
        match (first, second) {
            (None, _) => Self::default(),
            (Some(a), None) => Self(Some(a)),
            (Some(a), Some(b)) => Self(Some(Arc::new(Node::Joined(Box::new([
                Self(Some(a)),
                Self(Some(b)),
            ]))))),
        }
    }

    pub(in crate::graphics::guest_memory) fn current(&self) -> bool {
        self.0.as_ref().is_none_or(|node| match &**node {
            Node::Owner(live) => live.load(Ordering::Acquire),
            Node::Joined(rows) => rows.iter().all(Self::current),
        })
    }

    /// Charge only this composition's allocation. Child receipts belong to
    /// their original image/effect owners and retain no physical resource.
    pub(super) fn composition_bytes(&self) -> usize {
        match self.0.as_deref() {
            Some(Node::Joined(rows)) => {
                std::mem::size_of::<Node>()
                    + 2 * std::mem::size_of::<usize>()
                    + std::mem::size_of_val(rows.as_ref())
            }
            _ => 0,
        }
    }

    pub(in crate::graphics::guest_memory) fn has_dependencies(&self) -> bool {
        self.0.is_some()
    }
}

pub(super) struct Epoch {
    number: u64,
    proof: Proof,
}

impl Epoch {
    pub(super) fn new() -> Self {
        Self {
            number: 0,
            proof: Proof::owner(),
        }
    }

    pub(super) fn retire(&self) {
        let Some(node) = &self.proof.0 else { return };
        let Node::Owner(live) = &**node else {
            unreachable!("storage receipt owner")
        };
        live.store(false, Ordering::Release);
    }

    pub(super) fn number(&self) -> u64 {
        self.number
    }
    pub(super) fn proof(&self) -> Proof {
        self.proof.clone()
    }

    fn change(&mut self) {
        let Some(node) = &self.proof.0 else { return };
        let Node::Owner(live) = &**node else {
            unreachable!("mapping mutation owner")
        };
        live.store(false, Ordering::Release);
        self.number = self
            .number
            .checked_add(1)
            .expect("image mapping epoch exhausted");
        self.proof = Proof::owner();
    }
}

impl Registry {
    /// Revoke before the native mutation under the original SDK metadata writer.
    /// Failed attempts may discard optional reuse, but cannot leave a successful
    /// old-map removal or a new mapping hidden behind an old receipt.
    pub(in crate::graphics::guest_memory) fn mapping_changed(
        &self,
        range: Range<u64>,
    ) -> Result<(), BootFault> {
        let mut entries = self.0.lock().map_err(fault)?;
        let mut affected = std::collections::BTreeSet::new();
        entries.owner_index.virtual_overlaps(range, &mut affected);
        for id in affected {
            let mut mark_dirty = false;
            if let Some(owner) = entries.owners.get_mut(&id) {
                owner.mapping.change();
                mark_dirty = owner.direct_registrations > 0 && owner.pool.is_virtual();
            }
            if mark_dirty && !entries.direct_virtual_dirty.contains(&id) {
                entries.direct_virtual_dirty.push(id);
            }
        }
        Ok(())
    }
}
