//! Graphics stages can be observed even when no whole executable recipe exists.
use super::{cold_startup, startup::ShaderCaps, *};
mod sources {
    //! Retain checked source inputs across exact graphics-request variants.
    use shader::native::{GraphicsRequest, Source};
    use std::{
        collections::{HashMap, VecDeque},
        mem::size_of,
        path::PathBuf,
        sync::Arc,
    };

    type Key = [u8; 32];
    const MAX_SOURCES: usize = 1024;
    const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

    struct Entry {
        source: Source,
        bytes: usize,
        referenced: bool,
    }

    pub(super) struct Sources {
        // This owner never changes roots. Request records are validated separately
        // on every preparation, before their checked source identity reaches us.
        root: Arc<PathBuf>,
        entries: HashMap<Key, Entry>,
        clock: VecDeque<Key>,
        bytes: usize,
    }

    impl Sources {
        pub(super) fn new(root: Arc<PathBuf>) -> Self {
            Self {
                root,
                entries: HashMap::with_capacity(MAX_SOURCES),
                clock: VecDeque::with_capacity(MAX_SOURCES),
                bytes: 0,
            }
        }

        pub(super) fn load(&mut self, request: &GraphicsRequest) -> Result<Source, String> {
            let key = request.source_identity();
            let source = if let Some(entry) = self.entries.get_mut(&key) {
                entry.referenced = true;
                entry.source.fork_inputs()
            } else {
                // Authenticate the native link, original source file, declared
                // extents and complete paired-task identity before retaining it.
                let source = request.load_source(&self.root)?;
                let bytes = input_bytes(&source);
                if bytes <= MAX_INPUT_BYTES {
                    self.make_room(bytes);
                    self.entries.insert(
                        key,
                        Entry {
                            source: source.fork_inputs(),
                            bytes,
                            referenced: true,
                        },
                    );
                    self.clock.push_back(key);
                    self.bytes += bytes;
                }
                source
            };
            Ok(source)
        }

        fn make_room(&mut self, bytes: usize) {
            while self.entries.len() >= MAX_SOURCES || self.bytes + bytes > MAX_INPUT_BYTES {
                let key = self.clock.pop_front().expect("retained source clock");
                let entry = self.entries.get_mut(&key).expect("retained source entry");
                if std::mem::replace(&mut entry.referenced, false) {
                    self.clock.push_back(key);
                } else {
                    self.bytes -= self.entries.remove(&key).unwrap().bytes;
                }
            }
        }
    }

    fn input_bytes(source: &Source) -> usize {
        // Shared slices are charged in full for each source; recursive task cells
        // are private. Container capacities are separately bounded by MAX_SOURCES.
        size_of::<Source>()
            .saturating_add(4 * size_of::<usize>())
            .saturating_add(source.control().len())
            .saturating_add(source.code().len())
            .saturating_add(source.task().map_or(0, |task| input_bytes(task)))
    }
}
use std::{path::PathBuf, sync::atomic::AtomicBool};

pub(in crate::graphics) struct GraphicsStartupProduct {
    pub(super) source: [u8; 32],
    paired_task: bool,
    pub(in crate::graphics) spec: n::Specialization,
    pub(in crate::graphics) artifact: Arc<n::Artifact>,
}

impl GraphicsStartupProduct {
    pub(in crate::graphics) fn qualify(&self, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
        graphics::qualify(&self.artifact, caps)
    }

    /// Default-rate independent library. A Task and its paired Mesh compile
    /// together in the full pre-raster library, never as two solo stages.
    pub(in crate::graphics) fn prewarm_library(
        &self,
        compiler: &nvn::PipelineCompiler,
        workers: usize,
        cancel: &AtomicBool,
    ) -> Result<nvn::StageLibrary, BootFault> {
        use platform::memory::{DriverAdmission, DriverAdmissionRequest, DriverKind};
        if self.paired_task
            || self.artifact.interface.writes_shading_rate
            || !matches!(
                self.artifact.stage,
                n::Stage::Vertex | n::Stage::Fragment | n::Stage::Mesh
            )
        {
            return Ok(nvn::StageLibrary::Skipped);
        }
        let layout = stage_layout(self.artifact.stage, &self.spec);
        let schema = nvn::BindingLayout::graphics_schema(&layout, compiler.caps());
        let stage = device_stage(&self.artifact, compiler.caps());
        let mut request = DriverAdmissionRequest::for_pipeline(
            self.artifact.spirv.len(),
            DriverKind::Graphics,
            workers,
            true,
        );
        let mut permit = loop {
            match request.poll(cancel).map_err(fault)? {
                DriverAdmission::Granted(permit) => break permit,
                DriverAdmission::Waiting(wait) if wait.active != 0 || !wait.ordered => {
                    request.wait_for_change(cancel).map_err(fault)?;
                }
                DriverAdmission::Waiting(_) => return Ok(nvn::StageLibrary::Skipped),
            }
        };
        let result = compiler
            .prewarm_graphics_stage(&stage, self.artifact.fingerprint, &schema)
            .map_err(fault)?;
        permit.driver_completed();
        Ok(result)
    }
}

pub(in crate::graphics) struct GraphicsStartupWorker {
    compiler: n::Compiler,
    sources: sources::Sources,
    root: Arc<PathBuf>,
    caps: ShaderCaps,
    null_descriptor: bool,
    flights: Arc<artifact_flights::Flights>,
}

impl GraphicsStartupWorker {
    pub(in crate::graphics) fn prepare(
        &mut self,
        key: [u8; 32],
        cancel: &AtomicBool,
    ) -> Result<Option<GraphicsStartupProduct>, BootFault> {
        let request = n::GraphicsRequest::load(&self.root, key).map_err(fault)?;
        let source = self.sources.load(&request).map_err(fault)?;
        let stage = source.info().map_err(fault)?.stage;
        if stage == n::Stage::Compute {
            return Err(fault("compute source in retained graphics request"));
        }
        let spec = self.caps.specialize(&source, request.specialization)?;
        self.prepare_source(source, spec, Some(key), cancel)
    }

    /// Project a graphics declaration from the original archive and
    /// its authored attachment classes. This prepares only the canonical
    /// sampled domain, which the live descriptor owner still has to select.
    /// An empty attachment vector retains the shader's default Float exports,
    /// including its SPH alpha/discard behavior.
    pub(in crate::graphics) fn prepare_authored(
        &mut self,
        declaration: &shader::archive::SourceStage,
        task: Option<&shader::archive::SourceStage>,
        color_types: &[n::Scalar],
        cancel: &AtomicBool,
    ) -> Result<Option<GraphicsStartupProduct>, BootFault> {
        let stage = match declaration.stage {
            shader::Stage::Vertex if self.caps.canonical_vertex_inputs => n::Stage::Vertex,
            shader::Stage::Fragment => n::Stage::Fragment,
            shader::Stage::Mesh => n::Stage::Mesh,
            shader::Stage::Task => n::Stage::Task,
            _ => return Ok(None),
        };
        let mut source =
            n::Source::load_original(&self.root, &declaration.source).map_err(fault)?;
        let info = source.info().map_err(fault)?;
        if info.stage != stage {
            return Err(fault("authored graphics stage/source mismatch"));
        }
        match task {
            Some(task) if stage == n::Stage::Mesh && task.stage == shader::Stage::Task => {
                let task = n::Source::load_original(&self.root, &task.source).map_err(fault)?;
                source = source
                    .restore_original_task(Arc::new(task))
                    .map_err(fault)?;
            }
            Some(_) => return Err(fault("authored Task producer attached to the wrong stage")),
            None if source.task().is_some() => return Ok(None),
            None => {}
        }
        let analysis = source.analysis().map_err(fault)?;
        let sampled_limit = if self.null_descriptor {
            self.caps.sampled_limit
        } else {
            0
        };
        let mut spec = n::archive_shader_base(&analysis, sampled_limit).map_err(fault)?;
        if stage == n::Stage::Fragment {
            spec.fragment_outputs.extend_from_slice(color_types);
        }
        let spec = self.caps.specialize(&source, spec)?;
        if !spec.images.is_empty() && !spec.runtime_sampled_images {
            return Ok(None);
        }
        self.prepare_source(source, spec, None, cancel)
    }

    fn prepare_source(
        &mut self,
        source: n::Source,
        spec: n::Specialization,
        retained_key: Option<[u8; 32]>,
        cancel: &AtomicBool,
    ) -> Result<Option<GraphicsStartupProduct>, BootFault> {
        if spec
            .images
            .iter()
            .any(|image| image.shape == n::ImageShape::Buffer)
        {
            return Ok(None);
        }
        let demand = n::ExecutableRequest::new(Arc::new(source), spec).map_err(fault)?;
        let (flight, producer) = self.flights.claim(&demand);
        let artifact = if let Some(producer) = producer {
            let product = cold_startup::requested_product(
                &mut self.compiler,
                &self.root,
                |compiler| {
                    let key = if let Some(key) = retained_key {
                        key
                    } else {
                        compiler.remember(demand.source()).map_err(fault)?;
                        n::GraphicsDeclaration::new(
                            demand.source().identity(),
                            demand.specialization(),
                        )
                        .publish(&self.root)
                        .map_err(fault)?
                    };
                    Ok(cold_startup::Request::Graphics(key))
                },
                self.caps,
                &demand,
                cancel,
            );
            match product {
                Ok((_, built)) => {
                    let artifact = built.artifact.clone();
                    producer.publish(Ok(built));
                    artifact
                }
                Err(error) => {
                    producer.publish(Err(error.clone()));
                    return Err(error);
                }
            }
        } else {
            flight.wait()?.artifact
        };
        Ok(Some(GraphicsStartupProduct {
            source: demand.source().identity(),
            paired_task: demand.source().task().is_some(),
            spec: demand.specialization().clone(),
            artifact,
        }))
    }
}

impl State {
    pub(in crate::graphics) fn fork_graphics_startup(
        &self,
        root: &Path,
        caps: &nvn::GpuCaps,
    ) -> GraphicsStartupWorker {
        let root = Arc::new(root.to_path_buf());
        let compilation = self.compilation.lock().unwrap();
        GraphicsStartupWorker {
            compiler: compilation.compiler.fork_worker(),
            sources: sources::Sources::new(Arc::clone(&root)),
            root,
            caps: caps.into(),
            null_descriptor: caps.null_descriptor,
            flights: compilation.flights.clone(),
        }
    }

    /// Only products already qualified for this device reach publication.
    pub(in crate::graphics) fn publish_graphics_startup(
        &mut self,
        result: Option<GraphicsStartupProduct>,
    ) -> Option<(Arc<n::Artifact>, nvn::DescriptorLayout)> {
        let prepared = result?;
        let layout = stage_layout(prepared.artifact.stage, &prepared.spec);
        self.compilation.get_mut().unwrap().install_startup(
            prepared.source,
            prepared.spec,
            Arc::clone(&prepared.artifact),
        );
        Some((prepared.artifact, layout))
    }
}
