//! Persistent interval treap. Only paths retained by snapshots need copying.
use std::sync::Arc;

pub(super) type Link = Option<Arc<Node>>;

#[derive(Clone)]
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

impl Node {
    fn refresh(&mut self) {
        self.first = self.left.as_ref().map_or(self.lo, |n| n.first);
        self.last = self.right.as_ref().map_or(self.hi, |n| n.last);
        self.maximum = self
            .version
            .max(self.left.as_ref().map_or(0, |n| n.maximum))
            .max(self.right.as_ref().map_or(0, |n| n.maximum));
        self.nodes = 1
            + self.left.as_ref().map_or(0, |n| n.nodes)
            + self.right.as_ref().map_or(0, |n| n.nodes);
    }
}

fn priority(mut key: u64) -> u64 {
    key = key.wrapping_add(0x9e3779b97f4a7c15);
    key = (key ^ (key >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    key = (key ^ (key >> 27)).wrapping_mul(0x94d049bb133111eb);
    key ^ (key >> 31)
}

fn leaf(reusable: Link, lo: u64, hi: u64, version: u64) -> Arc<Node> {
    let value = Node {
        lo,
        hi,
        version,
        priority: priority(lo),
        first: lo,
        last: hi,
        maximum: version,
        nodes: 1,
        left: None,
        right: None,
    };
    if let Some(mut reusable) = reusable {
        if let Some(node) = Arc::get_mut(&mut reusable) {
            // The replaced interval has no retained reader. Reuse its node,
            // including repeated writes to the same exact range each draw.
            *node = value;
            return reusable;
        }
    }
    Arc::new(value)
}

pub(super) fn same(a: &Link, b: &Link) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn merge(left: Link, right: Link) -> Link {
    match (left, right) {
        (None, side) | (side, None) => side,
        (Some(mut left), Some(mut right)) => {
            if (left.priority, left.lo) > (right.priority, right.lo) {
                let root = Arc::make_mut(&mut left);
                root.right = merge(root.right.take(), Some(right));
                root.refresh();
                Some(left)
            } else {
                let root = Arc::make_mut(&mut right);
                root.left = merge(Some(left), root.left.take());
                root.refresh();
                Some(right)
            }
        }
    }
}

fn split_keys(root: Link, at: u64) -> (Link, Link) {
    let Some(mut root) = root else {
        return (None, None);
    };
    // A whole subtree already proves which side owns every start key.
    // Preserve that owner before descending or cloning any retained path.
    if at <= root.first {
        return (None, Some(root));
    }
    if at >= root.last {
        return (Some(root), None);
    }
    if root.lo < at {
        if root.right.is_none() {
            return (Some(root), None);
        }
        let value = Arc::make_mut(&mut root);
        let (before, after) = split_keys(value.right.take(), at);
        value.right = before;
        value.refresh();
        (Some(root), after)
    } else {
        if root.left.is_none() {
            return (None, Some(root));
        }
        let value = Arc::make_mut(&mut root);
        let (before, after) = split_keys(value.left.take(), at);
        value.left = after;
        value.refresh();
        (before, Some(root))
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

fn take_last(mut root: Arc<Node>) -> (Link, Arc<Node>) {
    let value = Arc::make_mut(&mut root);
    let Some(right) = value.right.take() else {
        let head = value.left.take();
        value.refresh();
        return (head, root);
    };
    let (tail, removed) = take_last(right);
    value.right = tail;
    value.refresh();
    (Some(root), removed)
}

fn take_first(mut root: Arc<Node>) -> (Link, Arc<Node>) {
    let value = Arc::make_mut(&mut root);
    let Some(left) = value.left.take() else {
        let tail = value.right.take();
        value.refresh();
        return (tail, root);
    };
    let (head, removed) = take_first(left);
    value.left = head;
    value.refresh();
    (Some(root), removed)
}

fn split(root: Link, at: u64) -> (Link, Link) {
    if let Some(value) = &root {
        if at <= value.first {
            return (None, root);
        }
        if at >= value.last {
            return (root, None);
        }
    }
    let (mut before, mut after) = split_keys(root, at);
    if before.as_ref().is_some_and(|root| last(root).hi > at) {
        let (head, mut cut) = take_last(before.take().unwrap());
        let right = leaf(None, at, cut.hi, cut.version);
        let left = Arc::make_mut(&mut cut);
        left.hi = at;
        left.refresh();
        before = merge(head, Some(cut));
        after = merge(Some(right), after);
    }
    (before, after)
}

pub(super) fn replace(root: Link, lo: u64, hi: u64, version: u64) -> Link {
    let (left, tail) = split(root, lo);
    let (replaced, right) = split(tail, hi);
    replace_between(left, replaced, right, lo, hi, version)
}

/// Divide the sorted writes before descending: each partition owns its tree,
/// avoiding a root-to-leaf round trip for every member of a dense mutation.
pub(super) fn replace_sorted(root: Link, updates: &[(u64, u64, u64)]) -> Link {
    let Some(&(lo, hi, version)) = updates.get(updates.len() / 2) else {
        return root;
    };
    if updates.len() == 1 {
        return replace(root, lo, hi, version);
    }
    let middle = updates.len() / 2;
    let (left, tail) = split(root, lo);
    let (replaced, right) = split(tail, hi);
    let left = replace_sorted(left, &updates[..middle]);
    let right = replace_sorted(right, &updates[middle + 1..]);
    replace_between(left, replaced, right, lo, hi, version)
}

fn replace_between(
    mut left: Link,
    mut replaced: Link,
    mut right: Link,
    mut lo: u64,
    mut hi: u64,
    version: u64,
) -> Link {
    if left.as_ref().is_some_and(|root| {
        let last = last(root);
        last.hi == lo && last.version == version
    }) {
        let (head, previous) = take_last(left.take().unwrap());
        left = head;
        lo = previous.lo;
        if replaced.is_none() {
            replaced = Some(previous);
        }
    }
    if right.as_ref().is_some_and(|root| {
        let first = first(root);
        first.lo == hi && first.version == version
    }) {
        let (tail, following) = take_first(right.take().unwrap());
        right = tail;
        hi = following.hi;
        if replaced.is_none() {
            replaced = Some(following);
        }
    }
    let current = leaf(replaced, lo, hi, version);
    merge(merge(left, Some(current)), right)
}

pub(super) fn maximum(root: &Link, lo: u64, hi: u64) -> u64 {
    maximum_above(root, lo, hi, 0)
}

pub(super) fn visit_newer(root: &Link, since: u64, visit: &mut impl FnMut(u64, u64)) {
    let Some(node) = root.as_ref().filter(|node| node.maximum > since) else {
        return;
    };
    visit_newer(&node.left, since, visit);
    if node.version > since {
        visit(node.lo, node.hi);
    }
    visit_newer(&node.right, since, visit);
}

fn maximum_above(mut tree: &Link, lo: u64, hi: u64, mut best: u64) -> u64 {
    while let Some(node) = tree {
        if node.maximum <= best || node.last <= lo || hi <= node.first {
            break;
        }
        if lo <= node.first && node.last <= hi {
            return node.maximum;
        }
        if hi <= node.lo {
            tree = &node.left;
        } else if node.hi <= lo {
            tree = &node.right;
        } else {
            best = best.max(node.version);
            if node.maximum == best {
                break;
            }
            // With exact disjoint nodes only a query crossing this node can
            // need its children. A witnessed maximum prunes older subtrees.
            if lo < node.lo {
                best = maximum_above(&node.left, lo, hi, best);
            }
            if hi <= node.hi {
                break;
            }
            tree = &node.right;
        }
    }
    best
}

pub(super) fn uniform(mut root: &Link, lo: u64, hi: u64) -> Option<u64> {
    while let Some(node) = root {
        if hi <= node.lo {
            root = &node.left;
        } else if lo >= node.hi {
            root = &node.right;
        } else {
            return (node.lo <= lo && hi <= node.hi).then_some(node.version);
        }
    }
    Some(0)
}

pub(super) fn selected(root: &Link, lo: u64, hi: u64) -> Link {
    if lo == hi {
        return None;
    }
    let (_, tail) = split(root.clone(), lo);
    let (selected, _) = split(tail, hi);
    selected
}

pub(super) fn segments<const BOUNDED: bool>(
    root: &Link,
    lo: u64,
    hi: u64,
    at: &mut u64,
    result: &mut Vec<(u64, u64, u64)>,
    limit: usize,
) -> bool {
    let Some(root) = root else { return true };
    if root.last <= lo || root.first >= hi {
        return true;
    }
    if !segments::<BOUNDED>(&root.left, lo, hi, at, result, limit) {
        return false;
    }
    let start = root.lo.max(lo);
    let end = root.hi.min(hi);
    if start < end {
        if *at < start {
            if BOUNDED && result.len() == limit {
                return false;
            }
            result.push((*at, start - *at, 0));
        }
        if BOUNDED && result.len() == limit {
            return false;
        }
        result.push((start, end - start, root.version));
        *at = end;
    }
    segments::<BOUNDED>(&root.right, lo, hi, at, result, limit)
}
