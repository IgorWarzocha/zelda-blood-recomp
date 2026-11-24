//! Opaque uses borrow typed membership from the original registered directory.
use super::super::descriptors::SamplerRows;
use super::*;
use crate::graphics::guest_memory::{DescriptorCached, DescriptorWitness, TexturePage};
use std::{collections::VecDeque, sync::OnceLock};

mod pages;
mod products;

pub(in crate::graphics::guest_shaders) struct WideGroup {
    pub class: ImageClass,
    pub rows: Arc<super::super::descriptors::CatalogueRows<CheckedView>>,
}

pub(super) struct Catalogue {
    pages: Vec<TexturePage>,
    wide: [OnceLock<Arc<[WideGroup]>>; 2],
}

impl Catalogue {
    fn new(resources: &Resources, pool: &DescriptorPool) -> Result<Self, BootFault> {
        Ok(Self {
            pages: resources.texture_pages(pool)?,
            wide: Default::default(),
        })
    }

    pub fn ids(&self) -> Vec<u32> {
        self.pages
            .iter()
            .flat_map(TexturePage::textures)
            .map(|(id, _)| id)
            .collect()
    }

    pub fn view(&self, id: u32, request: ViewRequest) -> Result<Candidate, BootFault> {
        let index = self.pages.partition_point(|page| page.first() <= id);
        index
            .checked_sub(1)
            .and_then(|at| self.pages[at].texture(id))
            .map_or(Ok(None), |texture| checked_image(&texture, request))
    }

    fn wide(
        &self,
        request: ViewRequest,
        records: &nvn::RecordingPool,
        products: &mut products::Products,
        pages: &mut pages::Pages,
    ) -> Result<(Arc<[WideGroup]>, usize), BootFault> {
        let array = request == ViewRequest::SampledArray2D;
        let wide = &self.wide[usize::from(array)];
        if let Some(groups) = wide.get() {
            return Ok((groups.clone(), 0));
        }
        let (groups, checked) = pages.compose(&self.pages, request, records)?;
        let groups = groups
            .into_iter()
            .map(|group| WideGroup {
                class: group.class,
                rows: products.select(group),
            })
            .collect();
        Ok((wide.get_or_init(|| groups).clone(), checked))
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Catalogues {
    entries: VecDeque<([u64; 3], DescriptorCached<Arc<Catalogue>>)>,
    samplers: VecDeque<([u64; 3], DescriptorCached<Arc<SamplerRows>>)>,
    products: products::Products,
    pages: pages::Pages,
    sampled_rows: u64,
    lent_rows: u64,
}

impl Catalogues {
    pub(super) fn retained(
        &self,
        resources: &Resources,
        witness: &DescriptorWitness,
    ) -> Option<Arc<Catalogue>> {
        let key = witness.key();
        self.entries.iter().find_map(|(candidate, entry)| {
            (*candidate == key)
                .then(|| entry.clone_for_metadata(resources.descriptor_scope()))
                .flatten()
        })
    }

    pub(super) fn retained_wide(
        catalogue: &Catalogue,
        request: ViewRequest,
    ) -> Option<Arc<[WideGroup]>> {
        catalogue.wide[usize::from(request == ViewRequest::SampledArray2D)]
            .get()
            .cloned()
    }

    pub(super) fn retained_samplers(
        &self,
        resources: &Resources,
        witness: &DescriptorWitness,
    ) -> Option<Arc<SamplerRows>> {
        let key = witness.key();
        self.samplers.iter().find_map(|(candidate, entry)| {
            (*candidate == key)
                .then(|| entry.clone_for_metadata(resources.descriptor_scope()))
                .flatten()
        })
    }

    pub(super) fn get(
        &mut self,
        resources: &Resources,
        pool: &DescriptorPool,
        witness: &DescriptorWitness,
    ) -> Result<Arc<Catalogue>, BootFault> {
        let key = witness.key();
        if let Some((i, hit)) =
            self.entries
                .iter_mut()
                .enumerate()
                .find_map(|(i, (current, entry))| {
                    (*current == key)
                        .then(|| {
                            entry.with_scope(resources.descriptor_scope(), |value| {
                                (i, value.clone())
                            })
                        })
                        .flatten()
                })
        {
            let entry = self.entries.remove(i).unwrap();
            self.entries.push_front(entry);
            return Ok(hit);
        }
        let catalogue = Arc::new(Catalogue::new(resources, pool)?);
        if catalogue
            .pages
            .iter()
            .map(TexturePage::capacity)
            .sum::<usize>()
            > 65_536
        {
            return Ok(catalogue);
        }
        self.entries.retain(|(old, _)| old[0] != key[0]);
        self.entries.push_front((
            key,
            DescriptorCached::new(catalogue.clone(), [witness], resources.descriptor_scope()),
        ));
        self.entries.truncate(4);
        Ok(catalogue)
    }

    pub(super) fn wide(
        &mut self,
        catalogue: &Catalogue,
        request: ViewRequest,
        records: &nvn::RecordingPool,
    ) -> Result<Arc<[WideGroup]>, BootFault> {
        let (groups, checked) =
            catalogue.wide(request, records, &mut self.products, &mut self.pages)?;
        self.sampled_rows += checked as u64;
        Ok(groups)
    }

    pub(super) fn samplers(
        &mut self,
        resources: &Resources,
        pool: &DescriptorPool,
        witness: &DescriptorWitness,
    ) -> Result<Arc<SamplerRows>, BootFault> {
        let key = witness.key();
        for (candidate, entry) in &mut self.samplers {
            if *candidate == key
                && let Some(rows) =
                    entry.with_scope(resources.descriptor_scope(), |rows| rows.clone())
            {
                return Ok(rows);
            }
        }
        let rows = Arc::new(SamplerRows::retained(
            resources.sampler_descriptors(pool)?.into_iter().collect(),
        )?);
        self.samplers.retain(|(old, _)| old[0] != key[0]);
        self.samplers.push_front((
            key,
            DescriptorCached::new(rows.clone(), [witness], resources.descriptor_scope()),
        ));
        self.samplers.truncate(4);
        Ok(rows)
    }

    pub fn lend(&mut self, rows: usize) {
        self.lent_rows += rows as u64;
    }

    pub fn product_totals(&self) -> impl std::fmt::Display + '_ {
        struct Totals<'a>(&'a products::Products, &'a pages::Pages);
        impl std::fmt::Display for Totals<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{} {}", self.0, self.1)
            }
        }
        Totals(&self.products, &self.pages)
    }

    pub fn row_totals(&self) -> (u64, u64) {
        (self.sampled_rows, self.lent_rows)
    }
}
