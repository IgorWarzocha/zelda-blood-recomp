//! Graphics stages can be observed even when no whole executable recipe exists.
use super::{
    cold_startup,
    startup::{RETAINED_GRAPHICS, ShaderCaps, WORKERS, hex},
    *,
};
use nvn::Device;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

struct Prepared {
    source: [u8; 32],
    spec: n::Specialization,
    artifact: Arc<n::Artifact>,
    hit: bool,
}

fn prepare(
    compiler: &mut n::Compiler,
    root: &Path,
    key: [u8; 32],
    caps: ShaderCaps,
    cancel: &AtomicBool,
) -> Result<Option<Prepared>, BootFault> {
    let request = n::GraphicsRequest::load(root, key).map_err(fault)?;
    let source = request.load_source(root).map_err(fault)?;
    let stage = source.info().map_err(fault)?.stage;
    if stage == n::Stage::Compute {
        return Err(fault("compute source in retained graphics request"));
    }
    let spec = caps.specialize(stage, request.specialization);
    if spec
        .images
        .iter()
        .any(|image| image.shape == n::ImageShape::Buffer)
    {
        return Ok(None);
    }
    let (hit, artifact) = cold_startup::product(
        compiler,
        root,
        cold_startup::Request::Graphics(key),
        caps,
        &source,
        &spec,
        cancel,
    )?;
    Ok(Some(Prepared {
        source: source.identity(),
        spec,
        artifact,
        hit,
    }))
}

impl State {
    pub(in crate::graphics) fn prepare_graphics_stage(
        &mut self,
        root: &Path,
        request: [u8; 32],
        caps: &nvn::GpuCaps,
    ) -> Result<Option<Arc<n::Artifact>>, BootFault> {
        let result = prepare(
            &mut self.compilation.compiler,
            root,
            request,
            caps.into(),
            &AtomicBool::new(false),
        )?;
        self.compilation.startup_graphics_checked.insert(request);
        let Some(prepared) = result else {
            return Ok(None);
        };
        graphics::qualify(&prepared.artifact, caps)?;
        self.compilation.install_startup(
            prepared.source,
            prepared.spec,
            Arc::clone(&prepared.artifact),
        );
        Ok(Some(prepared.artifact))
    }

    pub(in crate::graphics) fn prepare_graphics_inventory(
        &mut self,
        device: &mut Device,
        root: &Path,
        mut progress: impl FnMut(&mut Device, usize, usize) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        let started = Instant::now();
        let keys = n::GraphicsRequest::inventory(root).map_err(fault)?;
        let observed = keys.len();
        let checked = std::mem::take(&mut self.compilation.startup_graphics_checked);
        let keys: Vec<_> = keys
            .into_iter()
            .filter(|key| !checked.contains(key))
            .collect();
        let total = keys.len();
        let caps = ShaderCaps::from(device.caps());
        let cancel = AtomicBool::new(false);
        let (mut cached, mut compiled, mut unsupported, mut failed) = (0, 0, 0, 0);
        progress(device, 0, total)?;
        std::thread::scope(|scope| -> Result<(), BootFault> {
            let (out, results) = std::sync::mpsc::sync_channel(WORKERS);
            let _cancel = cold_startup::CancelOnDrop(&cancel);
            for worker in 0..WORKERS.min(total) {
                let out = out.clone();
                let mut compiler = self.compilation.compiler.fork_worker();
                let keys = &keys;
                let cancel = &cancel;
                scope.spawn(move || {
                    for &key in keys.iter().skip(worker).step_by(WORKERS) {
                        if cancel.load(Ordering::Acquire) {
                            break;
                        }
                        if out
                            .send((key, prepare(&mut compiler, root, key, caps, cancel)))
                            .is_err()
                        {
                            break;
                        }
                    }
                });
            }
            drop(out);
            let mut done = 0;
            while done < total {
                match results.recv_timeout(Duration::from_millis(75)) {
                    Ok((key, result)) => {
                        done += 1;
                        match result.and_then(|product| {
                            if let Some(product) = &product {
                                graphics::qualify(&product.artifact, device.caps())?;
                            }
                            Ok(product)
                        }) {
                            Ok(Some(prepared)) => {
                                cached += usize::from(prepared.hit);
                                compiled += usize::from(!prepared.hit);
                                // A stage-only observation cannot evict a stage
                                // known to be used by a whole graphics recipe.
                                if self.compilation.startup_graphics.len() < RETAINED_GRAPHICS {
                                    self.compilation.install_startup(
                                        prepared.source,
                                        prepared.spec,
                                        prepared.artifact,
                                    );
                                }
                            }
                            Ok(None) => unsupported += 1,
                            Err(error) => {
                                failed += 1;
                                if failed == 1 {
                                    eprintln!(
                                        "native.startup graphics stage declined key={}: {error}",
                                        hex(key)
                                    );
                                }
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(fault(
                            "native startup graphics workers stopped before finishing",
                        ));
                    }
                }
                progress(device, done, total)?;
            }
            Ok(())
        })?;
        eprintln!(
            "native.startup graphics stages observed={observed} evaluated_by_recipes={} cache_hits={cached} compiled={compiled} unsupported={unsupported} failed={failed} elapsed_ms={}",
            observed - total,
            started.elapsed().as_millis()
        );
        Ok(())
    }
}
