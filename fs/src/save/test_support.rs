//! A throwaway profile for journal tests.

use crate::AccountUid;
use crate::save::{SaveLayout, SaveTransaction};
use crate::test_tmp::Scratch;

pub struct Journal {
    _scratch: Scratch,
    pub save: SaveTransaction,
}

pub fn journal() -> Journal {
    let scratch = Scratch::new();
    let layout = SaveLayout::from_profile(scratch.path(), AccountUid { low: 1, high: 2 });
    std::fs::create_dir_all(&layout.committed).unwrap();
    std::fs::create_dir_all(&layout.transaction_root).unwrap();
    std::fs::create_dir_all(&layout.backup_root).unwrap();
    let mut save = SaveTransaction::new(layout);
    save.set_backup_clock_ns(Some(0));
    Journal {
        _scratch: scratch,
        save,
    }
}
