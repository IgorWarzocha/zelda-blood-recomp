//! Renderer/device startup, separate from live resource operations.
use super::*;
use ash::vk::Handle;

impl GameRenderer {
    /// Creates only a device. Presentation must consume the host's existing
    /// SDL window, not launch another event loop or draw an invented frame.
    pub fn open() -> Result<Self, Error> {
        Self::open_with_surface(&[], |_| 0)
    }

    /// The host retains its SDL window until this renderer is dropped. The
    /// callback creates the surface for this instance, including a replacement
    /// after `VK_ERROR_SURFACE_LOST_KHR`. It may run again from the replay
    /// thread; SDL surface creation itself still belongs on the video thread.
    pub fn open_with_surface(
        required_extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
    ) -> Result<Self, Error> {
        Self::open_with_surface_cache(required_extensions, create_surface, None)
    }

    /// Persist driver pipeline compilation data under the caller's profile.
    /// This does not recreate pipelines or prewarm unseen graphics state.
    pub fn open_with_surface_cache(
        required_extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        cache_directory: Option<&std::path::Path>,
    ) -> Result<Self, Error> {
        Self::open_cached(required_extensions, create_surface, cache_directory, true)
    }

    /// The retained NVN device records guest work outside this renderer.
    /// Its image copy and WSI commands cannot bracket a guest GPU frame.
    pub fn open_retained_presenter(
        required_extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        cache_directory: &std::path::Path,
    ) -> Result<Self, Error> {
        Self::open_cached(
            required_extensions,
            create_surface,
            Some(cache_directory),
            false,
        )
    }

    fn open_cached(
        required_extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        cache_directory: Option<&std::path::Path>,
        legacy_frame_timing: bool,
    ) -> Result<Self, Error> {
        let loaded = Loaded::open_extensions(required_extensions)?;
        let surface_factory: Box<dyn Fn(u64) -> u64 + Send> = Box::new(create_surface);
        let surface =
            vk::SurfaceKHR::from_raw(surface_factory(loaded.instance().handle().as_raw()));
        if surface == vk::SurfaceKHR::null() && !required_extensions.is_empty() {
            loaded.destroy();
            return Err(Error::Surface);
        }
        let adapter = match adapter::select(&loaded, surface) {
            Ok(adapter) => adapter,
            Err(error) => {
                loaded.destroy_surface(surface);
                loaded.destroy();
                return Err(error);
            }
        };
        let operation_profile = match operation_profile::Profile::open(&loaded, &adapter) {
            Ok(profile) => profile,
            Err(error) => {
                loaded.destroy_surface(surface);
                loaded.destroy();
                return Err(error);
            }
        };
        let logical = match Logical::open(&loaded, &adapter, cache_directory) {
            Ok(logical) => logical,
            Err(error) => {
                loaded.destroy_surface(surface);
                loaded.destroy();
                return Err(error);
            }
        };
        let timeline = match Timeline::create(&logical.device) {
            Ok(timeline) => timeline,
            Err(error) => {
                logical.destroy();
                loaded.destroy_surface(surface);
                loaded.destroy();
                return Err(error);
            }
        };
        let frame_timing = if legacy_frame_timing {
            frame_timing::Timer::open(&loaded, &adapter)
        } else {
            frame_timing::Timer::host_only()
        };
        let loaded = Arc::new(loaded);
        let logical = Arc::new(logical);
        let timeline = Arc::new(timeline);
        let lifetime = Arc::new(submission::DeviceLifetime::new(
            loaded.clone(),
            logical.clone(),
            timeline.clone(),
            surface,
        ));
        Ok(Self {
            loaded,
            adapter,
            command_pool: logical.pool,
            queue: logical.queue,
            logical,
            timeline,
            memory_budget: Default::default(),
            lifetime,
            buffers: HashMap::new(),
            cached_copy_sources: HashMap::new(),
            buffer_publications: HashMap::new(),
            programs: HashMap::new(),
            graphics: graphics::Graphics::default(),
            surface,
            surface_factory,
            surface_lost: false,
            next_surface_attempt: None,
            surface_loss_logs: 0,
            counters: Default::default(),
            counter_actions: Vec::new(),
            operation_profile,
            frame_timing,
            preparation_workers: 12,
            submissions: Default::default(),
            dependencies: Default::default(),
            scene: None,
            host_presenter: None,
            external_dependency: None,
        })
    }
}
