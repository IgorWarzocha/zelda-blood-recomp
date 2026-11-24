//! Bounded observers borrow current CPU-owned bytes without making them visible.
use super::{HostMap, guard::State};
use crate::{GuestAddr, PAGE_SIZE};
use std::sync::Arc;

/// Original reservation token and topology at this observation cut. Retaining
/// the existing Arc<()> prevents identity-allocation ABA without retaining the
/// mapping, backing, broker or address space. It does not freeze CPU writes.
#[derive(Clone, Debug)]
pub struct CpuReadIdentity {
    reservation: Arc<()>,
    pub offset: u64,
    pub topology: u64,
}

impl CpuReadIdentity {
    /// Process-local diagnostic label only. Equality uses the retained token.
    pub fn reservation(&self) -> usize {
        Arc::as_ptr(&self.reservation) as usize
    }
}

impl PartialEq for CpuReadIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.reservation, &other.reservation)
            && self.offset == other.offset
            && self.topology == other.topology
    }
}

impl Eq for CpuReadIdentity {}

/// A scoped read owner. AddressSpace and the original GPU guard/history lock
/// remain loaned for its lifetime. It does not create guest PTEs, harvest write
/// watches, publish GPU bytes, or return references to live guest RAM.
pub struct CpuReadLoan<'a> {
    host: &'a HostMap,
    guard: &'a State,
}

impl CpuReadLoan<'_> {
    /// Copy a selected readable span from its original mapping. Mutable spans
    /// require a shared canonical backing. Unshared spans must be read-only.
    /// Any missing permission, guard, backing or healthy mapping declines
    /// before reading. The caller must bound allocation and total capture work.
    pub fn read(&self, address: GuestAddr, out: &mut [u8]) -> Option<CpuReadIdentity> {
        let addr = address.get();
        let size = out.len() as u64;
        let end = addr.checked_add(size)?;
        if size == 0 {
            return None;
        }
        let (index, first) = self.host.locate(addr)?;
        let mapping = &self.host.maps[index];
        if end > mapping.addr + mapping.len || mapping.watch_failed {
            return None;
        }
        let last = ((end - 1 - mapping.addr) / PAGE_SIZE) as usize;
        let count = last.checked_sub(first)?.checked_add(1)?;
        let lo = addr & !(PAGE_SIZE - 1);
        let hi = end.checked_add(PAGE_SIZE - 1)? & !(PAGE_SIZE - 1);
        if !mapping.state.allow(first, count, false) || self.guard.overlaps(lo, hi) {
            return None;
        }
        if let Some(backing) = &mapping.shared {
            // The retained memfd supplies a kernel observation even if native
            // CPU writers run concurrently. No descriptor clone or guest PTE
            // access occurs, and the output is ordinary caller-owned memory.
            backing.read(addr - mapping.addr, out).ok()?;
        } else {
            let mut page = first;
            while page <= last {
                let (state, next) = mapping.state.run(page);
                if state == super::ST_RW || next <= page {
                    return None;
                }
                page = next;
            }
            // Only unshared read-only mappings reach this raw copy. Native CPU
            // writers cannot write these pages, and AddressSpace prevents a
            // permission change/remap while the original owner is loaned.
            unsafe {
                std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len())
            };
        }
        Some(CpuReadIdentity {
            reservation: Arc::clone(&mapping.identity),
            offset: addr - mapping.addr,
            topology: mapping.observation_topology,
        })
    }
}

impl HostMap {
    pub(crate) fn diagnostic_cpu_read<T>(
        &self,
        read: impl FnOnce(&CpuReadLoan<'_>) -> T,
    ) -> Option<T> {
        let guard = self.cpu_guard()?;
        let state = guard.try_state()?;
        Some(read(&CpuReadLoan {
            host: self,
            guard: &state,
        }))
    }
}
