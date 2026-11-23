//! A bounded ordered graphics-only pilot: copy a changed CPU generation
//! directly into sealed pages, then bypass the guest-resident seed for just
//! that launch. Original raw authority and the resident-copy stamp stay put.
use super::*;
use std::collections::VecDeque;
use std::sync::{
    Weak,
    atomic::{AtomicU64, Ordering::Relaxed},
};

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct ReadonlyStorage {
    entries: VecDeque<Entry>,
}

struct Entry {
    pool: u64,
    range: Range<u64>,
    stamp: CpuSourceStamp,
    slice: nvn::PhysicalSlice,
    variant: Option<(Weak<dyn Send + Sync>, nvn::Program)>,
}

pub(super) struct Substitution {
    pub program: nvn::Program,
    pub pool: u64,
    pub range: Range<u64>,
    pub copied: u64,
    pub resident_dirty: u64,
}

impl ReadonlyStorage {
    pub fn retire(&mut self, pool: u64) {
        self.entries.retain(|entry| entry.pool != pool);
        for entry in &mut self.entries {
            entry.variant = None;
        }
    }
}

impl Resources {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn readonly_storage(
        &mut self,
        device: &nvn::Device,
        space: &mut memory::AddressSpace,
        observation: &mut CpuWriteObservation,
        program: &nvn::Program,
        plan: &Plan,
        pending: &IssueInputs,
        prefix: Option<&residency::AliasPrefix>,
    ) -> Result<Option<Substitution>, BootFault> {
        let preparation = device.preparation();
        if !preparation.imports_guest_storage() {
            return Ok(None);
        }
        if program.has_ordered_launches() || plan.image_epoch.is_some() {
            decline(0, "unresolved_image_or_material");
            return Ok(None);
        }
        let Some(nomination) = program.readonly_storage_candidate() else {
            decline(1, "no_exclusive_readonly_window");
            return Ok(None);
        };
        let original = nomination.range();
        let candidate = (|| {
            let guest = original.diagnostic_guest_address()?;
            let end = guest.checked_add(original.size())?;
            let physical = original.address()..original.address().checked_add(original.size())?;
            let mut full = None;
            let mut projections = 0;
            self.pools.cpu_aliases(guest, end, |pool, lo, hi, cpu| {
                projections += 1;
                if lo == guest && hi == end {
                    full = Some((pool.clone(), cpu..cpu + original.size()));
                }
            });
            let (pool, range) = full.filter(|_| projections == 1)?;
            let alias = pool.cpu_slice(range.start, original.size()).ok()?;
            if alias.address() != original.address()
                || !plan.reads.iter().any(|(owner, read)| {
                    owner.serial == pool.serial
                        && read.start <= range.start
                        && read.end >= range.end
                })
                || plan
                    .writes
                    .iter()
                    .any(|write| overlap(&range, &write.range))
                || plan
                    .aliases
                    .iter()
                    .any(|point| point.has_word_selectors() || point.has_storage_alias(&physical))
                || !self.aliases.readonly_cpu_storage(physical.clone())
                || prefix.is_some_and(|prefix| !prefix.readonly_cpu_storage(physical))
                || pending.gaps(range.clone()).as_slice() != std::slice::from_ref(&range)
            {
                return None;
            }
            Some((pool, range))
        })();
        let Some((pool, range)) = candidate else {
            decline(2, "gpu_plane_or_alias");
            return Ok(None);
        };
        {
            let state = self.coherence.authority.lock()?;
            let pages = (range.start & !(PAGE_SIZE - 1))..range.end.next_multiple_of(PAGE_SIZE);
            if state.guards.overlaps(pages).next().is_some()
                || state.raw.overlaps(range.clone()).next().is_some()
            {
                decline(3, "guarded_source");
                return Ok(None);
            }
        }
        let source = match space.cpu_source_observe(range.clone(), observation) {
            Ok(Some(source)) => source,
            // The original capture must report any real first-fault in its
            // own check order. An optional preview cannot replace its error.
            Ok(None) | Err(_) => {
                decline(4, "no_exact_cpu_loan");
                return Ok(None);
            }
        };
        // Qualified CPU bytes at exactly the captured extent. Count what the
        // original resident stamp path would seed now, not declared reach.
        let mut resident_dirty = 0;
        if platform::frame_trace::event_enabled("nvn_dma_buf_payload_accepted") {
            self.coherence.sources.visit(
                Some(pending.sources()),
                pool.serial,
                range.clone(),
                |part, old| {
                    let bytes = part.end - part.start;
                    resident_dirty += match source.changes(part, old.map(Arc::as_ref)) {
                        memory::CpuSourceChanges::Unchanged => 0,
                        memory::CpuSourceChanges::Whole(_) => bytes,
                        memory::CpuSourceChanges::Partial { ranges, .. } => {
                            ranges.into_iter().map(|part| part.end - part.start).sum()
                        }
                    };
                    Ok(())
                },
            )?;
        }
        let (_, lifetime) = program.lifetime_key();
        let cache = &mut self.coherence.storage.entries;
        let mut old = cache
            .iter()
            .position(|entry| entry.pool == pool.serial && entry.range == range)
            .and_then(|at| cache.remove(at));
        let changes = source.changes(range.clone(), old.as_ref().map(|entry| &entry.stamp));
        let (mut entry, copied) = match changes {
            memory::CpuSourceChanges::Unchanged => (old.take().unwrap(), 0),
            memory::CpuSourceChanges::Whole(stamp)
            | memory::CpuSourceChanges::Partial { stamp, .. } => {
                // Preserve low address bits; the existing executable may
                // exploit alignment of a naturally aligned guest access.
                let offset = (original.address() & (PAGE_SIZE - 1)) as usize;
                let bytes = length(original.size())?;
                let capture = preparation.import_readonly_storage(offset + bytes, |out| {
                    source
                        .copy_to(GuestAddr::new(range.start), &mut out[offset..])
                        .map_err(|error| nvn::Error::Resource(format!("{error:?}")))
                });
                let Some(backing) = optional(capture)? else {
                    decline(5, "import");
                    return Ok(None);
                };
                let slice = backing
                    .slice(offset as u64, original.size())
                    .map_err(fault)?;
                if (slice.address() ^ original.address()) & (PAGE_SIZE - 1) != 0 {
                    decline(7, "import_alignment");
                    return Ok(None);
                }
                (
                    Entry {
                        pool: pool.serial,
                        range: range.clone(),
                        stamp,
                        slice,
                        variant: None,
                    },
                    bytes,
                )
            }
        };
        let variant = if let Some((owner, variant)) = &entry.variant
            && owner.ptr_eq(&lifetime)
        {
            variant.clone()
        } else {
            let variant =
                program.bind_captured_readonly_storage(device, nomination, entry.slice.clone());
            let Some(variant) = optional(variant)? else {
                decline(6, "binding");
                return Ok(None);
            };
            entry.variant = Some((lifetime, variant.clone()));
            variant
        };
        if cache.len() >= 32 {
            cache.pop_front();
        }
        let address = entry.slice.address();
        cache.push_back(entry);
        let source_id = program.input_read_provenance().0;
        platform::frame_trace::event(
            "nvn_dma_buf_payload_capture",
            format_args!(
                "source={source_id} op={} pool={} importer_bda={address:#x} bytes={} host_copied={copied} resident_dirty={resident_dirty}",
                nomination.operation(),
                pool.serial,
                original.size()
            ),
        );
        Ok(Some(Substitution {
            program: variant,
            pool: pool.serial,
            range,
            copied: copied as u64,
            resident_dirty,
        }))
    }
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

fn decline(kind: usize, cause: &'static str) {
    static DECLINED: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
    const EVENT: &str = "nvn_dma_buf_payload_decline";
    if platform::frame_trace::event_enabled(EVENT) {
        let seen = DECLINED[kind].fetch_add(1, Relaxed) + 1;
        if seen.is_power_of_two() {
            platform::frame_trace::event(EVENT, format_args!("reason={cause} cumulative={seen}"));
        }
    }
}

fn optional<T>(result: Result<T, nvn::Error>) -> Result<Option<T>, BootFault> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error @ nvn::Error::Vulkan(nvn::abi::Result::ERROR_DEVICE_LOST)) => Err(fault(error)),
        Err(error) => {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| eprintln!("nvn.dma_buf_guest_payload resident_fallback={error:?}"));
            Ok(None)
        }
    }
}
