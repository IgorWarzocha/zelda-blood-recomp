use super::*;

impl Resources {
    /// An actual CPU consumer selects its visibility work. Raw acquisition and
    /// the host release are ordered together, with no speculative writer suffix.
    #[track_caller]
    pub(in crate::graphics) fn prepare_host_read(
        &mut self,
        device: &mut nvn::Device,
        spans: &[nvn::PhysicalSlice],
    ) -> Result<nvn::Submission, BootFault> {
        let caller = std::panic::Location::caller();
        let (receipt, lent) = self.with_texel_read(device, spans, None, |device, prefix| {
            let (receipt, lent) = device.release_host_raw_after(prefix, spans).map_err(fault)?;
            if let [span] = spans
                && span.size() == 16
                && platform::frame_trace::selected_guest_capture_active()
            {
                let allocation = device.watch_raw_host_observer(span);
                platform::frame_trace::event(
                    "nvn_raw_observer_probe",
                    format_args!(
                        "release={} allocation={allocation} physical={} bytes=16 alias_programs={} lent={lent} caller={caller}",
                        receipt.value(), span.address(), prefix.len(),
                    ),
                );
            }
            Ok((receipt, lent))
        })?;
        self.aliases.record_observed_host_raw(spans, &receipt);
        let event = if lent {
            "nvn_cpu_host_release_lent"
        } else {
            "nvn_cpu_host_release"
        };
        if platform::frame_trace::event_enabled(event) {
            platform::frame_trace::event(
                event,
                format_args!(
                    "batch={} ranges={} bytes={}",
                    receipt.value(),
                    spans.len(),
                    spans.iter().map(nvn::PhysicalSlice::size).sum::<u64>()
                ),
            );
        }
        Ok(receipt)
    }

    /// Only an actual SDK CPU read asks for a standalone copy before readback.
    pub fn prepare_texel_read(
        &mut self,
        device: &mut nvn::Device,
        raw: &[nvn::PhysicalSlice],
        image: Option<(&nvn::Surface, &[nvn::TextureRegion])>,
    ) -> Result<(), BootFault> {
        self.with_texel_read(device, raw, image, |device, prefix| {
            if !prefix.is_empty() {
                device.submit(prefix).map_err(fault)?;
            }
            Ok(())
        })
    }

    pub(in crate::graphics::guest_memory) fn with_texel_read<T>(
        &mut self,
        device: &mut nvn::Device,
        raw: &[nvn::PhysicalSlice],
        image: Option<(&nvn::Surface, &[nvn::TextureRegion])>,
        read: impl FnOnce(&mut nvn::Device, &[nvn::Program]) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        self.import_guarded_images(device, image.iter().map(|(s, _)| *s))?;
        let raw = raw.iter().map(|s| nvn::PhysicalAccess {
            address: s.address(),
            size: s.size(),
            read: true,
            write: false,
            overwrite: false,
        });
        let mut images = Vec::new();
        if let Some((surface, regions)) = image {
            let mut entries = self.images.0.lock().map_err(fault)?;
            for &region in regions {
                entries.collect_use(
                    &self.pools,
                    &nvn::TextureAccess {
                        surface: surface.clone(),
                        region,
                        read: true,
                        write: false,
                        overwrite: false,
                    },
                    &mut images,
                )?;
            }
        }
        let images = rows::Effect::new(images);
        let mut state = CutState {
            replicas: std::mem::take(&mut self.aliases.replicas),
            ..CutState::default()
        };
        let mut cut = Cut::new(&self.aliases, &mut state);
        let mut bridges = Vec::new();
        cut.operation::<false>(
            raw,
            std::iter::empty(),
            std::iter::once(rows::Group::new(&images)),
            false,
            None,
            &mut [0; 4],
        )?
        .append(0, &mut bridges)?;
        if bridges.is_empty() {
            let (_, replicas) = state.finish();
            self.aliases.replicas = replicas;
            return read(device, &[]);
        }
        let work = device
            .compile(|r| {
                for transfer in &bridges {
                    if let Some(replica) = &transfer.replica {
                        r.replicate_image(replica)?;
                        continue;
                    }
                    let geometry = &transfer.image.geometry;
                    let shape = geometry.region.as_ref().unwrap();
                    let surface = &transfer.image.surface;
                    let mask = Some(transfer.mask.as_slice());
                    if transfer.to_raw {
                        r.retile(surface, &geometry.backing, shape, mask)?;
                    } else {
                        r.detile(&geometry.backing, surface, shape, mask)?;
                    }
                }
                Ok(())
            })
            .map_err(fault)?;
        let (pending, replicas) = state.finish();
        self.aliases.revoke_writers(&pending);
        let accepted = read(device, &[work])?;
        self.aliases.accept(pending, None);
        self.aliases.replicas = replicas;
        Ok(accepted)
    }
}

impl Aliases {
    /// No bridge or CPU seed may have changed any of these exact raw fragments.
    /// The caller still needs current guarded writer receipts for their bytes.
    pub(in crate::graphics::guest_memory) fn observes_only_raw(
        &self,
        spans: &[nvn::PhysicalSlice],
    ) -> bool {
        spans.iter().all(|span| {
            let range = span.address()..span.address() + span.size();
            self.current
                .overlaps(range.clone())
                .next()
                .is_some_and(|(part, owner)| part == range && matches!(owner, OwnerPlane::Raw))
        })
    }

    pub(in crate::graphics::guest_memory) fn record_observed_host_raw(
        &mut self,
        spans: &[nvn::PhysicalSlice],
        receipt: &nvn::Submission,
    ) -> HostVisible {
        let mut ranges = spans
            .iter()
            .map(|span| span.address()..span.address() + span.size())
            .collect();
        writes::coalesce(&mut ranges);
        let release = HostVisible::new(receipt.clone());
        self.host_visible
            .lock()
            .ranges
            .set_disjoint(&ranges, release.clone());
        release
    }
}

impl Aliases {
    pub(in crate::graphics::guest_memory) fn event_producer(
        &self,
        address: u64,
    ) -> Option<(u32, nvn::Submission)> {
        self.words.event_producer(address)
    }

    pub(in crate::graphics::guest_memory) fn event_observation(
        &self,
        address: u64,
    ) -> Option<(Option<u32>, nvn::Submission)> {
        self.words.event_observation(address)
    }

    pub(in crate::graphics::guest_memory) fn host_observation_parts(
        &self,
        range: Range<u64>,
    ) -> Vec<(Range<u64>, HostVisible)> {
        self.host_visible
            .lock()
            .ranges
            .overlaps(range)
            .map(|(part, visible)| (part, visible.clone()))
            .collect()
    }
}
