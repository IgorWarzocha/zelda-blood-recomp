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
    pub(in crate::graphics) spec: n::Specialization,
    pub(in crate::graphics) artifact: Arc<n::Artifact>,
}

impl GraphicsStartupProduct {
    pub(in crate::graphics) fn qualify(&self, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
        graphics::qualify(&self.artifact, caps)
    }
}

pub(in crate::graphics) struct GraphicsStartupWorker {
    compiler: n::Compiler,
    sources: sources::Sources,
    root: Arc<PathBuf>,
    caps: ShaderCaps,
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
                cold_startup::Request::Graphics(key),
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
