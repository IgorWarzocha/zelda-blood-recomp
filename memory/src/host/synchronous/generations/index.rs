//! Pending COW intervals, augmented to skip unrelated capture generations.
type Key = (u64, u64);
type Link = Option<Box<Node>>;

struct Node {
    key: Key,
    end: u64,
    maximum: u64,
    minimum: u64,
    priority: u64,
    left: Link,
    right: Link,
}

impl Node {
    fn new(key: Key, end: u64) -> Box<Self> {
        // Stable mixed priorities avoid a chain for monotonically allocated
        // captures and naturally ordered guest addresses.
        let mut priority = key.0 ^ key.1.rotate_left(31);
        priority = priority.wrapping_add(0x9e3779b97f4a7c15);
        priority = (priority ^ (priority >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        priority = (priority ^ (priority >> 27)).wrapping_mul(0x94d049bb133111eb);
        priority ^= priority >> 31;
        Box::new(Self {
            key,
            end,
            maximum: end,
            minimum: key.0,
            priority,
            left: None,
            right: None,
        })
    }

    fn update(&mut self) {
        self.minimum = self.left.as_ref().map_or(self.key.0, |node| node.minimum);
        self.maximum = self
            .end
            .max(self.left.as_ref().map_or(0, |node| node.maximum))
            .max(self.right.as_ref().map_or(0, |node| node.maximum));
    }

    fn precedes(&self, other: &Self) -> bool {
        (self.priority, self.key) < (other.priority, other.key)
    }
}

#[derive(Default)]
pub(super) struct Index(Link);

impl Index {
    pub(super) fn insert(&mut self, start: u64, end: u64, owner: u64) {
        self.0 = Some(insert(self.0.take(), Node::new((start, owner), end)));
    }

    pub(super) fn remove(&mut self, start: u64, owner: u64) {
        self.0 = remove(self.0.take(), (start, owner));
    }

    pub(super) fn visit(&self, start: u64, end: u64, mut found: impl FnMut(u64, u64, u64)) {
        intersect(&self.0, start, end, &mut found);
    }
}

fn insert(root: Link, mut added: Box<Node>) -> Box<Node> {
    let Some(mut node) = root else { return added };
    assert_ne!(added.key, node.key, "pending COW interval already indexed");
    if added.precedes(&node) {
        (added.left, added.right) = split(Some(node), added.key);
        added.update();
        return added;
    }
    if added.key < node.key {
        node.left = Some(insert(node.left.take(), added));
    } else {
        node.right = Some(insert(node.right.take(), added));
    }
    node.update();
    node
}

fn split(root: Link, key: Key) -> (Link, Link) {
    let Some(mut node) = root else {
        return (None, None);
    };
    if node.key < key {
        let (left, right) = split(node.right.take(), key);
        node.right = left;
        node.update();
        (Some(node), right)
    } else {
        let (left, right) = split(node.left.take(), key);
        node.left = right;
        node.update();
        (left, Some(node))
    }
}

fn join(left: Link, right: Link) -> Link {
    let (mut left, mut right) = match (left, right) {
        (Some(left), Some(right)) => (left, right),
        (left, right) => return left.or(right),
    };
    if left.precedes(&right) {
        left.right = join(left.right.take(), Some(right));
        left.update();
        Some(left)
    } else {
        right.left = join(Some(left), right.left.take());
        right.update();
        Some(right)
    }
}

fn remove(root: Link, key: Key) -> Link {
    let mut node = root.expect("pending COW interval missing from index");
    if node.key == key {
        return join(node.left.take(), node.right.take());
    }
    if key < node.key {
        node.left = remove(node.left.take(), key);
    } else {
        node.right = remove(node.right.take(), key);
    }
    node.update();
    Some(node)
}

fn intersect(root: &Link, start: u64, end: u64, out: &mut impl FnMut(u64, u64, u64)) {
    let Some(node) = root
        .as_ref()
        .filter(|node| node.maximum > start && node.minimum < end)
    else {
        return;
    };
    intersect(&node.left, start, end, out);
    if node.key.0 >= end {
        return;
    }
    if node.end > start {
        out(node.key.1, node.key.0.max(start), node.end.min(end));
    }
    intersect(&node.right, start, end, out);
}
