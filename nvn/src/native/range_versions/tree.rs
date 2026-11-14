//! Persistent treap of disjoint intervals. Updates copy only changed paths.
use std::sync::Arc;

pub(super) type Link = Option<Arc<Node>>;

pub(super) struct Node {
    lo: u64,
    hi: u64,
    version: u64,
    priority: u64,
    left: Link,
    right: Link,
    first: u64,
    last: u64,
    maximum: u64,
    pub(super) nodes: usize,
}

fn priority(mut key: u64) -> u64 {
    key = key.wrapping_add(0x9e3779b97f4a7c15);
    key = (key ^ (key >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    key = (key ^ (key >> 27)).wrapping_mul(0x94d049bb133111eb);
    key ^ (key >> 31)
}

fn node(lo: u64, hi: u64, version: u64, left: Link, right: Link) -> Arc<Node> {
    Arc::new(Node {
        lo,
        hi,
        version,
        priority: priority(lo),
        first: left.as_ref().map_or(lo, |n| n.first),
        last: right.as_ref().map_or(hi, |n| n.last),
        maximum: version
            .max(left.as_ref().map_or(0, |n| n.maximum))
            .max(right.as_ref().map_or(0, |n| n.maximum)),
        nodes: 1 + left.as_ref().map_or(0, |n| n.nodes) + right.as_ref().map_or(0, |n| n.nodes),
        left,
        right,
    })
}

pub(super) fn same(a: &Link, b: &Link) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn rebuild(old: &Arc<Node>, left: Link, right: Link) -> Arc<Node> {
    if same(&old.left, &left) && same(&old.right, &right) {
        old.clone()
    } else {
        node(old.lo, old.hi, old.version, left, right)
    }
}

fn merge(left: Link, right: Link) -> Link {
    match (left, right) {
        (None, side) | (side, None) => side,
        (Some(left), Some(right)) => {
            if (left.priority, left.lo) > (right.priority, right.lo) {
                let tail = merge(left.right.clone(), Some(right));
                Some(rebuild(&left, left.left.clone(), tail))
            } else {
                let head = merge(Some(left), right.left.clone());
                Some(rebuild(&right, head, right.right.clone()))
            }
        }
    }
}

fn split_keys(root: Link, at: u64) -> (Link, Link) {
    let Some(root) = root else {
        return (None, None);
    };
    if root.lo < at {
        let (before, after) = split_keys(root.right.clone(), at);
        (Some(rebuild(&root, root.left.clone(), before)), after)
    } else {
        let (before, after) = split_keys(root.left.clone(), at);
        (before, Some(rebuild(&root, after, root.right.clone())))
    }
}

fn first(mut root: &Arc<Node>) -> &Arc<Node> {
    while let Some(left) = &root.left {
        root = left;
    }
    root
}

fn last(mut root: &Arc<Node>) -> &Arc<Node> {
    while let Some(right) = &root.right {
        root = right;
    }
    root
}

fn take_last(root: Arc<Node>) -> (Link, Arc<Node>) {
    let Some(right) = &root.right else {
        return (root.left.clone(), root);
    };
    let (tail, removed) = take_last(right.clone());
    (Some(rebuild(&root, root.left.clone(), tail)), removed)
}

fn take_first(root: Arc<Node>) -> (Link, Arc<Node>) {
    let Some(left) = &root.left else {
        return (root.right.clone(), root);
    };
    let (head, removed) = take_first(left.clone());
    (Some(rebuild(&root, head, root.right.clone())), removed)
}

fn split(root: Link, at: u64) -> (Link, Link) {
    if let Some(root) = &root {
        if at <= root.first {
            return (None, Some(root.clone()));
        }
        if at >= root.last {
            return (Some(root.clone()), None);
        }
    }
    let (mut before, mut after) = split_keys(root, at);
    if before.as_ref().is_some_and(|root| last(root).hi > at) {
        let (head, cut) = take_last(before.take().unwrap());
        before = merge(head, Some(node(cut.lo, at, cut.version, None, None)));
        after = merge(Some(node(at, cut.hi, cut.version, None, None)), after);
    }
    (before, after)
}

pub(super) fn replace(root: Link, mut lo: u64, mut hi: u64, version: u64) -> Link {
    let (mut left, tail) = split(root, lo);
    let (_, mut right) = split(tail, hi);
    if left.as_ref().is_some_and(|root| {
        let last = last(root);
        last.hi == lo && last.version == version
    }) {
        let (head, previous) = take_last(left.take().unwrap());
        left = head;
        lo = previous.lo;
    }
    if right.as_ref().is_some_and(|root| {
        let first = first(root);
        first.lo == hi && first.version == version
    }) {
        let (tail, following) = take_first(right.take().unwrap());
        right = tail;
        hi = following.hi;
    }
    merge(merge(left, Some(node(lo, hi, version, None, None))), right)
}

pub(super) fn maximum(root: &Link, lo: u64, hi: u64) -> u64 {
    let Some(root) = root else { return 0 };
    if root.last <= lo || root.first >= hi {
        return 0;
    }
    if lo <= root.first && root.last <= hi {
        return root.maximum;
    }
    let current = if root.lo < hi && lo < root.hi {
        root.version
    } else {
        0
    };
    current
        .max(maximum(&root.left, lo, hi))
        .max(maximum(&root.right, lo, hi))
}

pub(super) fn segments(
    root: &Link,
    lo: u64,
    hi: u64,
    at: &mut u64,
    result: &mut Vec<(u64, u64, u64)>,
) {
    let Some(root) = root else { return };
    if root.last <= lo || root.first >= hi {
        return;
    }
    segments(&root.left, lo, hi, at, result);
    let start = root.lo.max(lo);
    let end = root.hi.min(hi);
    if start < end {
        if *at < start {
            result.push((*at, start - *at, 0));
        }
        result.push((start, end - start, root.version));
        *at = end;
    }
    segments(&root.right, lo, hi, at, result);
}
