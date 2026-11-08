use super::{
    ALIAS_ALIGN, ALIAS_SIZE, DEFAULT_POOL, GIB, HEAP_CAP, HEAP_OFF, LOW_SEARCH_FROM, LOW_SIZE,
    STACK_OFF, STACK_SIZE, WINDOW_ALIGN,
};
use crate::host::HostMap;
use crate::{
    Error, GuestAddr, GuestLayout, Phase, Range, ADDRESS_LIMIT, HOSTFN_BASE, HOSTFN_SIZE,
    KERNEL_BASE, KERNEL_SIZE, PAGE_SIZE,
};

impl super::AddressSpace {
    /// Reserve every region (`mem_init`).
    ///
    /// `modules` is the layout in load order, non-empty. The window runs from
    /// the first base through the 64 KiB alignment of the last end and must
    /// finish at or before the kernel region. `pool` is `TOTK_APP_POOL`;
    /// `None` uses 9 GiB plus `heap_extra` (`res_heap_extra_bytes`).
    ///
    /// A second call after success does nothing. A collision returns
    /// [`Error::RegionTaken`] instead of re-executing the process.
    pub fn reserve(
        &mut self,
        modules: &[Range],
        pool: Option<u64>,
        heap_extra: u64,
    ) -> Result<(), Error> {
        if self.phase == Phase::Reserved {
            return Ok(());
        }
        let reserved = self.try_reserve(modules, pool, heap_extra);
        if reserved.is_err() {
            self.host = HostMap::default();
            self.alias_pages.clear();
            self.phase = Phase::Unreserved;
        }
        reserved
    }

    fn try_reserve(
        &mut self,
        modules: &[Range],
        pool: Option<u64>,
        heap_extra: u64,
    ) -> Result<(), Error> {
        let (mods_lo, mods_hi) = module_window(modules)?;
        let pool = match pool {
            Some(0) => return Err(Error::Pool),
            Some(value) => value,
            None => DEFAULT_POOL.checked_add(heap_extra).ok_or(Error::Pool)?,
        };
        if pool == 0 {
            return Err(Error::Pool);
        }
        self.host
            .reserve(mods_lo, mods_hi - mods_lo, false)
            .map_err(|_| Error::RegionTaken("the module window"))?;
        self.host
            .reserve(KERNEL_BASE.get(), KERNEL_SIZE, false)
            .map_err(|_| Error::RegionTaken("the kernel region"))?;
        self.host
            .reserve(HOSTFN_BASE.get(), HOSTFN_SIZE, false)
            .map_err(|_| Error::RegionTaken("the host-function window"))?;
        let low = low_candidates(mods_lo)
            .into_iter()
            .find(|at| self.host.reserve(*at, LOW_SIZE, true).is_ok())
            .ok_or(Error::RegionTaken("the stack and heap block"))?;
        let alias = alias_candidates(low, mods_lo)
            .into_iter()
            .find(|at| self.host.reserve(*at, ALIAS_SIZE, true).is_ok())
            .ok_or(Error::RegionTaken("the alias region"))?;
        let pages = (ALIAS_SIZE / PAGE_SIZE) as usize;
        let mut alias_pages = Vec::new();
        alias_pages
            .try_reserve_exact(pages)
            .map_err(|_| Error::OutOfMemory)?;
        alias_pages.resize(pages, 0);
        self.layout = planned_layout(low, alias, pool);
        self.block_size = LOW_SIZE;
        self.mods_lo = mods_lo;
        self.mods_hi = mods_hi;
        self.alias_pages = alias_pages;
        self.phase = Phase::Reserved;
        Ok(())
    }

    /// Placed regions (`mem_layout`).
    pub fn layout(&self) -> Result<GuestLayout, Error> {
        self.ready()?;
        Ok(self.layout)
    }
}

pub(super) fn planned_layout(low: u64, alias: u64, pool: u64) -> GuestLayout {
    GuestLayout {
        aslr: Range {
            base: GuestAddr::new(low),
            size: ADDRESS_LIMIT - low,
        },
        stack: Range {
            base: GuestAddr::new(low + STACK_OFF),
            size: STACK_SIZE,
        },
        heap: Range {
            base: GuestAddr::new(low + HEAP_OFF),
            size: HEAP_CAP,
        },
        alias: Range {
            base: GuestAddr::new(alias),
            size: ALIAS_SIZE,
        },
        kernel: Range {
            base: KERNEL_BASE,
            size: KERNEL_SIZE,
        },
        hostfn: Range {
            base: HOSTFN_BASE,
            size: HOSTFN_SIZE,
        },
        pool,
    }
}
pub(super) fn module_window(modules: &[Range]) -> Result<(u64, u64), Error> {
    if modules.is_empty() {
        return Err(Error::Window);
    }
    let lo = modules[0].base.get();
    let last = &modules[modules.len() - 1];
    let last_end = last
        .base
        .get()
        .checked_add(last.size)
        .ok_or(Error::Window)?;
    let hi = align_up(last_end, WINDOW_ALIGN).ok_or(Error::Window)?;
    if lo % PAGE_SIZE != 0 || hi <= lo || hi > KERNEL_BASE.get() {
        return Err(Error::Window);
    }
    for module in modules {
        let base = module.base.get();
        let end = base.checked_add(module.size).ok_or(Error::Window)?;
        if base < lo || end > hi {
            return Err(Error::Window);
        }
    }
    Ok((lo, hi))
}
pub(super) fn low_candidates(mods_lo: u64) -> Vec<u64> {
    let mut at = LOW_SEARCH_FROM;
    let mut found = Vec::new();
    loop {
        let Some(end) = at.checked_add(LOW_SIZE) else {
            break;
        };
        if end > mods_lo {
            break;
        }
        found.push(at);
        let Some(next) = at.checked_add(GIB) else {
            break;
        };
        at = next;
    }
    found
}
pub(super) fn alias_candidates(low: u64, mods_lo: u64) -> Vec<u64> {
    let Some(start) = low.checked_add(LOW_SIZE) else {
        return Vec::new();
    };
    let Some(mut at) = align_up(start, ALIAS_ALIGN) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    loop {
        let Some(end) = at.checked_add(ALIAS_SIZE) else {
            break;
        };
        if end > mods_lo {
            break;
        }
        found.push(at);
        let Some(next) = at.checked_add(ALIAS_ALIGN) else {
            break;
        };
        at = next;
    }
    found
}
pub(super) fn align_up(value: u64, align: u64) -> Option<u64> {
    value.checked_add(align - 1).map(|sum| sum & !(align - 1))
}
pub(super) fn contains(base: u64, len: u64, addr: u64, size: u64) -> bool {
    addr >= base && size <= len && addr - base <= len - size
}
pub(super) fn overlaps(a: u64, n: u64, b: u64, m: u64) -> bool {
    a < b.wrapping_add(m) && b < a.wrapping_add(n)
}
