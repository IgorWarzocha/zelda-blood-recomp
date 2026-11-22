//! Opaque uses borrow typed membership from the original registered directory.
use super::super::descriptors::SamplerRows;
use super::*;
use crate::graphics::guest_memory::{DescriptorCached, DescriptorWitness};
use std::{collections::VecDeque, sync::OnceLock};

mod preparation;
mod products;

pub(in crate::graphics::guest_shaders) struct WideGroup {
    pub class: ImageClass,
    pub rows: Arc<super::super::descriptors::CatalogueRows<CheckedView>>,
}

pub(super) struct Catalogue {
    rows: Arc<Vec<(u32, DescriptorTexture)>>,
    wide: [OnceLock<Arc<[WideGroup]>>; 2],
}

impl Catalogue {
    fn new(resources: &Resources, pool: &DescriptorPool) -> Result<Self, BootFault> {
        // The admitted registry walks ascending logical pages and physical
        // slots. Their mapped logical IDs are unique and already ordered.
        let rows = resources.texture_descriptors(pool)?;
        debug_assert!(rows.windows(2).all(|pair| pair[0].0 < pair[1].0));
        Ok(Self {
            rows: Arc::new(rows),
            wide: Default::default(),
        })
    }

    pub fn ids(&self) -> Vec<u32> {
        self.rows.iter().map(|(id, _)| *id).collect()
    }

    pub fn view(&self, id: u32, request: ViewRequest) -> Result<Candidate, BootFault> {
        self.rows
            .binary_search_by_key(&id, |(id, _)| *id)
            .ok()
            .map_or(Ok(None), |index| {
                checked_image(&self.rows[index].1, request)
            })
    }

    fn wide(
        &self,
        request: ViewRequest,
        records: &nvn::RecordingPool,
        products: &mut products::Products,
    ) -> Result<(Arc<[WideGroup]>, usize), BootFault> {
        let array = request == ViewRequest::SampledArray2D;
        let wide = &self.wide[usize::from(array)];
        if let Some(groups) = wide.get() {
            return Ok((groups.clone(), 0));
        }
        preparation::prepare(&self.rows, request, records)?;
        // The first accepted row of each class fixes its relative group order
        // and the declared auxiliary format, just as the slot walk did.
        let mut groups = Vec::<products::Group>::new();
        let mut checked = 0;
        for (id, texture) in self.rows.iter() {
            let Some((class, view)) = checked_image(texture, request)? else {
                continue;
            };
            if array && !(class.shape == n::ImageShape::D2 && class.arrayed) {
                continue;
            }
            let index = groups
                .iter()
                .position(|other| {
                    other.class.group(n::ImageKind::Sampled) == class.group(n::ImageKind::Sampled)
                })
                .unwrap_or_else(|| {
                    groups.push(products::Group::new(class));
                    groups.len() - 1
                });
            groups[index].push(*id, view, n::ACCESS_READ);
            checked += 1;
        }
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
    sampled_rows: u64,
    lent_rows: u64,
}

impl Catalogues {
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
        if catalogue.rows.len() > 65_536 {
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
        let (groups, checked) = catalogue.wide(request, records, &mut self.products)?;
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
        &self.products
    }

    pub fn row_totals(&self) -> (u64, u64) {
        (self.sampled_rows, self.lent_rows)
    }
}
