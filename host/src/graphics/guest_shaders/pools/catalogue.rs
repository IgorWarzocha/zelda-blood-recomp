//! Opaque uses borrow typed membership from the original registered directory.
use super::super::descriptors::SamplerRows;
use super::*;
use crate::graphics::guest_memory::{DescriptorCached, DescriptorWitness};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::OnceLock,
};

mod preparation;

pub(in crate::graphics::guest_shaders) struct WideGroup {
    pub class: ImageClass,
    pub rows: Arc<super::super::descriptors::CatalogueRows<CheckedView>>,
}

struct Row {
    binding: TextureBinding,
    sampled: OnceLock<Candidate>,
    sampled_array: OnceLock<Candidate>,
}

impl Row {
    fn view(&self, request: ViewRequest) -> Result<Candidate, BootFault> {
        if request == ViewRequest::Storage {
            return checked_image(&self.binding, n::ImageKind::Storage);
        }
        if request == ViewRequest::SampledArray2D {
            if let Some(value) = self.sampled_array.get() {
                return Ok(value.clone());
            }
            let value = request.adapt(self.view(ViewRequest::Sampled)?);
            return Ok(self.sampled_array.get_or_init(|| value).clone());
        }
        if let Some(value) = self.sampled.get() {
            return Ok(value.clone());
        }
        let value = checked_image(&self.binding, n::ImageKind::Sampled)?;
        Ok(self.sampled.get_or_init(|| value).clone())
    }
}

pub(super) struct Catalogue {
    rows: Arc<BTreeMap<u32, Row>>,
    wide: [OnceLock<Arc<[WideGroup]>>; 2],
}

impl Catalogue {
    fn new(resources: &Resources, pool: &DescriptorPool) -> Result<Self, BootFault> {
        Ok(Self {
            rows: Arc::new(
                resources
                    .texture_descriptors(pool)?
                    .into_iter()
                    .map(|(id, binding)| {
                        (
                            id,
                            Row {
                                binding,
                                sampled: OnceLock::new(),
                                sampled_array: OnceLock::new(),
                            },
                        )
                    })
                    .collect(),
            ),
            wide: Default::default(),
        })
    }

    pub fn ids(&self) -> Vec<u32> {
        self.rows.keys().copied().collect()
    }

    pub fn view(&self, id: u32, request: ViewRequest) -> Result<Candidate, BootFault> {
        self.rows.get(&id).map_or(Ok(None), |row| row.view(request))
    }

    pub fn wide(
        &self,
        request: ViewRequest,
        records: &nvn::RecordingPool,
    ) -> Result<(Arc<[WideGroup]>, usize), BootFault> {
        use super::super::descriptors::CatalogueRows;
        let array = request == ViewRequest::SampledArray2D;
        let wide = &self.wide[usize::from(array)];
        if let Some(groups) = wide.get() {
            return Ok((groups.clone(), 0));
        }
        preparation::prepare(&self.rows, request, records)?;
        // The first accepted row of each class fixes its relative group order
        // and the declared auxiliary format, just as the slot walk did.
        let mut groups: Vec<(ImageClass, Vec<(u32, (CheckedView, u32))>)> = Vec::new();
        let mut checked = 0;
        for (&id, row) in self.rows.iter() {
            let Some((class, view)) = row.view(request)? else {
                continue;
            };
            if array && !(class.shape == n::ImageShape::D2 && class.arrayed) {
                continue;
            }
            let index = groups
                .iter()
                .position(|(other, _)| {
                    other.group(n::ImageKind::Sampled) == class.group(n::ImageKind::Sampled)
                })
                .unwrap_or_else(|| {
                    groups.push((class, Vec::new()));
                    groups.len() - 1
                });
            groups[index].1.push((id, (view, n::ACCESS_READ)));
            checked += 1;
        }
        let groups = groups
            .into_iter()
            .map(|(class, rows)| WideGroup {
                class,
                // Each group receives unique ascending directory slots.
                // Collection uses the immutable tree bulk constructor.
                rows: Arc::new(CatalogueRows::new(rows.into_iter().collect())),
            })
            .collect();
        Ok((wide.get_or_init(|| groups).clone(), checked))
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Catalogues {
    entries: VecDeque<([u64; 3], DescriptorCached<Arc<Catalogue>>)>,
    samplers: VecDeque<([u64; 3], DescriptorCached<Arc<SamplerRows>>)>,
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

    pub(super) fn record(&mut self, checked: usize) {
        self.sampled_rows += checked as u64;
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

    pub fn row_totals(&self) -> (u64, u64) {
        (self.sampled_rows, self.lent_rows)
    }
}
