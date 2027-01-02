#[cfg(not(target_family = "wasm"))]
use crate::{WgpuRenderer, WgpuSurfaceConfig};
#[cfg(not(target_family = "wasm"))]
use anyhow::Context as _;
#[cfg(not(target_family = "wasm"))]
use gpui_util::ResultExt;
use parking_lot::Mutex;
#[cfg(not(target_family = "wasm"))]
use raw_window_handle::{HasDisplayHandle as _, HasWindowHandle as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wgpu::TextureFormat;

#[derive(Clone)]
pub struct WgpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: Arc<wgpu::Device>,
    pub queue: Arc<wgpu::Queue>,
    backend: WgpuBackend,
    dual_source_blending: bool,
    color_texture_format: wgpu::TextureFormat,
    errors: Arc<DeviceErrorState>,
    presentation: WgpuPresentation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WgpuPresentation {
    Surface,
    SharedMemory,
}

static PRESENTATION_PROBES_RUNNING: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

pub struct PresentationProbeScope(());

impl PresentationProbeScope {
    pub fn enter() -> Self {
        PRESENTATION_PROBES_RUNNING.fetch_add(1, Ordering::SeqCst);
        Self(())
    }

    pub fn running() -> bool {
        PRESENTATION_PROBES_RUNNING.load(Ordering::SeqCst) > 0
    }
}

impl Drop for PresentationProbeScope {
    fn drop(&mut self) {
        PRESENTATION_PROBES_RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Errors reported by wgpu's device-wide callbacks.
///
/// A device has exactly one lost callback and one uncaptured-error callback, so this
/// state is installed once per device and shared by every renderer using it. Renderers
/// keep their own handle so they can keep observing a loss after the context that
/// produced it has been dropped for recovery.
#[derive(Default)]
pub struct DeviceErrorState {
    lost: AtomicBool,
    last_error: Mutex<(u64, Option<String>)>,
}

impl DeviceErrorState {
    fn install(device: &wgpu::Device) -> Arc<Self> {
        let errors = Arc::new(Self::default());
        device.set_device_lost_callback({
            let errors = Arc::clone(&errors);
            move |reason, message| {
                log::error!("wgpu device lost: reason={reason:?}, message={message}");
                if reason != wgpu::DeviceLostReason::Destroyed {
                    errors.lost.store(true, Ordering::Relaxed);
                }
            }
        });
        device.on_uncaptured_error(Arc::new({
            let errors = Arc::clone(&errors);
            move |error| errors.record(error.to_string())
        }));
        errors
    }

    /// Returns true if the GPU device was lost (e.g., due to driver crash, suspend/resume).
    pub fn device_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }

    fn record(&self, error: String) {
        let mut last_error = self.last_error.lock();
        last_error.0 = last_error.0.wrapping_add(1);
        last_error.1 = Some(error);
    }

    /// Returns the latest error once per observer, without consuming shared state.
    /// Start each observer at zero, including after switching devices, so errors
    /// raised during construction are observed. Multiple errors between observations
    /// coalesce into the latest error; this is not an error queue.
    pub fn observe_error(&self, generation: &mut u64) -> Option<String> {
        let last_error = self.last_error.lock();
        if *generation == last_error.0 {
            return None;
        }
        *generation = last_error.0;
        last_error.1.clone()
    }

    /// The generation an observer should start from to see only errors raised after
    /// this call, for a renderer joining a device other renderers already used.
    pub fn current_generation(&self) -> u64 {
        self.last_error.lock().0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WgpuBackend {
    BrowserWebGpu,
    Gl,
    Native(wgpu::Backend),
}

#[cfg(target_family = "wasm")]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WebBackendPreference {
    #[default]
    Auto,
    WebGpu,
    WebGl,
}

#[cfg(target_family = "wasm")]
pub struct PreparedWebGraphics {
    pub context: WgpuContext,
    pub surface: wgpu::Surface<'static>,
}

/// wgpu-core refuses to create a surface when neither the instance nor the surface
/// target carries a display handle, and `SurfaceTarget::Canvas` always passes `None`.
/// The WebGL2 backend never reads the handle (WebGPU bypasses wgpu-core entirely), so
/// a unit web display handle on the instance satisfies the check.
#[cfg(target_family = "wasm")]
#[derive(Debug)]
struct WebDisplaySource;

#[cfg(target_family = "wasm")]
impl raw_window_handle::HasDisplayHandle for WebDisplaySource {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Ok(raw_window_handle::DisplayHandle::web())
    }
}

#[derive(Clone, Copy)]
pub struct CompositorGpuHint {
    pub vendor_id: u32,
    pub device_id: u32,
}

#[cfg(not(target_family = "wasm"))]
pub trait PresentationProbeWindow:
    raw_window_handle::HasWindowHandle + raw_window_handle::HasDisplayHandle
{
    fn connection_survived(&mut self) -> bool;
}

#[cfg(not(target_family = "wasm"))]
pub type PresentationProbe =
    std::rc::Rc<dyn Fn() -> anyhow::Result<Box<dyn PresentationProbeWindow>>>;

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, PartialEq, Eq)]
struct PresentationVerdictKey {
    vendor: u32,
    device: u32,
    backend: wgpu::Backend,
    name: String,
    driver: String,
    compositor: Option<(u32, u32)>,
}

#[cfg(not(target_family = "wasm"))]
#[derive(Debug)]
struct ProbeDisplay(raw_window_handle::RawDisplayHandle);

#[cfg(not(target_family = "wasm"))]
unsafe impl Send for ProbeDisplay {}

#[cfg(not(target_family = "wasm"))]
unsafe impl Sync for ProbeDisplay {}

#[cfg(not(target_family = "wasm"))]
impl raw_window_handle::HasDisplayHandle for ProbeDisplay {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(self.0) })
    }
}

#[cfg(not(target_family = "wasm"))]
static PRESENTATION_VERDICTS: Mutex<Vec<(PresentationVerdictKey, bool)>> = Mutex::new(Vec::new());

impl WgpuContext {
    #[cfg(not(target_family = "wasm"))]
    pub fn new(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        config: &WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
    ) -> anyhow::Result<Self> {
        Self::new_with_options(instance, surface, config, compositor_gpu, false)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn new_rejecting_software(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        config: &WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
    ) -> anyhow::Result<Self> {
        Self::new_with_options(instance, surface, config, compositor_gpu, true)
    }

    #[cfg(not(target_family = "wasm"))]
    fn new_with_options(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        config: &WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        reject_software: bool,
    ) -> anyhow::Result<Self> {
        Self::new_with_options_and_probe(
            instance,
            surface,
            config,
            compositor_gpu,
            reject_software,
            None,
        )
    }

    #[cfg(not(target_family = "wasm"))]
    fn new_with_options_and_probe(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        config: &WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        reject_software: bool,
        probe: Option<&PresentationProbe>,
    ) -> anyhow::Result<Self> {
        let device_id_filter = Self::device_id_filter();

        // Select an adapter by actually testing surface configuration with the real device.
        // This is the only reliable way to determine compatibility on hybrid GPU systems.
        let (adapter, device, queue, dual_source_blending, color_texture_format, presentation) =
            gpui::block_on(Self::select_adapter_and_device(
                &instance,
                device_id_filter,
                surface,
                config,
                compositor_gpu.as_ref(),
                reject_software,
                probe,
            ))?;

        let mut context = Self::from_native_adapter_and_device(
            instance,
            adapter,
            device,
            queue,
            dual_source_blending,
            color_texture_format,
        );
        context.presentation = presentation;
        Ok(context)
    }

    #[cfg(all(not(target_family = "wasm"), any(test, feature = "headless-renderer")))]
    pub(crate) fn new_headless() -> anyhow::Result<(Self, wgpu::TextureFormat)> {
        // Creating a device takes tens of milliseconds, and benchmarks create a headless
        // renderer for every window they open, so the process shares one device until it
        // is lost. A static rather than a thread-local: the cached device is never dropped,
        // because wgpu's queue reads its own thread-locals on drop and would panic if
        // dropped while a thread's thread-locals are being destroyed.
        static HEADLESS: Mutex<Option<(WgpuContext, wgpu::TextureFormat)>> = Mutex::new(None);
        let mut headless = HEADLESS.lock();
        if let Some((context, format)) = headless.as_ref()
            && !context.device_lost()
        {
            return Ok((context.clone(), *format));
        }
        let created = Self::create_headless()?;
        *headless = Some(created.clone());
        Ok(created)
    }

    #[cfg(all(not(target_family = "wasm"), any(test, feature = "headless-renderer")))]
    fn create_headless() -> anyhow::Result<(Self, wgpu::TextureFormat)> {
        let instance = Self::instance(None);
        let device_id_filter = Self::device_id_filter();
        let (adapter, device, queue, dual_source_blending, color_texture_format, target_format) =
            gpui::block_on(async {
                let mut adapters = instance.enumerate_adapters(wgpu::Backends::all()).await;
                Self::sort_adapters(&mut adapters, device_id_filter, None);

                for adapter in adapters {
                    let adapter_info = adapter.get_info();
                    let Some(target_format) = Self::headless_target_format(&adapter) else {
                        log::warn!(
                            "Adapter {:?} has no supported headless render target format",
                            adapter_info.name
                        );
                        continue;
                    };

                    match Self::create_device(&adapter).await {
                        Ok((device, queue, dual_source_blending, color_texture_format)) => {
                            #[cfg(feature = "bench-support")]
                            if adapter_info.device_type == wgpu::DeviceType::Cpu {
                                log::error!(
                                    "Headless renderer selected software adapter {:?}; \
                                     benchmark results measure CPU software rendering, not hardware GPU rendering",
                                    adapter_info.name
                                );
                            }
                            return Ok((
                                adapter,
                                device,
                                queue,
                                dual_source_blending,
                                color_texture_format,
                                target_format,
                            ));
                        }
                        Err(error) => {
                            log::warn!(
                                "Failed to create a headless device for adapter {:?}: {error:#}",
                                adapter_info.name
                            );
                        }
                    }
                }

                anyhow::bail!("No usable headless GPU adapter found")
            })?;

        Ok((
            Self::from_native_adapter_and_device(
                instance,
                adapter,
                device,
                queue,
                dual_source_blending,
                color_texture_format,
            ),
            target_format,
        ))
    }

    #[cfg(all(not(target_family = "wasm"), any(test, feature = "headless-renderer")))]
    /// Both candidates are 8-bit RGBA-ordered or BGRA-ordered formats: headless readback
    /// copies rows as 4 bytes per pixel and only swizzles, so no other formats may be added
    /// here without updating it.
    fn headless_target_format(adapter: &wgpu::Adapter) -> Option<wgpu::TextureFormat> {
        let required_usages =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
        ]
        .into_iter()
        .find(|format| {
            adapter
                .get_texture_format_features(*format)
                .allowed_usages
                .contains(required_usages)
        })
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn from_native_adapter_and_device(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        dual_source_blending: bool,
        color_texture_format: TextureFormat,
    ) -> Self {
        let errors = DeviceErrorState::install(&device);

        log::info!(
            "Selected GPU adapter: {:?} ({:?})",
            adapter.get_info().name,
            adapter.get_info().backend
        );
        let backend = WgpuBackend::Native(adapter.get_info().backend);

        Self {
            instance,
            adapter,
            device: Arc::new(device),
            queue: Arc::new(queue),
            backend,
            dual_source_blending,
            color_texture_format,
            errors,
            presentation: WgpuPresentation::Surface,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn device_id_filter() -> Option<u32> {
        match std::env::var("GPUI_DEVICE_ID") {
            Ok(value) => parse_pci_id(&value)
                .context("Failed to parse device ID from `GPUI_DEVICE_ID` environment variable")
                .log_err(),
            Err(std::env::VarError::NotPresent) => None,
            error => {
                error
                    .context("Failed to read value of `GPUI_DEVICE_ID` environment variable")
                    .log_err();
                None
            }
        }
    }

    pub fn supports_transient_attachments(&self) -> bool {
        #[cfg(target_family = "wasm")]
        if self.backend == WgpuBackend::BrowserWebGpu {
            // wgpu passes usage bits straight to the browser without knowing
            // whether it recognizes this one.
            return js_sys::Reflect::get(&js_sys::global(), &"GPUTextureUsage".into())
                .and_then(|usage| js_sys::Reflect::has(&usage, &"TRANSIENT_ATTACHMENT".into()))
                .unwrap_or(false);
        }
        true
    }

    #[cfg(target_family = "wasm")]
    pub async fn new_web(
        canvas: &web_sys::HtmlCanvasElement,
        preference: WebBackendPreference,
    ) -> anyhow::Result<PreparedWebGraphics> {
        Self::new_web_with_backend(canvas, preference).await
    }

    #[cfg(target_family = "wasm")]
    #[allow(clippy::arc_with_non_send_sync)]
    async fn new_web_with_backend(
        canvas: &web_sys::HtmlCanvasElement,
        preference: WebBackendPreference,
    ) -> anyhow::Result<PreparedWebGraphics> {
        let backends = match preference {
            WebBackendPreference::Auto => wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
            WebBackendPreference::WebGpu => wgpu::Backends::BROWSER_WEBGPU,
            WebBackendPreference::WebGl => wgpu::Backends::GL,
        };
        let descriptor = wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: Some(Box::new(WebDisplaySource)),
        };
        let instance = if preference == WebBackendPreference::Auto {
            wgpu::util::new_instance_with_webgpu_detection(descriptor).await
        } else {
            wgpu::Instance::new(descriptor)
        };
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(|error| {
                anyhow::anyhow!("Failed to create browser graphics surface: {error}")
            })?;

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|error| {
                anyhow::anyhow!(
                    "Failed to request a {preference:?} adapter compatible with the canvas: {error}"
                )
            })?;
        let adapter_info = adapter.get_info();
        let backend = match adapter_info.backend {
            wgpu::Backend::BrowserWebGpu => WgpuBackend::BrowserWebGpu,
            wgpu::Backend::Gl => WgpuBackend::Gl,
            backend => {
                anyhow::bail!(
                    "Browser graphics initialization selected unexpected backend {backend:?}"
                )
            }
        };

        let (device, queue, dual_source_blending, color_texture_format) =
            Self::create_device(&adapter).await?;
        let errors = DeviceErrorState::install(&device);
        log::info!(
            "Browser graphics initialized: requested={preference:?}, selected={backend:?}, \
             adapter={:?}, limits={:?}, dual_source_blending={dual_source_blending}",
            adapter_info.name,
            device.limits(),
        );

        let context = Self {
            instance,
            adapter,
            device: Arc::new(device),
            queue: Arc::new(queue),
            backend,
            dual_source_blending,
            color_texture_format,
            errors,
            presentation: WgpuPresentation::Surface,
        };
        Ok(PreparedWebGraphics { context, surface })
    }

    async fn create_device(
        adapter: &wgpu::Adapter,
    ) -> anyhow::Result<(wgpu::Device, wgpu::Queue, bool, TextureFormat)> {
        let dual_source_blending = adapter
            .features()
            .contains(wgpu::Features::DUAL_SOURCE_BLENDING);

        let mut required_features = wgpu::Features::empty();
        // Lets benchmarks measure frames on the GPU when the adapter supports it.
        #[cfg(feature = "bench-support")]
        {
            required_features |= adapter.features()
                & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::PIPELINE_STATISTICS_QUERY);
        }
        if dual_source_blending {
            required_features |= wgpu::Features::DUAL_SOURCE_BLENDING;
        } else {
            log::warn!(
                "Dual-source blending not available on this GPU. \
                Subpixel text antialiasing will be disabled."
            );
        }

        let color_atlas_texture_format = Self::select_color_texture_format(adapter)?;
        let base_limits = if Self::requires_texture_instance_data(adapter) {
            wgpu::Limits::downlevel_webgl2_defaults()
        } else {
            wgpu::Limits::downlevel_defaults()
        };
        let required_limits = base_limits
            .using_resolution(adapter.limits())
            .using_alignment(adapter.limits());

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("gpui_device"),
                required_features,
                required_limits,
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                default_queue: wgpu::QueueDescriptor::default(),
            })
            .await
            .map_err(|e| anyhow::anyhow!("Failed to create wgpu device: {e}"))?;

        Ok((
            device,
            queue,
            dual_source_blending,
            color_atlas_texture_format,
        ))
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn instance(display: Option<Box<dyn wgpu::wgt::WgpuHasDisplayHandle>>) -> wgpu::Instance {
        Self::instance_with_backends(display, wgpu::Backends::VULKAN | wgpu::Backends::GL)
    }

    #[cfg(not(target_family = "wasm"))]
    fn instance_with_backends(
        display: Option<Box<dyn wgpu::wgt::WgpuHasDisplayHandle>>,
        backends: wgpu::Backends,
    ) -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display,
        })
    }

    /// Creates a context for a window's surface, loading as few graphics drivers as it can.
    ///
    /// Creating a `VULKAN | GL` instance (see [`WgpuContext::instance`]) maps every installed
    /// Vulkan driver, and the GL backend loads EGL and Mesa's software stack, tens of MB that
    /// a machine with a hardware Vulkan GPU never uses. So this first tries an instance that
    /// has the Vulkan backend only, and keeps it when adapter selection on it settles on the
    /// adapter that selection on a `VULKAN | GL` instance would have picked:
    ///
    /// - `GPUI_DEVICE_ID` isn't set, because it can name an adapter only the GL backend lists.
    /// - The adapter is a discrete, integrated or "other" GPU. [`Self::sort_adapters`] ranks
    ///   those ahead of or level with a GL adapter, but ranks a virtual GPU behind GL's "other".
    /// - The adapter is the compositor's GPU, when the compositor's GPU is known. GL adapters
    ///   report no device ID, so they never match it.
    ///
    /// Otherwise it drops that instance and creates the `VULKAN | GL` one. `create_surface`
    /// creates the window's surface on the instance it is given, since a surface can only be
    /// used with the instance that created it.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn new_with_surface<W>(
        window: &W,
        create_surface: impl Fn(&wgpu::Instance) -> anyhow::Result<wgpu::Surface<'static>>,
        config: &WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        reject_software: bool,
        probe: Option<&PresentationProbe>,
    ) -> anyhow::Result<(wgpu::Surface<'static>, Self)>
    where
        W: raw_window_handle::HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        if Self::device_id_filter().is_none() {
            let vulkan = Self::instance_with_backends(
                Some(Box::new(window.clone())),
                wgpu::Backends::VULKAN,
            );
            let attempt = create_surface(&vulkan).and_then(|surface| {
                let context = Self::new_with_options_and_probe(
                    vulkan.clone(),
                    &surface,
                    config,
                    compositor_gpu,
                    true,
                    probe,
                )?;
                Ok((surface, context))
            });
            match attempt {
                Ok((surface, context))
                    if context.presentation == WgpuPresentation::Surface
                        && vulkan_choice_is_final(
                            &context.adapter.get_info(),
                            compositor_gpu.as_ref(),
                        ) =>
                {
                    return Ok((surface, context));
                }
                Ok((_, context)) => log::info!(
                    "Vulkan adapter {:?} might not be the best one, trying every backend",
                    context.adapter.get_info().name
                ),
                Err(error) => {
                    log::info!("No hardware Vulkan adapter ({error:#}), trying every backend")
                }
            }
        }

        let instance = Self::instance(Some(Box::new(window.clone())));
        let surface = create_surface(&instance)?;
        let context = Self::new_with_options_and_probe(
            instance,
            &surface,
            config,
            compositor_gpu,
            reject_software,
            probe,
        )?;
        Ok((surface, context))
    }

    pub fn check_compatible_with_surface(&self, surface: &wgpu::Surface<'_>) -> anyhow::Result<()> {
        let caps = surface.get_capabilities(&self.adapter);
        if caps.formats.is_empty() {
            let info = self.adapter.get_info();
            anyhow::bail!(
                "Adapter {:?} (backend={:?}, device={:#06x}) is not compatible with the \
                 display surface for this window.",
                info.name,
                info.backend,
                info.device,
            );
        }
        Ok(())
    }

    /// Select an adapter and create a device, testing that the surface can actually be configured.
    /// This is the only reliable way to determine compatibility on hybrid GPU systems, where
    /// adapters may report surface compatibility via get_capabilities() but fail when actually
    /// configuring (e.g., NVIDIA reporting Vulkan Wayland support but failing because the
    /// Wayland compositor runs on the Intel GPU).
    #[cfg(not(target_family = "wasm"))]
    async fn select_adapter_and_device(
        instance: &wgpu::Instance,
        device_id_filter: Option<u32>,
        surface: &wgpu::Surface<'_>,
        config: &WgpuSurfaceConfig,
        compositor_gpu: Option<&CompositorGpuHint>,
        reject_software: bool,
        probe: Option<&PresentationProbe>,
    ) -> anyhow::Result<(
        wgpu::Adapter,
        wgpu::Device,
        wgpu::Queue,
        bool,
        TextureFormat,
        WgpuPresentation,
    )> {
        let mut adapters = Self::enumerate_adapters(instance).await?;

        if let Some(device_id) = device_id_filter {
            log::info!("GPUI_DEVICE_ID filter: {:#06x}", device_id);
        }

        Self::sort_adapters(&mut adapters, device_id_filter, compositor_gpu);
        // Such an adapter passes every test below, so only use it when nothing else works.
        adapters.sort_by_cached_key(|adapter| presents_nothing(adapter, surface));

        // Log all available adapters (in sorted order)
        log::info!("Found {} GPU adapter(s):", adapters.len());
        for adapter in &adapters {
            let info = adapter.get_info();
            log::info!(
                "  - {} (vendor={:#06x}, device={:#06x}, backend={:?}, type={:?})",
                info.name,
                info.vendor,
                info.device,
                info.backend,
                info.device_type,
            );
        }

        let mut rejected_by_compositor = None;
        // Applications often run without a logger, so the error has to say why each adapter
        // was rejected.
        let mut rejections = String::new();

        // Test each adapter by creating a device and configuring the surface
        for adapter in adapters {
            let info = adapter.get_info();

            if reject_software && info.device_type == wgpu::DeviceType::Cpu {
                log::info!(
                    "Skipping software renderer: {} ({:?})",
                    info.name,
                    info.backend
                );
                rejections.push_str(&format!(
                    "\n- {} ({:?}): skipped because it is a software renderer",
                    info.name, info.backend
                ));
                continue;
            }

            if let Some(probe) = probe
                && Self::needs_presentation_probe(&info, compositor_gpu)
            {
                match Self::compositor_accepts_buffers(&adapter, config, compositor_gpu, probe)
                    .await
                {
                    Ok(true) => {
                        log::info!(
                            "Presentation probe: the compositor accepts buffers from {} ({:?})",
                            info.name,
                            info.backend
                        );
                    }
                    Ok(false) => {
                        log::info!(
                            "Presentation probe: the compositor rejects buffers from {} ({:?}), \
                             so its swapchain would close the Wayland connection; trying next...",
                            info.name,
                            info.backend
                        );
                        rejections.push_str(&format!(
                            "\n- {} ({:?}): the compositor rejects its buffers",
                            info.name, info.backend
                        ));
                        rejected_by_compositor.get_or_insert(adapter);
                        continue;
                    }
                    Err(error) => {
                        log::info!(
                            "Presentation probe could not run for {} ({:?}): {error:#}",
                            info.name,
                            info.backend
                        );
                    }
                }
            }

            log::info!("Testing adapter: {} ({:?})...", info.name, info.backend);

            match Self::try_adapter_with_surface(&adapter, surface, config).await {
                Ok((device, queue, dual_source_blending, color_atlas_texture_format)) => {
                    log::info!(
                        "Selected GPU (passed configuration test): {} ({:?})",
                        info.name,
                        info.backend
                    );
                    if presents_nothing(&adapter, surface) {
                        log::warn!(
                            "{} cannot draw into this window, which may stay black. \
                             Install Mesa's OpenGL driver (libEGL), or Mesa 24.0.2 or later.",
                            info.driver_info
                        );
                    }
                    return Ok((
                        adapter,
                        device,
                        queue,
                        dual_source_blending,
                        color_atlas_texture_format,
                        WgpuPresentation::Surface,
                    ));
                }
                Err(e) => {
                    log::info!(
                        "  Adapter {} ({:?}) failed: {}, trying next...",
                        info.name,
                        info.backend,
                        e
                    );
                    // wgpu's validation errors span several lines and end with a newline.
                    let reason = format!("{e:#}");
                    rejections.push_str(&format!(
                        "\n- {} ({:?}): {}",
                        info.name,
                        info.backend,
                        reason.trim_end()
                    ));
                }
            }
        }

        if let Some(adapter) = rejected_by_compositor {
            let info = adapter.get_info();
            let (device, queue, dual_source_blending, color_atlas_texture_format) =
                Self::create_device(&adapter).await?;
            log::info!(
                "Selected GPU for shared-memory presentation: {} ({:?}): no adapter can present \
                 to this compositor directly, and it rejects this GPU's buffers",
                info.name,
                info.backend
            );
            return Ok((
                adapter,
                device,
                queue,
                dual_source_blending,
                color_atlas_texture_format,
                WgpuPresentation::SharedMemory,
            ));
        }

        anyhow::bail!("No GPU adapter found that can configure the display surface:{rejections}")
    }

    /// Lists the instance's adapters. If there are none, the error says why for each backend.
    #[cfg(not(target_family = "wasm"))]
    async fn enumerate_adapters(instance: &wgpu::Instance) -> anyhow::Result<Vec<wgpu::Adapter>> {
        let mut adapters = instance.enumerate_adapters(wgpu::Backends::all()).await;
        if adapters.is_empty() {
            // Enumeration doesn't say why it found nothing, but a failed request does.
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions::default())
                .await
                .map_err(|error| anyhow::anyhow!("No GPU adapters found: {error}"))?;
            adapters.push(adapter);
        }
        Ok(adapters)
    }

    /// Sort adapters into a single priority order. Tiers (from highest to lowest):
    ///
    /// 1. GPUI_DEVICE_ID match — explicit user override
    /// 2. Compositor GPU match — the GPU the display server is rendering on
    /// 3. Device type (Discrete > Integrated > Other > Virtual > Cpu).
    ///    "Other" ranks above "Virtual" because OpenGL seems to count as "Other".
    /// 4. Backend — prefer Vulkan/Metal/Dx12 over GL/etc.
    #[cfg(not(target_family = "wasm"))]
    fn sort_adapters(
        adapters: &mut [wgpu::Adapter],
        device_id_filter: Option<u32>,
        compositor_gpu: Option<&CompositorGpuHint>,
    ) {
        adapters.sort_by_key(|adapter| {
            let info = adapter.get_info();
            // Backends like OpenGL report device=0 for all adapters, so
            // device-based matching is only meaningful when non-zero.
            let device_known = info.device != 0;
            let user_override: u8 = match device_id_filter {
                Some(id) if device_known && info.device == id => 0,
                _ => 1,
            };
            let compositor_match: u8 = match compositor_gpu {
                Some(hint)
                    if device_known
                        && info.vendor == hint.vendor_id
                        && info.device == hint.device_id =>
                {
                    0
                }
                _ => 1,
            };
            let type_priority: u8 = match info.device_type {
                wgpu::DeviceType::DiscreteGpu => 0,
                wgpu::DeviceType::IntegratedGpu => 1,
                wgpu::DeviceType::Other => 2,
                wgpu::DeviceType::VirtualGpu => 3,
                wgpu::DeviceType::Cpu => 4,
            };
            let backend_priority: u8 = match info.backend {
                wgpu::Backend::Vulkan | wgpu::Backend::Metal | wgpu::Backend::Dx12 => 0,
                _ => 1,
            };

            (
                user_override,
                compositor_match,
                type_priority,
                backend_priority,
            )
        });
    }

    #[cfg(not(target_family = "wasm"))]
    fn needs_presentation_probe(
        info: &wgpu::AdapterInfo,
        compositor_gpu: Option<&CompositorGpuHint>,
    ) -> bool {
        info.backend == wgpu::Backend::Vulkan
            && !compositor_gpu
                .is_some_and(|hint| info.vendor == hint.vendor_id && info.device == hint.device_id)
    }

    #[cfg(not(target_family = "wasm"))]
    async fn compositor_accepts_buffers(
        adapter: &wgpu::Adapter,
        config: &WgpuSurfaceConfig,
        compositor_gpu: Option<&CompositorGpuHint>,
        probe: &PresentationProbe,
    ) -> anyhow::Result<bool> {
        let info = adapter.get_info();
        let key = PresentationVerdictKey {
            vendor: info.vendor,
            device: info.device,
            backend: info.backend,
            name: info.name.clone(),
            driver: info.driver.clone(),
            compositor: compositor_gpu.map(|hint| (hint.vendor_id, hint.device_id)),
        };
        if let Some((_, accepted)) = PRESENTATION_VERDICTS
            .lock()
            .iter()
            .find(|(cached, _)| *cached == key)
        {
            return Ok(*accepted);
        }

        let _scope = PresentationProbeScope::enter();
        let mut window = probe()?;
        let raw_display_handle = window
            .display_handle()
            .map_err(|e| anyhow::anyhow!("probe display handle: {e}"))?
            .as_raw();
        let raw_window_handle = window
            .window_handle()
            .map_err(|e| anyhow::anyhow!("probe window handle: {e}"))?
            .as_raw();
        let probe_instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: Some(Box::new(ProbeDisplay(raw_display_handle))),
        });
        let probe_adapter = probe_instance
            .enumerate_adapters(wgpu::Backends::VULKAN)
            .await
            .into_iter()
            .find(|candidate| {
                let candidate = candidate.get_info();
                candidate.vendor == info.vendor
                    && candidate.device == info.device
                    && candidate.name == info.name
                    && candidate.driver == info.driver
            })
            .ok_or_else(|| anyhow::anyhow!("the probe connection does not list this adapter"))?;
        let surface = unsafe {
            probe_instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: None,
                    raw_window_handle,
                })
                .map_err(|e| anyhow::anyhow!("probe surface: {e}"))?
        };
        let (device, queue, _, _) = Self::create_device(&probe_adapter).await?;
        let (surface_config, _, _) =
            WgpuRenderer::surface_configuration(&surface, &probe_adapter, &device, config)?;
        let error_scopes = [
            wgpu::ErrorFilter::Validation,
            wgpu::ErrorFilter::OutOfMemory,
            wgpu::ErrorFilter::Internal,
        ]
        .map(|filter| device.push_error_scope(filter));
        surface.configure(&device, &surface_config);
        for error_scope in error_scopes.into_iter().rev() {
            if let Some(error) = error_scope.pop().await {
                log::info!(
                    "Presentation probe: configuring a surface on {} raised: {error}",
                    info.name
                );
            }
        }
        let accepted = window.connection_survived();
        drop(surface);
        drop(queue);
        drop(device);
        drop(probe_adapter);
        drop(probe_instance);
        drop(window);

        PRESENTATION_VERDICTS.lock().push((key, accepted));
        Ok(accepted)
    }

    /// Try to use an adapter with a surface by creating a device and testing configuration.
    /// Returns the device and queue if successful, allowing them to be reused.
    #[cfg(not(target_family = "wasm"))]
    async fn try_adapter_with_surface(
        adapter: &wgpu::Adapter,
        surface: &wgpu::Surface<'_>,
        config: &WgpuSurfaceConfig,
    ) -> anyhow::Result<(wgpu::Device, wgpu::Queue, bool, TextureFormat)> {
        let caps = surface.get_capabilities(adapter);
        if caps.formats.is_empty() {
            anyhow::bail!("no compatible surface formats");
        }
        if caps.alpha_modes.is_empty() {
            anyhow::bail!("no compatible alpha modes");
        }

        let (device, queue, dual_source_blending, color_atlas_texture_format) =
            Self::create_device(adapter).await?;
        // Test with the configuration the renderer will use, so that it doesn't need to
        // configure the surface a second time.
        let (surface_config, _, _) =
            WgpuRenderer::surface_configuration(surface, adapter, &device, config)?;
        let lost_while_configuring = Arc::new(Mutex::new(None));
        device.set_device_lost_callback({
            let lost_while_configuring = Arc::clone(&lost_while_configuring);
            move |_, message| {
                *lost_while_configuring.lock() = Some(message);
            }
        });
        let error_scopes = [
            wgpu::ErrorFilter::Validation,
            wgpu::ErrorFilter::OutOfMemory,
            wgpu::ErrorFilter::Internal,
        ]
        .map(|filter| device.push_error_scope(filter));

        surface.configure(&device, &surface_config);

        let mut first_error = None;
        for error_scope in error_scopes.into_iter().rev() {
            if let Some(error) = error_scope.pop().await {
                first_error.get_or_insert(error);
            }
        }
        if let Some(e) = first_error {
            anyhow::bail!("surface configuration failed: {e}");
        }
        if let Some(message) = lost_while_configuring.lock().take() {
            anyhow::bail!("surface configuration lost the device: {message}");
        }

        Ok((
            device,
            queue,
            dual_source_blending,
            color_atlas_texture_format,
        ))
    }

    fn select_color_texture_format(adapter: &wgpu::Adapter) -> anyhow::Result<wgpu::TextureFormat> {
        let required_usages = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let bgra_features = adapter.get_texture_format_features(wgpu::TextureFormat::Bgra8Unorm);
        let rgba_features = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba8Unorm);
        #[cfg(target_family = "wasm")]
        if adapter.get_info().backend == wgpu::Backend::Gl
            && rgba_features.allowed_usages.contains(required_usages)
        {
            return Ok(wgpu::TextureFormat::Rgba8Unorm);
        }
        if bgra_features.allowed_usages.contains(required_usages) {
            return Ok(wgpu::TextureFormat::Bgra8Unorm);
        }
        if rgba_features.allowed_usages.contains(required_usages) {
            let info = adapter.get_info();
            log::warn!(
                "Adapter {} ({:?}) does not support Bgra8Unorm atlas textures with usages {:?}; \
                 falling back to Rgba8Unorm atlas textures.",
                info.name,
                info.backend,
                required_usages,
            );
            return Ok(wgpu::TextureFormat::Rgba8Unorm);
        }

        let info = adapter.get_info();
        Err(anyhow::anyhow!(
            "Adapter {} ({:?}, device={:#06x}) does not support a usable color atlas texture \
             format with usages {:?}. Bgra8Unorm allowed usages: {:?}; \
             Rgba8Unorm allowed usages: {:?}.",
            info.name,
            info.backend,
            info.device,
            required_usages,
            bgra_features.allowed_usages,
            rgba_features.allowed_usages,
        ))
    }
    pub fn backend(&self) -> WgpuBackend {
        self.backend
    }

    pub fn uses_texture_instance_data(&self) -> bool {
        Self::requires_texture_instance_data(&self.adapter)
    }

    fn requires_texture_instance_data(adapter: &wgpu::Adapter) -> bool {
        if adapter.get_info().backend != wgpu::Backend::Gl {
            return false;
        }
        !gl_supports_instance_buffers(adapter.get_downlevel_capabilities().flags)
    }

    pub fn supports_dual_source_blending(&self) -> bool {
        self.dual_source_blending
    }

    pub fn presentation(&self) -> WgpuPresentation {
        self.presentation
    }

    pub fn color_texture_format(&self) -> wgpu::TextureFormat {
        self.color_texture_format
    }

    /// Returns true if the GPU device was lost (e.g., due to driver crash, suspend/resume).
    /// When this returns true, the context should be recreated.
    pub fn device_lost(&self) -> bool {
        self.errors.device_lost()
    }

    /// The device-wide error state, shared with renderers on this device.
    pub fn errors(&self) -> &Arc<DeviceErrorState> {
        &self.errors
    }
}

fn gl_supports_instance_buffers(flags: wgpu::DownlevelFlags) -> bool {
    // The path shaders bind arrays of 56-byte tiles and 40-byte curves. Even
    // with storage in both stages, some GL adapters reject those binding sizes.
    flags.contains(
        wgpu::DownlevelFlags::VERTEX_STORAGE
            | wgpu::DownlevelFlags::FRAGMENT_STORAGE
            | wgpu::DownlevelFlags::BUFFER_BINDINGS_NOT_16_BYTE_ALIGNED,
    )
}

/// Whether frames that `adapter` presents to `surface` never reach the window, although
/// configuring the surface and presenting both succeed.
///
/// Unless an X11 server offers DRI3 and shared-memory pixmaps, Mesa's software Vulkan driver
/// sends it frames with `PutImage`. Before Mesa 24.0.2 it always gave them a depth of 24,
/// which the server rejects for GPUI's windows with a depth of 32. The driver reports no
/// opaque alpha mode for windows with an alpha channel, and always reports one on Wayland.
///
/// Fixed by <https://gitlab.freedesktop.org/mesa/mesa/-/merge_requests/27605>.
/// Remove this workaround once GPUI drops support for systems with an older Mesa, such as
/// Ubuntu 22.04 and Debian 12.
#[cfg(not(target_family = "wasm"))]
fn presents_nothing(adapter: &wgpu::Adapter, surface: &wgpu::Surface<'_>) -> bool {
    is_old_software_vulkan(&adapter.get_info())
        && !surface
            .get_capabilities(adapter)
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::Opaque)
}

#[cfg(not(target_family = "wasm"))]
fn is_old_software_vulkan(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Vulkan
        && info.driver == "llvmpipe"
        && mesa_version(&info.driver_info).is_some_and(|version| version < [24, 0, 2])
}

/// Reads the version out of a driver description such as `Mesa 23.2.1-1ubuntu3.1 (LLVM 15.0.7)`.
#[cfg(not(target_family = "wasm"))]
fn mesa_version(driver_info: &str) -> Option<[u32; 3]> {
    let version = driver_info.strip_prefix("Mesa ")?;
    let end = version.find(|c: char| !c.is_ascii_digit() && c != '.');
    let mut parts = version[..end.unwrap_or(version.len())].split('.');
    let mut part = || parts.next()?.parse().ok();
    Some([part()?, part()?, part()?])
}

#[cfg(not(target_family = "wasm"))]
fn parse_pci_id(id: &str) -> anyhow::Result<u32> {
    let mut id = id.trim();

    if id.starts_with("0x") || id.starts_with("0X") {
        id = &id[2..];
    }
    let is_hex_string = id.chars().all(|c| c.is_ascii_hexdigit());
    let is_4_chars = id.len() == 4;
    anyhow::ensure!(
        is_4_chars && is_hex_string,
        "Expected a 4 digit PCI ID in hexadecimal format"
    );

    u32::from_str_radix(id, 16).context("parsing PCI ID as hex")
}

/// Whether `info`, the adapter chosen from a Vulkan-only instance, is also the one the
/// selection in [`WgpuContext::sort_adapters`] would choose from a `VULKAN | GL` instance.
#[cfg(not(target_family = "wasm"))]
fn vulkan_choice_is_final(
    info: &wgpu::AdapterInfo,
    compositor_gpu: Option<&CompositorGpuHint>,
) -> bool {
    let outranks_gl = matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Other
    );
    let is_compositor_gpu = compositor_gpu.is_none_or(|hint| {
        info.device != 0 && info.vendor == hint.vendor_id && info.device == hint.device_id
    });
    outranks_gl && is_compositor_gpu
}

#[cfg(test)]
mod tests {
    use super::{
        CompositorGpuHint, DeviceErrorState, WgpuContext, gl_supports_instance_buffers,
        is_old_software_vulkan, mesa_version, parse_pci_id, vulkan_choice_is_final,
    };
    use crate::WgpuSurfaceConfig;
    use gpui::{DevicePixels, size};
    use raw_window_handle::{RawDisplayHandle, RawWindowHandle, WebDisplayHandle, WebWindowHandle};

    #[test]
    fn gl_requires_texture_instances_for_16_byte_only_bindings() {
        use wgpu::DownlevelFlags as Flags;

        let storage = Flags::VERTEX_STORAGE | Flags::FRAGMENT_STORAGE;
        assert!(!gl_supports_instance_buffers(storage));
        assert!(gl_supports_instance_buffers(
            storage | Flags::BUFFER_BINDINGS_NOT_16_BYTE_ALIGNED
        ));
    }

    #[test]
    fn only_old_mesa_software_vulkan_is_a_last_resort() {
        let old = |backend, driver: &str, driver_info: &str| {
            is_old_software_vulkan(&wgpu::AdapterInfo {
                backend,
                driver: driver.into(),
                driver_info: driver_info.into(),
                ..adapter_info(wgpu::DeviceType::Cpu, 0x10005, 0)
            })
        };
        let ubuntu_22_04 = "Mesa 23.2.1-1ubuntu3.1~22.04.4 (LLVM 15.0.7)";
        assert!(old(wgpu::Backend::Vulkan, "llvmpipe", ubuntu_22_04));
        assert!(old(wgpu::Backend::Vulkan, "llvmpipe", "Mesa 24.0.1"));
        assert!(!old(wgpu::Backend::Vulkan, "llvmpipe", "Mesa 24.0.2"));
        assert!(!old(wgpu::Backend::Vulkan, "radv", ubuntu_22_04));
        assert!(!old(wgpu::Backend::Gl, "llvmpipe", ubuntu_22_04));
    }

    #[test]
    fn mesa_versions_are_read_from_the_driver_info() {
        assert_eq!(mesa_version("Mesa 22.3.6 (LLVM 15.0.6)"), Some([22, 3, 6]));
        assert_eq!(mesa_version("Mesa 24.0.2"), Some([24, 0, 2]));
        assert_eq!(mesa_version("Mesa 24.0.0-rc2 (git-1234)"), Some([24, 0, 0]));
        assert_eq!(mesa_version("550.54.14"), None);
        assert_eq!(mesa_version("Mesa"), None);
    }

    #[test]
    fn device_errors_are_observed_independently() {
        let errors = DeviceErrorState::default();
        let mut first = 0;
        let mut second = 0;
        assert_eq!(errors.observe_error(&mut first), None);
        errors.record("first".into());
        assert_eq!(errors.observe_error(&mut first).as_deref(), Some("first"));
        assert_eq!(errors.observe_error(&mut first), None);
        assert_eq!(errors.observe_error(&mut second).as_deref(), Some("first"));
        assert_eq!(errors.observe_error(&mut second), None);

        errors.record("second".into());
        assert_eq!(errors.observe_error(&mut second).as_deref(), Some("second"));
        assert_eq!(errors.observe_error(&mut first).as_deref(), Some("second"));
        assert_eq!(errors.observe_error(&mut first), None);
        assert_eq!(errors.observe_error(&mut second), None);
    }

    #[test]
    fn device_errors_coalesce_and_new_observers_see_latest() {
        let errors = DeviceErrorState::default();
        errors.record("older".into());
        errors.record("latest".into());
        let mut generation = 0;
        assert_eq!(
            errors.observe_error(&mut generation).as_deref(),
            Some("latest")
        );
        assert_eq!(errors.observe_error(&mut generation), None);

        let replacement = DeviceErrorState::default();
        replacement.record("replacement".into());
        generation = 0;
        assert_eq!(
            replacement.observe_error(&mut generation).as_deref(),
            Some("replacement")
        );
        assert_eq!(replacement.observe_error(&mut generation), None);
    }

    fn adapter_info(device_type: wgpu::DeviceType, vendor: u32, device: u32) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: String::new(),
            vendor,
            device,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend: wgpu::Backend::Vulkan,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    #[test]
    fn vulkan_choice_is_final_only_when_gl_cannot_outrank_it() {
        let hint = CompositorGpuHint {
            vendor_id: 0x1002,
            device_id: 0x15bf,
        };
        let integrated = adapter_info(wgpu::DeviceType::IntegratedGpu, 0x1002, 0x15bf);
        assert!(vulkan_choice_is_final(&integrated, None));
        assert!(vulkan_choice_is_final(&integrated, Some(&hint)));

        // Another GPU than the compositor's: the hint ranks the compositor's GPU first.
        let other_gpu = adapter_info(wgpu::DeviceType::DiscreteGpu, 0x10de, 0x2684);
        assert!(vulkan_choice_is_final(&other_gpu, None));
        assert!(!vulkan_choice_is_final(&other_gpu, Some(&hint)));

        // GL reports no device ID, so a virtual GPU behind GL's "other" type loses to it.
        let virtual_gpu = adapter_info(wgpu::DeviceType::VirtualGpu, 0x1af4, 0x1050);
        assert!(!vulkan_choice_is_final(&virtual_gpu, None));
    }

    /// An instance with only wgpu's no-op backend. When enabled, the backend lists one software
    /// adapter, which can't present to any surface.
    fn noop_instance(enable: bool) -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::NOOP,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions {
                noop: wgpu::NoopBackendOptions {
                    enable,
                    device_type: Some(wgpu::DeviceType::Cpu),
                    ..Default::default()
                },
                ..Default::default()
            },
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        })
    }

    fn noop_surface(instance: &wgpu::Instance) -> wgpu::Surface<'static> {
        // SAFETY: The instance only has the no-op backend, which never reads the handles.
        unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::Web(WebDisplayHandle::new())),
                raw_window_handle: RawWindowHandle::Web(WebWindowHandle::new(0)),
            })
        }
        .unwrap()
    }

    const SURFACE_CONFIG: WgpuSurfaceConfig = WgpuSurfaceConfig {
        size: size(DevicePixels(1), DevicePixels(1)),
        transparent: false,
        preferred_present_mode: None,
    };

    #[test]
    fn selection_error_says_why_each_adapter_failed() {
        let instance = noop_instance(true);
        let surface = noop_surface(&instance);
        let error = WgpuContext::new(instance, &surface, &SURFACE_CONFIG, None)
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "No GPU adapter found that can configure the display surface:\n\
             - noop wgpu backend (Noop): no compatible surface formats"
        );
    }

    #[test]
    fn selection_error_lists_skipped_software_adapters() {
        let instance = noop_instance(true);
        let surface = noop_surface(&instance);
        let error = WgpuContext::new_rejecting_software(instance, &surface, &SURFACE_CONFIG, None)
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "No GPU adapter found that can configure the display surface:\n\
             - noop wgpu backend (Noop): skipped because it is a software renderer"
        );
    }

    #[test]
    fn selection_error_says_why_backends_have_no_adapters() {
        let error = gpui::block_on(WgpuContext::enumerate_adapters(&noop_instance(false)))
            .err()
            .unwrap()
            .to_string();
        assert!(error.starts_with("No GPU adapters found: "), "{error}");
        assert!(error.contains("noop not explicitly enabled"), "{error}");
    }

    #[test]
    fn test_parse_device_id() {
        assert!(parse_pci_id("0xABCD").is_ok());
        assert!(parse_pci_id("ABCD").is_ok());
        assert!(parse_pci_id("abcd").is_ok());
        assert!(parse_pci_id("1234").is_ok());
        assert!(parse_pci_id("123").is_err());
        assert_eq!(
            parse_pci_id(&format!("{:x}", 0x1234)).unwrap(),
            parse_pci_id(&format!("{:X}", 0x1234)).unwrap(),
        );

        assert_eq!(
            parse_pci_id(&format!("{:#x}", 0x1234)).unwrap(),
            parse_pci_id(&format!("{:#X}", 0x1234)).unwrap(),
        );
    }
}
