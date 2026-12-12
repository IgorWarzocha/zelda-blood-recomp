//! Resource construction and command preparation share narrow allocation and
//! mapping capabilities, independently of the queue's submission owner.
use crate::{
    Error,
    context::Context,
    fault::Bank,
    map::{Epoch, Maps},
};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

mod data;
mod mappings {
    //! Resolve against the admitted original row owner, or the live index for
    //! callers without an admission cut. Lend the original Mapping incarnations
    //! directly; only an actually vacant part needs a new absence receipt.
    use super::Preparation;
    use crate::{
        Error, PhysicalSlice,
        map::{Owners, Parts, Resident},
    };

    fn bind(part: Resident) -> (u64, PhysicalSlice) {
        (part.guest, PhysicalSlice::bound(part.span, part.owners))
    }

    impl Preparation {
        /// Removal and insertion revisions of the original admitted row cut.
        /// A new insertion does not revoke older positive mapping witnesses,
        /// but a later result must not supply rows absent from an earlier cut.
        pub fn mapping_cut(&self) -> (u64, u64) {
            self.1.cut()
        }

        pub fn binding_tail(&self, guest: u64) -> Result<PhysicalSlice, Error> {
            let (row, span) = self.1.tail(guest)?;
            Ok(PhysicalSlice::bound(span, Owners::One(row)))
        }

        pub fn binding(&self, guest: u64, size: u64) -> Result<PhysicalSlice, Error> {
            self.1.required(guest, size).map(|part| bind(part).1)
        }

        /// Transfers may cross physical rows but must never compact a guest
        /// hole into the byte stream. Keep a single contiguous span inline.
        pub fn transfer_parts(
            &self,
            guest: u64,
            size: u64,
        ) -> Result<smallvec::SmallVec<[PhysicalSlice; 1]>, Error> {
            Ok(match self.1.required_parts(guest, size)? {
                Parts::One(part) => smallvec::smallvec![bind(part).1],
                Parts::Many(parts) => parts.into_iter().map(|part| bind(part).1).collect(),
                Parts::Empty => smallvec::SmallVec::new(),
            })
        }

        pub fn binding_parts(
            &self,
            guest: u64,
            size: u64,
        ) -> Result<Vec<(u64, PhysicalSlice)>, Error> {
            let mut missing = Vec::new();
            Ok(match self.1.covered(guest, size, &mut missing)? {
                Parts::One(part) => vec![bind(part)],
                Parts::Many(parts) => parts.into_iter().map(bind).collect(),
                Parts::Empty => Vec::new(),
            })
        }
    }
}

/// Cloneable preparation capability. Every clone uses the same arenas and
/// helper caches. Only `Device` changes mappings or accepts guest queue work.
#[derive(Clone)]
pub struct Preparation(pub(crate) Arc<Shared>, pub(crate) Maps);

pub(crate) struct Shared {
    pub ctx: Arc<Context>,
    pub(crate) page_table: Arc<crate::PageTable>,
    pub mappings: Epoch,
    pub uploads: crate::upload_arena::Uploads,
    pub shader_data: crate::upload_arena::Uploads,
    pub publications: Arc<crate::publication::Store>,
    pub fault: Arc<Bank>,
    pub samplers: RwLock<crate::descriptor::sampler::Cache>,
    pub rates: Mutex<crate::rate::Rates>,
    pub tiling: crate::tiling::Cache,
    pub seeds: crate::device::texture_producer::Seeds,
    pub astc: crate::astc::Decoder,
    pub clock: OnceLock<Arc<crate::timestamp::Engine>>,
}

impl Preparation {
    pub(crate) fn new(
        ctx: Arc<Context>,
        maps: Maps,
        graphics: Arc<crate::timeline::Timeline>,
        page_table: Arc<crate::PageTable>,
    ) -> Result<Self, Error> {
        let fault = Bank::new(&ctx)?;
        let seeds = crate::device::texture_producer::Seeds::new(&ctx, graphics)?;
        Ok(Self(
            Arc::new(Shared {
                ctx,
                page_table,
                mappings: maps.epoch.clone(),
                fault,
                uploads: Default::default(),
                shader_data: crate::upload_arena::Uploads::shader_data(),
                publications: Default::default(),
                samplers: Default::default(),
                rates: Default::default(),
                tiling: Default::default(),
                seeds,
                astc: Default::default(),
                clock: Default::default(),
            }),
            maps,
        ))
    }

    pub fn page_table_bda(&self) -> u64 {
        self.0.page_table.address()
    }

    pub fn page_table_entries(&self) -> u32 {
        self.0.page_table.page_count()
    }

    pub fn direct_sideband(&self, sampler: bool, base: u32, bytes: u64) -> Result<u64, Error> {
        self.context()
            .renderer
            .direct_sideband(sampler, base, bytes)
            .map_err(|e| Error::Loader(format!("retained graphics descriptor heap: {e:?}")))
    }

    pub fn direct_sideband_write(
        &self,
        sampler: bool,
        base: u32,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        self.context()
            .renderer
            .direct_sideband_write(sampler, base, offset, bytes)
            .map_err(|e| Error::Loader(format!("retained graphics descriptor heap: {e:?}")))
    }

    pub fn place_direct_image(
        &self,
        index: u32,
        view: &crate::TextureView,
        storage: bool,
    ) -> Result<(), Error> {
        let Some(desc) = view.0.heap[usize::from(storage)].as_ref() else {
            return Ok(());
        };
        if view.surface().pending_seed().is_some() {
            self.context().push_direct_seed(view.surface());
        }
        self.context()
            .renderer
            .direct_place(false, index, desc)
            .map_err(|e| Error::Loader(format!("retained graphics descriptor heap: {e:?}")))
    }

    pub fn clear_direct_image(&self, index: u32) -> Result<(), Error> {
        self.context()
            .renderer
            .direct_clear(false, index)
            .map_err(|e| Error::Loader(format!("retained graphics descriptor heap: {e:?}")))
    }

    pub fn page_table(&self) -> &Arc<crate::PageTable> {
        &self.0.page_table
    }

    pub fn tiny_page_table(
        &self,
        l1_entries: u32,
        mappings: &[(u64, u64, u64, u64)],
    ) -> Result<Arc<crate::PageTable>, Error> {
        crate::PageTable::new_tiny(&self.0.ctx, l1_entries, mappings)
    }

    /// Capture the mapping row owner without copying it or its witnesses.
    pub fn admit_mappings(&self) -> Result<Self, Error> {
        Ok(Self(self.0.clone(), self.1.admit()?))
    }

    pub fn caps(&self) -> &crate::GpuCaps {
        &self.0.ctx.caps
    }

    /// Read-only invalidation receipt. This does not grant address resolution.
    pub fn mapping_revision(&self) -> u64 {
        self.0.mappings.revision()
    }

    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.0.ctx
    }
}
