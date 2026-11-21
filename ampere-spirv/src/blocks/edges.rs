//! Exact range extrema for immutable control-flow edges, including duplicates.
use std::ops::Range;

#[derive(Clone, Copy)]
pub(crate) struct Bounds {
    min: usize,
    max: usize,
}

impl Bounds {
    const EMPTY: Self = Self {
        min: usize::MAX,
        max: 0,
    };

    fn merge(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    pub(crate) fn outside(self, range: Range<usize>) -> bool {
        self.any() && (self.min < range.start || self.max >= range.end)
    }

    pub(crate) fn any(self) -> bool {
        self.min != usize::MAX
    }

    pub(crate) fn minimum(self) -> Option<usize> {
        self.any().then_some(self.min)
    }

    pub(crate) fn maximum(self) -> Option<usize> {
        self.any().then_some(self.max)
    }
}

pub(crate) struct Ranges {
    keys: Vec<usize>,
    tree: Vec<Bounds>,
}

impl Ranges {
    pub(crate) fn new(points: impl IntoIterator<Item = (usize, usize)>) -> Self {
        let mut points: Vec<_> = points.into_iter().collect();
        points.sort_unstable();
        let keys: Vec<_> = points.iter().map(|&(key, _)| key).collect();
        let count = keys.len();
        let mut tree = vec![Bounds::EMPTY; 2 * count];
        for (index, &(_, value)) in points.iter().enumerate() {
            tree[count + index] = Bounds {
                min: value,
                max: value,
            };
        }
        for index in (1..count).rev() {
            tree[index] = tree[index * 2].merge(tree[index * 2 + 1]);
        }
        Self { keys, tree }
    }

    pub(crate) fn query(&self, range: Range<usize>) -> Bounds {
        let count = self.keys.len();
        let mut left = count + self.keys.partition_point(|&key| key < range.start);
        let mut right = count + self.keys.partition_point(|&key| key < range.end);
        let mut result = Bounds::EMPTY;
        while left < right {
            if left & 1 != 0 {
                result = result.merge(self.tree[left]);
                left += 1;
            }
            if right & 1 != 0 {
                right -= 1;
                result = result.merge(self.tree[right]);
            }
            left /= 2;
            right /= 2;
        }
        result
    }
}

pub(crate) struct Edges {
    pub incoming: Ranges,
    pub outgoing: Ranges,
}

impl Edges {
    pub(crate) fn new(edges: impl IntoIterator<Item = (usize, usize)>) -> Self {
        let points: Vec<_> = edges.into_iter().collect();
        Self {
            incoming: Ranges::new(points.iter().map(|&(source, target)| (target, source))),
            outgoing: Ranges::new(points),
        }
    }
}
