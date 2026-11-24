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
        let mut seen = std::collections::HashSet::new();
        let mut rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                row.0
                    .as_ref()
                    .is_some_and(|node| seen.insert(Arc::as_ptr(node)))
            })
            .collect();
        match rows.len() {
            0 => Self::default(),
            1 => rows.pop().unwrap(),
            _ => Self(Some(Arc::new(Node::Joined(rows.into_boxed_slice())))),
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
            if let Some(owner) = entries.owners.get_mut(&id) {
                owner.mapping.change();
            }
        }
        Ok(())
    }
}
