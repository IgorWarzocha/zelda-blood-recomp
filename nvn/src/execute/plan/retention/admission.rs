//! Native product lookup, cold construction and retention at its device owner.
use super::*;

impl Shard {
    fn candidate(
        &mut self,
        key: u64,
        admission: &Admission<'_>,
        check: Option<&mut provenance::Check>,
        retired: &mut Vec<Detached>,
    ) -> Result<&Entry, stats::BindingMiss> {
        let Some(entry) = self.rows.get(&key) else {
            if let Some(check) = check {
                *check = provenance::Check::Absent;
            }
            return Err(stats::BindingMiss::Empty);
        };
        if !entry.watch.is_live() {
            if let Some(check) = check {
                *check = provenance::Check::Absent;
            }
            retired.extend(self.remove(key, "owner_revoked"));
            stats::revoked();
            return Err(stats::BindingMiss::Empty);
        }
        let outcome = admission.matches(&entry.value);
        if let Some(check) = check {
            check.observed(&entry.value, entry.installed, outcome);
        }
        let _ = entry;
        outcome.map(|()| self.rows.get(&key).unwrap())
    }
}

fn decline(visit: Option<&mut provenance::Visit<'_>>, reason: &'static str) {
    stats::decline(reason);
    if let Some(visit) = visit {
        visit.retained = reason;
    }
}

impl Cache {
    pub(in crate::execute::plan) fn binding(
        &self,
        key: u64,
        admission: Admission<'_>,
        mut visit: Option<&mut provenance::Visit<'_>>,
    ) -> Result<Arc<Ready>, Error> {
        let Admission {
            pipeline,
            packet,
            action,
            ..
        } = admission;
        let shard = &self.shards[(key % SHARDS as u64) as usize];
        let mut stale = Vec::new();
        let mut state = shard
            .lock()
            .map_err(|_| Error::Invalid("launch working set poisoned"))?;
        let miss = match state.candidate(
            key,
            &admission,
            visit.as_deref_mut().map(|visit| &mut visit.device),
            &mut stale,
        ) {
            Ok(entry) => {
                let hit = entry.value.clone();
                stats::binding_hit(&hit.interface, pipeline);
                state.touch(key, self.tick());
                drop(state);
                drop(stale);
                if let Some(visit) = visit.as_deref_mut()
                    && visit.fast.mismatch()
                {
                    visit.nominate(provenance::Cohort::MismatchHit);
                }
                return hit.lend(visit.map(|visit| &mut visit.loan));
            }
            Err(miss) => miss,
        };
        if let Some(history) = state.history.as_ref()
            && history::enabled()
        {
            history.before_build(key);
        }
        // Native allocation/descriptor work never holds the hash shard.
        drop(state);
        drop(stale);
        if let Some(visit) = visit.as_deref_mut() {
            visit.nominate(provenance::Cohort::Build);
            visit.retained = "build_failed";
        }
        stats::binding_build(miss);
        let result = Binding::build(pipeline, packet, action, || admission.local())?;
        if let Some(visit) = visit.as_deref_mut() {
            visit.built = Some(Arc::downgrade(&result.product));
            visit.retained = "not_attempted";
        }
        let mut retired = Vec::new();
        let mut state = shard.lock().unwrap();
        if let Ok(entry) = state.candidate(
            key,
            &admission,
            visit.as_deref_mut().map(|visit| &mut visit.raced),
            &mut retired,
        ) {
            let hit = entry.value.clone();
            stats::binding_hit(&hit.interface, pipeline);
            if let Some(visit) = visit.as_deref_mut() {
                visit.retained = "lost_publish_race";
            }
            state.touch(key, self.tick());
            stats::raced();
            drop(state);
            drop(retired);
            return hit.lend(visit.map(|visit| &mut visit.loan));
        }
        if let Some(entry) = state.rows.get(&key) {
            if !entry.value.expired_material() {
                decline(visit, "collision");
                return Ok(result);
            }
            // A weak original wrapper is no longer qualified. A newly
            // admitted exact key may replace that inactive nomination.
            retired.extend(state.remove(key, "expired_material"));
        }
        if result.product.bound.as_deref().is_some_and(
            |bound| matches!(bound, Bound::Heap(heap) if !heap.snapshot.optionally_retainable()),
        ) {
            // Execute the already built result. Return a cached table loan
            // rather than rebuilding or stranding the budget in dead recipes.
            self.reclaim_one(key, &mut state, &mut retired, Pressure::Tables);
            decline(visit, "product");
            return Ok(result);
        }
        let host = result.product.bytes(packet);
        let heap = result
            .product
            .bound
            .as_ref()
            .map_or(0, |b| b.retained_heap_bytes());
        let host_limit = self.host_limit() / SHARDS;
        if host > host_limit || heap > HEAP_LIMIT {
            decline(visit, "oversize");
            return Ok(result);
        }
        // A pressure shrink is retired in bounded maintenance cohorts, not
        // by the first required draw arriving at an over-limit shard.
        if state.host > host_limit {
            if history::enabled() {
                state
                    .history
                    .get_or_insert_with(Default::default)
                    .refused(key);
            }
            decline(visit, "pressure");
            return Ok(result);
        }
        let mut watch = lifetime::Watch::default();
        for image in result.images.iter() {
            watch.image_identity(&image.surface);
        }
        let retains_backing = result.product.set_backing();
        for material in packet.materials.iter().flatten() {
            material.watch_launch_plan(&mut watch, retains_backing);
            if retains_backing {
                for surface in material.read_surfaces().chain(material.written_surfaces()) {
                    watch.image(surface);
                }
            }
        }
        // Include conservative bucket slack and recency nodes, not just the
        // value stored in the shard's hash table.
        let word = std::mem::size_of::<usize>();
        let needs_backing = watch.footprints().next().is_some();
        let watch_bytes = if needs_backing {
            watch.len() * (6 * word + std::mem::size_of::<lifetime::Lease>())
        } else {
            watch.len() * std::mem::size_of::<Arc<AtomicBool>>()
        };
        let host = host + 2 * std::mem::size_of::<Entry>() + 12 * word + watch_bytes;
        if host > host_limit {
            decline(visit, "oversize");
            return Ok(result);
        }
        while state.host + host > host_limit || state.heap + heap > HEAP_LIMIT {
            let &(_, victim) = state.order.first().unwrap();
            let reason = if state.host + host > host_limit {
                "host"
            } else {
                "heap"
            };
            state.evict(victim, &mut retired, reason);
        }
        let backing = if needs_backing {
            let Some(backing) = self.reclaim_backing(key, &mut state, &mut watch, &mut retired)
            else {
                decline(visit, "backing");
                drop(state);
                drop(retired);
                return Ok(result);
            };
            Some(backing)
        } else {
            None
        };
        let installed = self.tick();
        let watch = if backing.is_some() {
            let weak = Arc::downgrade(shard);
            let revoke: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if let Some(shard) = weak.upgrade() {
                    let entry = {
                        let mut shard = shard.lock().unwrap();
                        if shard
                            .rows
                            .get(&key)
                            .is_some_and(|entry| entry.installed == installed)
                        {
                            shard.remove(key, "owner_revoked")
                        } else {
                            None
                        }
                    };
                    if entry.is_some() {
                        stats::revoked();
                    }
                    drop(entry);
                }
            });
            let Some(links) = watch.register(&revoke) else {
                decline(visit, "retired");
                drop(state);
                drop(retired);
                return Ok(result);
            };
            WatchGuard::Legacy {
                _links: links,
                _revoke: revoke,
            }
        } else {
            let Some(flags) = watch.register_flags() else {
                decline(visit, "retired");
                drop(state);
                drop(retired);
                return Ok(result);
            };
            WatchGuard::Flags(flags)
        };
        let use_clock = self.tick();
        state.host += host;
        state.heap += heap;
        if stats::configured() {
            HOST.fetch_add(host as u64, Relaxed);
            HEAP.fetch_add(heap, Relaxed);
            ENTRIES.fetch_add(1, Relaxed);
        }
        let has_shared_products = matches!(
            result.product.bound.as_deref(),
            Some(Bound::Heap(heap)) if heap.snapshot.has_shared_products()
        );
        state.order.insert((use_clock, key));
        if backing.is_some() {
            state.backing_order.insert((use_clock, key));
        }
        if has_shared_products {
            state.tables_order.insert((use_clock, key));
        }
        state.rows.insert(
            key,
            Entry {
                value: result.product.clone(),
                installed,
                use_clock,
                host,
                heap,
                has_shared_products,
                watch,
                _backing: backing,
            },
        );
        drop(state);
        drop(retired);
        if let Some(visit) = visit {
            visit.retained = "installed";
            visit.installed = installed;
        }
        Ok(result)
    }
}
