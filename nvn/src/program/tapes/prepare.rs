//! Original entries choose one native owner, whether they fill a programme or
//! sit between ordinary operations. Both use the same cache and recording path.
use super::super::stream::{Entry, Prepared};
use super::*;
use crate::commands::Op;

pub(in crate::program) fn draw_count(entries: &[Entry<'_>]) -> usize {
    entries
        .iter()
        .take_while(|entry| {
            !entry.report_cut
                && matches!(entry.op, Op::Launch(launch)
                if launch.generated_identity().is_some()
                && !launch.buffer_uses().any(|use_| use_.scope.write)
                && launch.image_uses().iter().all(|use_| use_.attachment_only || !use_.writes()))
        })
        .count()
}

impl Cache {
    pub(in crate::program) fn prepare<'a>(
        self: &Arc<Self>,
        ctx: &Arc<Context>,
        streams: impl Iterator<Item = Stream<'a>> + Clone,
        clock: Option<&Arc<Engine>>,
        work: &mut [u64; WORK],
    ) -> Result<Preparation<'a>, Error> {
        let exact_key = clock.and_then(|_| exact::key(streams.clone()));
        if let (Some(engine), Some(key)) = (clock, exact_key.as_deref())
            && let Some(template) = self.exact(key, engine, work)?
        {
            let invocation = template.exact.as_ref().unwrap();
            let counts = invocation.counts;
            let seeds = invocation.seeds();
            work[43] = 1;
            return Ok(Preparation::Retained(
                self.product(template, counts, seeds, true, work, None),
            ));
        }
        let prepared = Prepared::new(streams.clone(), true);
        let Some(engine) = clock else {
            work[13] = 1;
            return Ok(Preparation::Ordinary(prepared));
        };
        if streams
            .clone()
            .any(|stream| stream.source.window_extent.is_some())
        {
            work[6 + plan::Decline::Window as usize] = 1;
            return Ok(Preparation::Ordinary(prepared));
        }
        if !prepared.report_cuts.is_empty() {
            work[6 + plan::Decline::Operation as usize] = 1;
            return Ok(Preparation::Ordinary(prepared));
        }
        let sources = streams
            .map(|stream| stream.source.timestamp_count)
            .collect();
        match self.prepare_entries(
            ctx,
            &prepared.entries,
            sources,
            Some(engine),
            exact_key,
            work,
        )? {
            Some(product) => Ok(Preparation::Retained(product)),
            None => Ok(Preparation::Ordinary(prepared)),
        }
    }

    pub(in crate::program) fn prepare_draws(
        self: &Arc<Self>,
        ctx: &Arc<Context>,
        entries: &[Entry<'_>],
        work: &mut [u64; WORK],
    ) -> Result<Option<Product>, Error> {
        self.prepare_entries(ctx, entries, Vec::new(), None, None, work)
    }

    fn prepare_entries(
        self: &Arc<Self>,
        ctx: &Arc<Context>,
        entries: &[Entry<'_>],
        sources: Vec<u32>,
        engine: Option<&Arc<Engine>>,
        exact_key: Option<Vec<u64>>,
        work: &mut [u64; WORK],
    ) -> Result<Option<Product>, Error> {
        let hash = plan::key(entries, &sources);
        let mut discarded = Vec::new();
        let (prior, last_use) = {
            let mut idle = self
                .idle
                .lock()
                .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
            idle.clock = idle.clock.saturating_add(1);
            let last_use = idle.clock;
            let selected = idle.rows.get_mut(&hash).and_then(|rows| {
                for index in (0..rows.len()).rev() {
                    if !rows[index].identity.live() {
                        discarded.push(rows.swap_remove(index));
                    }
                }
                rows.iter()
                    .position(|row| {
                        (match (&row._engine, engine) {
                            (Some(old), Some(now)) => Arc::ptr_eq(old, now),
                            (None, None) => true,
                            _ => false,
                        }) && row.identity.matches(ctx, entries, &sources)
                    })
                    .map(|index| rows.swap_remove(index))
            });
            for template in discarded.iter().chain(selected.iter()) {
                idle.remove(template);
            }
            for template in &discarded {
                idle.note_expired(template.identity.expired());
            }
            if selected.is_none() && platform::frame_trace::event_enabled("nvn_ordered_batch") {
                let reason = idle
                    .active
                    .get(&hash)
                    .into_iter()
                    .flatten()
                    .filter_map(Weak::upgrade)
                    .filter(|identity| identity.live())
                    .map(|identity| identity.difference(ctx, entries, &sources).unwrap_or(25))
                    .max()
                    .unwrap_or(19);
                work[reason] += 1;
            }
            if idle.rows.get(&hash).is_some_and(Vec::is_empty) {
                idle.rows.remove(&hash);
            }
            idle.report(work);
            (selected, last_use)
        };
        // Expired fixed operands cannot be revived; release native owners unlocked.
        drop(discarded);
        let reused = prior.is_some();
        let mut template = match prior {
            Some(template) => template,
            None => {
                let input = match Identity::new(ctx, entries, sources) {
                    Ok(Some(input)) => Arc::new(input),
                    Ok(None) => {
                        work[12] = 1;
                        return Ok(None);
                    }
                    Err(reason) => {
                        work[6 + reason as usize] = 1;
                        return Ok(None);
                    }
                };
                let timestamps = Batches::from_counts(input.sources.iter().copied(), engine)?;
                let Some(draws) = draws::Draws::new(ctx, entries, &input)? else {
                    work[14] = 1;
                    return Ok(None);
                };
                work[46..50].copy_from_slice(&draws.actions.recording_work());
                work[ROOT_WORK].copy_from_slice(&draws.root_work);
                work[4..6].copy_from_slice(&draws.publication);
                let mut template = record::record(
                    ctx,
                    entries,
                    input,
                    hash,
                    timestamps,
                    engine.cloned(),
                    draws,
                )?;
                template.registry = Arc::downgrade(self);
                let mut idle = self
                    .idle
                    .lock()
                    .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
                idle.active
                    .entry(hash)
                    .or_default()
                    .push(Arc::downgrade(&template.identity));
                idle.live += 1;
                idle.largest = idle.largest.max(template.total_bytes());
                template
            }
        };
        template.last_use = last_use;
        let mut changes = (reused
            && template.physically_retired
            && platform::frame_trace::event_enabled(changes::EVENT))
        .then(Box::<changes::Changes>::default);
        if reused {
            let (counts, explicit_changed) = template.actions.publish(
                (0..template.identity.draws.len()).map(|i| template.identity.launch(entries, i)),
                changes.as_deref_mut(),
                (&mut work[ROOT_WORK]).try_into().unwrap(),
            )?;
            template.preprocessed &= !explicit_changed;
            work[4..6].copy_from_slice(&counts);
            template.facts.reports[COHORT_WORK].fill(0);
            for table in &mut template.tables {
                let counts = table.update(entries)?;
                work[4] += counts[0];
                work[5] += counts[1];
                for (sum, value) in template.facts.reports[COHORT_WORK]
                    .iter_mut()
                    .zip(table.cohort_work())
                {
                    *sum += value;
                }
            }
            work[17] = work[4];
            work[18] = work[5];
        } else {
            let table_bytes = template.tables.iter().map(Table::input_bytes).sum::<u64>();
            work[4] += table_bytes;
            work[5] += table_bytes;
            work[15] = work[4];
            work[16] = work[5];
        }
        let counts = exact::Counts::from(template.identity.as_ref());
        let mut seeds = super::super::seed_images::SeedImages::default();
        for entry in entries {
            match entry.op {
                Op::Launch(launch) => {
                    for use_ in launch.image_uses() {
                        seeds.add(&use_.surface);
                    }
                }
                Op::CopyImage(copy) => {
                    seeds.add(&copy.src);
                    seeds.add(&copy.dst);
                }
                _ => {}
            }
        }
        let seeds = seeds.finish();
        template.exact = exact_key.map(|key| exact::Invocation::new(key, counts, &seeds));
        Ok(Some(
            self.product(template, counts, seeds, reused, work, changes),
        ))
    }

    fn exact(
        &self,
        key: &[u64],
        engine: &Arc<Engine>,
        work: &mut [u64; WORK],
    ) -> Result<Option<Template>, Error> {
        let mut idle = self
            .idle
            .lock()
            .map_err(|_| Error::Invalid("retained tape cache poisoned"))?;
        let found = idle.take_exact(key, engine);
        let Some(mut template) = found else {
            return Ok(None);
        };
        // The complete sequence of live Sources owns every matched operand.
        // Their original mapping/material/alias admission still ran before
        // linking. The exact key adds no independent authority.
        idle.clock = idle.clock.saturating_add(1);
        template.last_use = idle.clock;
        idle.report(work);
        Ok(Some(template))
    }
}
