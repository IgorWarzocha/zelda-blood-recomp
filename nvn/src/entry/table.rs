//! Sorted procedure names and the host addresses registration assigned them.

use super::error::Error;

/// Host address a guest loader receives for one procedure.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ProcAddress(u64);

impl ProcAddress {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug)]
struct Row {
    name: &'static str,
    addr: ProcAddress,
}

/// Names in strcmp order, matching `nvn_proc_address`.
#[derive(Clone, Debug)]
pub(crate) struct Table {
    rows: Vec<Row>,
}

impl Table {
    pub(crate) fn from_pairs(mut pairs: Vec<(&'static str, ProcAddress)>) -> Self {
        pairs.sort_by(|left, right| left.0.cmp(right.0));
        pairs.dedup_by(|right, left| left.0 == right.0);
        Self {
            rows: pairs
                .into_iter()
                .map(|(name, addr)| Row { name, addr })
                .collect(),
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<ProcAddress> {
        self.rows
            .binary_search_by(|row| row.name.cmp(name))
            .ok()
            .map(|index| self.rows[index].addr)
    }
}

/// Address of a registered procedure, or [`Error::TableAbsent`] before [`super::register`].
pub fn proc_address(name: &str) -> Result<Option<ProcAddress>, Error> {
    super::front::with_front(|front| front.table.get(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_finds_a_later_name_and_misses_an_unknown_one() {
        let table = Table::from_pairs(vec![
            ("nvnQueueFinish", ProcAddress::new(2)),
            ("nvnDeviceGetProcAddress", ProcAddress::new(1)),
        ]);
        assert_eq!(table.get("nvnDeviceGetProcAddress").unwrap().value(), 1);
        assert_eq!(table.get("nvnQueueFinish").unwrap().value(), 2);
        assert_eq!(table.get("nvnNoSuchProc"), None);
        assert_eq!(table.get(""), None);
    }
}
