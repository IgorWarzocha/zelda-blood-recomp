//! Renderer/device startup, separate from live resource operations.
use super::*;
use crate::Error;
use ash::vk::Handle;

impl GameRenderer {
    /// Creates only a device without a window surface.
    pub fn open() -> Result<Self, Error> {
        Self::open_cached(&[], |_| 0, None)
    }

    /// The retained NVN device records guest work outside this renderer.
    /// Its image copy and WSI commands cannot bracket a guest GPU frame.
    pub fn open_retained_presenter(
        required_extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        cache_directory: &std::path::Path,
    ) -> Result<Self, Error> {
        Self::open_cached(required_extensions, create_surface, Some(cache_directory))
    }

    fn open_cached(
        required_extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        cache_directory: Option<&std::path::Path>,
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
            graphics: graphics::Graphics::default(),
            surface,
            surface_factory,
            surface_lost: false,
            next_surface_attempt: None,
            surface_loss_logs: 0,
            submissions: Default::default(),
            dependencies: Default::default(),
            host_presenter: None,
            external_dependency: None,
        })
    }
}
