//! Adjacent case chains keep SPIR-V's switch fallthrough rules explicit.
use super::{Region, Term};
use crate::blocks::Plan;
use std::collections::BTreeMap;

pub(super) struct Cases {
    pub order: Vec<usize>,
    pub successor: Vec<Option<usize>>,
}

impl Cases {
    pub fn new(regions: &[Region<'_>], plan: &Plan) -> Self {
        let entries: BTreeMap<_, _> = regions
            .iter()
            .enumerate()
            .map(|(ordinal, region)| (region.index, ordinal))
            .collect();
        let mut successor = vec![None; regions.len()];
        let mut predecessor = vec![None; regions.len()];
        // Keep existing fallthroughs first. Every case has at most one direct
        // successor and predecessor, and every direct edge moves forward.
        for (ordinal, region) in regions.iter().enumerate() {
            if let Term::Fall(next) = region.term
                && let Some(&target) = entries.get(&next)
                && target > ordinal
                && predecessor[target].is_none()
            {
                successor[ordinal] = Some(target);
                predecessor[target] = Some(ordinal);
            }
        }
        for (ordinal, region) in regions.iter().enumerate() {
            if let Term::Jump {
                target: next,
                guard,
                ..
            } = region.term
                && guard.is_always()
                && plan.chains.successor(region.index) == Some(next)
                && let Some(&target) = entries.get(&next)
                && target > ordinal
                && successor[ordinal].is_none()
                && predecessor[target].is_none()
            {
                successor[ordinal] = Some(target);
                predecessor[target] = Some(ordinal);
            }
        }
        let mut order = Vec::with_capacity(regions.len());
        for root in 0..regions.len() {
            if predecessor[root].is_some() {
                continue;
            }
            let mut next = Some(root);
            while let Some(ordinal) = next {
                order.push(ordinal);
                next = successor[ordinal];
            }
        }
        Self { order, successor }
    }
}
