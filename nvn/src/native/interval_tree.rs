//! AVL interval index augmented with address bounds and two newest epochs.
type Link = Option<Box<Node>>;

pub(super) struct Node {
    start: u64,
    end: u64,
    epoch: u64,
    height: u32,
    min_start: u64,
    max_end: u64,
    newest: u64,
    second: Option<u64>,
    left: Link,
    right: Link,
}

impl Node {
    fn new(start: u64, end: u64, epoch: u64) -> Box<Self> {
        Box::new(Self {
            start,
            end,
            epoch,
            height: 1,
            min_start: start,
            max_end: end,
            newest: epoch,
            second: None,
            left: None,
            right: None,
        })
    }

    fn key(&self) -> (u64, u64) {
        (self.start, self.epoch)
    }

    fn refresh(&mut self) {
        self.height = 1 + height(&self.left).max(height(&self.right));
        self.min_start = self.left.as_ref().map_or(self.start, |n| n.min_start);
        self.max_end = self.end;
        self.newest = self.epoch;
        self.second = None;
        for child in [&self.left, &self.right].into_iter().flatten() {
            self.max_end = self.max_end.max(child.max_end);
            for epoch in [Some(child.newest), child.second].into_iter().flatten() {
                if epoch > self.newest {
                    self.second = Some(self.newest);
                    self.newest = epoch;
                } else if epoch < self.newest && self.second.is_none_or(|old| epoch > old) {
                    self.second = Some(epoch);
                }
            }
        }
    }

    fn newest_except(&self, excluded: Option<u64>) -> Option<u64> {
        if excluded == Some(self.newest) {
            self.second
        } else {
            Some(self.newest)
        }
    }
}

fn height(node: &Link) -> u32 {
    node.as_ref().map_or(0, |n| n.height)
}

fn rotate_left(mut node: Box<Node>) -> Box<Node> {
    let mut root = node.right.take().unwrap();
    node.right = root.left.take();
    node.refresh();
    root.left = Some(node);
    root.refresh();
    root
}

fn rotate_right(mut node: Box<Node>) -> Box<Node> {
    let mut root = node.left.take().unwrap();
    node.left = root.right.take();
    node.refresh();
    root.right = Some(node);
    root.refresh();
    root
}

fn balance(mut node: Box<Node>) -> Box<Node> {
    node.refresh();
    if height(&node.left) > height(&node.right) + 1 {
        let left = node.left.as_ref().unwrap();
        if height(&left.right) > height(&left.left) {
            node.left = Some(rotate_left(node.left.take().unwrap()));
        }
        return rotate_right(node);
    }
    if height(&node.right) > height(&node.left) + 1 {
        let right = node.right.as_ref().unwrap();
        if height(&right.left) > height(&right.right) {
            node.right = Some(rotate_right(node.right.take().unwrap()));
        }
        return rotate_left(node);
    }
    node
}

fn insert(root: Link, start: u64, end: u64, epoch: u64) -> Box<Node> {
    let Some(mut root) = root else {
        return Node::new(start, end, epoch);
    };
    match (start, epoch).cmp(&root.key()) {
        std::cmp::Ordering::Less => root.left = Some(insert(root.left.take(), start, end, epoch)),
        std::cmp::Ordering::Greater => {
            root.right = Some(insert(root.right.take(), start, end, epoch))
        }
        std::cmp::Ordering::Equal => root.end = end,
    }
    balance(root)
}

fn take_first(mut root: Box<Node>) -> (Link, Box<Node>) {
    let Some(left) = root.left.take() else {
        return (root.right.take(), root);
    };
    let (left, first) = take_first(left);
    root.left = left;
    (Some(balance(root)), first)
}

fn remove(root: Link, key: (u64, u64)) -> Link {
    let mut root = root?;
    match key.cmp(&root.key()) {
        std::cmp::Ordering::Less => root.left = remove(root.left.take(), key),
        std::cmp::Ordering::Greater => root.right = remove(root.right.take(), key),
        std::cmp::Ordering::Equal => {
            let Some(right) = root.right.take() else {
                return root.left.take();
            };
            let (right, mut next) = take_first(right);
            next.left = root.left.take();
            next.right = right;
            return Some(balance(next));
        }
    }
    Some(balance(root))
}

fn search(root: &Link, range: (u64, u64), excluded: Option<u64>, best: &mut Option<u64>) {
    let Some(root) = root else { return };
    let Some(newest) = root.newest_except(excluded) else {
        return;
    };
    if range.0 >= range.1
        || root.max_end <= range.0
        || root.min_start >= range.1
        || best.is_some_and(|best| best >= newest)
    {
        return;
    }
    if Some(root.epoch) != excluded
        && root.start < root.end
        && root.start < range.1
        && range.0 < root.end
    {
        *best = Some(best.map_or(root.epoch, |old| old.max(root.epoch)));
    }
    // Search the newest feasible subtree first; a found epoch prunes all
    // older subtrees. Two distinct maxima keep active-epoch exclusion exact.
    let rank = |link: &Link| link.as_ref().and_then(|node| node.newest_except(excluded));
    let (first, second) = if rank(&root.left) >= rank(&root.right) {
        (&root.left, &root.right)
    } else {
        (&root.right, &root.left)
    };
    search(first, range, excluded, best);
    search(second, range, excluded, best);
}

fn visit_crossings(root: &Link, (lo, hi): (u64, u64), visit: &mut impl FnMut(u64, u64, u64)) {
    let Some(root) = root else { return };
    if root.max_end <= lo || root.min_start >= hi {
        return;
    }
    visit_crossings(&root.left, (lo, hi), visit);
    if root.start < hi && lo < root.end {
        visit(root.start, root.end, root.epoch);
    }
    visit_crossings(&root.right, (lo, hi), visit);
}

fn any_crossing(root: &Link, (lo, hi): (u64, u64), select: &mut impl FnMut(u64) -> bool) -> bool {
    let Some(root) = root else { return false };
    if root.max_end <= lo || root.min_start >= hi {
        return false;
    }
    (root.start < hi && lo < root.end && select(root.epoch))
        || any_crossing(&root.left, (lo, hi), select)
        || any_crossing(&root.right, (lo, hi), select)
}

#[derive(Default)]
pub(super) struct Tree {
    root: Link,
}

impl Tree {
    pub(super) fn intersects(&self, range: (u64, u64)) -> bool {
        any_crossing(&self.root, range, &mut |_| true)
    }

    pub(super) fn any_crossing_id(
        &self,
        range: (u64, u64),
        mut select: impl FnMut(u64) -> bool,
    ) -> bool {
        any_crossing(&self.root, range, &mut select)
    }

    pub(super) fn insert(&mut self, start: u64, end: u64, epoch: u64) {
        self.root = Some(insert(self.root.take(), start, end, epoch));
    }
    pub(super) fn remove(&mut self, start: u64, epoch: u64) {
        self.root = remove(self.root.take(), (start, epoch));
    }
    pub(super) fn latest(
        &self,
        ranges: impl IntoIterator<Item = (u64, u64)>,
        excluded: Option<u64>,
    ) -> Option<u64> {
        let mut best = None;
        for range in ranges {
            search(&self.root, range, excluded, &mut best);
        }
        best
    }

    pub(super) fn overlapping_ranges(&self, ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
        let mut output = Vec::new();
        for &(lo, hi) in ranges {
            if lo < hi {
                visit_crossings(&self.root, (lo, hi), &mut |start, end, _| {
                    if start < end {
                        output.push((start, end));
                    }
                });
            }
        }
        output.sort_unstable();
        output.dedup();
        output
    }

    // Buffer-owner admission applies its two endpoint inequalities even to
    // empty ranges before checking live Shadow state and writer ranges.
    pub(super) fn visit_crossing_ids(&self, range: (u64, u64), mut visit: impl FnMut(u64)) {
        visit_crossings(&self.root, range, &mut |_, _, id| visit(id));
    }

    pub(super) fn is_empty(&self) -> bool {
        self.root.is_none()
    }
}
