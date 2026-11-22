//! Charge new immutable storage once. The retained parent keeps its own
//! allocation charge while any descendant or evaluator still borrows it.
use super::*;
use std::{collections::HashMap, mem::size_of};
fn map<K, V>(map: &HashMap<K, V>) -> usize {
    map.capacity()
        .saturating_mul(2 * (size_of::<K>() + size_of::<V>() + size_of::<usize>()))
}
pub(super) fn charge(value: &Activation) -> usize {
    let plan = &value.plan;
    let mapping = &value.mapping;
    let parent = mapping.parent.as_ref().map(|p| p.activation.as_ref());
    let nodes = parent.map_or(0, |p| p.plan.nodes.len());
    let words = parent.map_or(0, |p| p.plan.words.len());
    let variables = parent.map_or(0, |p| p.plan.variables.len());
    let sources = parent.map_or(0, |p| p.mapping.sources.len());
    let dependencies = parent.map_or(0, |p| p.dependencies.len());
    let records = (nodes..plan.nodes.len())
        .map(|i| {
            let record = &plan.nodes[i];
            (record.words.capacity() + record.variables.capacity()) * size_of::<usize>()
        })
        .sum::<usize>();
    // One weak successor may keep only a dead child's small control allocation.
    // Its boxed activation has already dropped; reserve that header once here.
    2 * (size_of::<Retained>() + 2 * size_of::<usize>())
        + size_of::<Activation>()
        + plan.nodes.own_bytes(nodes)
        + plan.words.own_bytes(words)
        + plan.variables.own_bytes(variables)
        + mapping.sources.own_bytes(sources)
        + value.dependencies.own_bytes(dependencies)
        + records
        + map(&mapping.nodes)
        + map(&mapping.words)
        + map(&mapping.variables)
}
