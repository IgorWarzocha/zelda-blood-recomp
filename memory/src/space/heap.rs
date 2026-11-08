use super::place::align_up;
use super::{Module, HEAP_QUANTUM};
use crate::host::Protect;
use crate::{Error, GuestAddr, MemoryAttr, ModuleImage, Permission, SvcResult, PAGE_SIZE};

impl super::AddressSpace {
    /// Publish loader records (`RtLoaded`). Call after [`Self::reserve`] and
    /// before the guest changes heap size, so `image_bytes` matches `memory.c`.
    pub fn bind_modules(&mut self, modules: &[ModuleImage]) -> Result<(), Error> {
        self.ready()?;
        let mut bound = Vec::with_capacity(modules.len());
        for image in modules {
            if image.size == 0
                || image.size % PAGE_SIZE != 0
                || image.data_off > image.size
                || image.data_off % PAGE_SIZE != 0
                || image.text_end > image.size
            {
                return Err(Error::Window);
            }
            let base = image.base.get();
            let end = base.checked_add(image.size).ok_or(Error::Window)?;
            if base < self.mods_lo || end > self.mods_hi {
                return Err(Error::Window);
            }
            bound.push(Module {
                image: *image,
                perm: None,
            });
        }
        self.modules = bound;
        Ok(())
    }

    /// SetHeapSize (0x01). Success is the heap base.
    pub fn set_heap_size(&mut self, size: u64) -> Result<GuestAddr, Error> {
        self.ready()?;
        if size > self.layout.heap.size
            || size % HEAP_QUANTUM != 0
            || size.saturating_add(self.image_bytes()) > self.layout.pool
        {
            return Err(Error::HeapSize(SvcResult::INVALID_STATE));
        }
        let base = self.layout.heap.base.get();
        if size > self.heap_size {
            self.commit(base + self.heap_size, size - self.heap_size, "heap")?;
        }
        if size < self.heap_size {
            self.decommit(base + size, self.heap_size - size, "heap")?;
        }
        self.heap_size = size;
        Ok(self.layout.heap.base)
    }

    /// SetMemoryPermission (0x02).
    pub fn set_permission(
        &mut self,
        addr: GuestAddr,
        size: u64,
        perm: Permission,
    ) -> Result<SvcResult, Error> {
        self.ready()?;
        let a = addr.get();
        if a & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_ADDRESS);
        }
        if size == 0 || size & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_SIZE);
        }
        let perm_byte = match perm {
            Permission::None => 0u8,
            Permission::Read => 1,
            Permission::ReadWrite => 3,
            Permission::ReadExecute => return Ok(SvcResult::INVALID_NEW_PERMISSION),
        };
        let Some(index) = self.module_data(a, size) else {
            return Ok(SvcResult::INVALID_STATE);
        };
        let start = self.perm_index(index, a);
        let count = (size / PAGE_SIZE) as usize;
        let lock = MemoryAttr::PERMISSION_LOCKED.get() as u8;
        let old = {
            let table = self.perm_vec(index);
            if table[start..start + count]
                .iter()
                .any(|byte| byte & lock != 0)
            {
                return Ok(SvcResult::INVALID_STATE);
            }
            let old = table[start..start + count].to_vec();
            table[start..start + count].fill(perm_byte);
            old
        };
        let protect = match perm {
            Permission::ReadWrite => Protect::ReadWrite,
            Permission::Read => Protect::Read,
            Permission::None | Permission::ReadExecute => Protect::None,
        };
        if let Err(error) = self.protect(a, size, protect, "module data") {
            self.perm_vec(index)[start..start + count].copy_from_slice(&old);
            return Err(error);
        }
        Ok(SvcResult::OK)
    }

    /// SetMemoryAttribute (0x03). The only accepted attribute is the RELRO lock.
    pub fn set_attribute(
        &mut self,
        addr: GuestAddr,
        size: u64,
        mask: MemoryAttr,
        attr: MemoryAttr,
    ) -> Result<SvcResult, Error> {
        self.ready()?;
        let a = addr.get();
        if a & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_ADDRESS);
        }
        if size == 0 || size & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_SIZE);
        }
        if mask != MemoryAttr::PERMISSION_LOCKED || attr != MemoryAttr::PERMISSION_LOCKED {
            return Ok(SvcResult::INVALID_NEW_PERMISSION);
        }
        let Some(index) = self.module_data(a, size) else {
            return Ok(SvcResult::INVALID_STATE);
        };
        let start = self.perm_index(index, a);
        let count = (size / PAGE_SIZE) as usize;
        let lock = MemoryAttr::PERMISSION_LOCKED.get() as u8;
        let table = self.perm_vec(index);
        for byte in &mut table[start..start + count] {
            *byte |= lock;
        }
        Ok(SvcResult::OK)
    }

    pub(super) fn module_index(&self, addr: u64) -> Option<usize> {
        self.modules
            .iter()
            .position(|module| addr.wrapping_sub(module.image.base.get()) < module.image.size)
    }

    fn module_data(&self, addr: u64, size: u64) -> Option<usize> {
        let index = self.module_index(addr)?;
        let module = &self.modules[index].image;
        let off = addr - module.base.get();
        if off >= module.data_off && size <= module.size - off {
            Some(index)
        } else {
            None
        }
    }

    fn perm_index(&self, index: usize, addr: u64) -> usize {
        let module = &self.modules[index].image;
        ((addr - module.base.get() - module.data_off) / PAGE_SIZE) as usize
    }

    fn perm_vec(&mut self, index: usize) -> &mut Vec<u8> {
        if self.modules[index].perm.is_none() {
            let module = &self.modules[index].image;
            let pages = ((module.size - module.data_off) / PAGE_SIZE) as usize;
            self.modules[index].perm = Some(vec![Permission::ReadWrite as u8; pages]);
        }
        match &mut self.modules[index].perm {
            Some(table) => table,
            None => unreachable!("permission table was just created"),
        }
    }

    pub(super) fn page_perm(&self, index: usize, off: u64) -> u32 {
        let module = &self.modules[index];
        if off < module.image.data_off {
            let text_end =
                align_up(module.image.text_end, PAGE_SIZE).unwrap_or(module.image.data_off);
            return if off < text_end {
                Permission::ReadExecute as u32
            } else {
                Permission::Read as u32
            };
        }
        match &module.perm {
            Some(table) => u32::from(table[((off - module.image.data_off) / PAGE_SIZE) as usize]),
            None => Permission::ReadWrite as u32,
        }
    }
}
