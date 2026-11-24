//! Failure-time residency census. Keys never leave the process. Identical
//! backing and layout are candidates for sharing, not proof of equal contents.
use super::*;
use std::collections::HashSet;

#[derive(Default, Debug)]
struct Total {
    count: u64,
    bytes: u64,
}
impl Total {
    fn add(&mut self, bytes: u64) {
        self.count += 1;
        self.bytes += bytes;
    }
}

impl Resources {
    pub(in crate::graphics) fn report_live_images(&self) {
        if std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").as_deref() != Some("1".as_ref()) {
            return;
        }
        let census = || -> Result<(), BootFault> {
            let sdk = self.textures.residency()?;
            let entries = self.images.0.lock().map_err(fault)?;
            let mut keys = HashSet::new();
            let mut all = Total::default();
            let mut without_object = Total::default();
            let mut non_affine = Total::default();
            let mut repeated = Total::default();
            let mut formats = BTreeMap::<u32, (Total, u64, Total)>::new();
            for (&id, o) in &entries.owners {
                if o.life.strong_count() == 0 {
                    continue;
                }
                let bytes = o.allocation_bytes;
                all.add(bytes);
                if !sdk.surfaces.contains(&id) {
                    without_object.add(bytes);
                }
                let (total, packed, cpu) = formats.entry(o.desc.format).or_default();
                total.add(bytes);
                *packed += o.layout.size;
                if o.pool.source.is_some() {
                    cpu.add(bytes);
                }
                if !o.pool.is_live() {
                    non_affine.add(bytes);
                    continue;
                }
                let Some(span) = self
                    .pools
                    .contiguous_storage(&o.pool, o.storage, o.layout.size)
                else {
                    non_affine.add(bytes);
                    continue;
                };
                if !keys.insert((span.pool.serial, span.offset, span.bytes, o.desc)) {
                    repeated.add(bytes);
                }
            }
            let mut formats: Vec<_> = formats.into_iter().collect();
            formats.sort_unstable_by_key(|(_, (n, _, _))| std::cmp::Reverse(n.bytes));
            eprintln!(
                "nvn.image_census live={all:?} absent_sdk_object={without_object:?} no_current_affine_backing={non_affine:?} repeated_backing_layout={repeated:?}"
            );
            eprintln!(
                "nvn.image_census retained_sdk_cpu_seeds={} retained_sdk_packed_bytes={} retained_sdk_sampled_histories={} retained_sdk_sampled_history_bytes={}",
                sdk.packed_seeds,
                sdk.packed_cpu_bytes,
                sdk.sampled_histories,
                sdk.sampled_history_bytes
            );
            for (format, (total, guest_bytes, cpu)) in formats.into_iter().take(12) {
                eprintln!(
                    "nvn.image_format format={format:#x} images={} native_bytes={} guest_layout_bytes={guest_bytes} cpu_backed_images={} cpu_backed_bytes={}",
                    total.count, total.bytes, cpu.count, cpu.bytes,
                );
            }
            Ok(())
        };
        if let Err(e) = census() {
            eprintln!("nvn.image_census unavailable: {e:?}");
        }
    }
}
