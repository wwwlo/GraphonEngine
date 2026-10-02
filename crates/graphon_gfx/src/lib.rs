//! graphon_gfx — тонкая надстройка над wgpu: инициализация device/surface,
//! ресайз свопчейна и хелперы для создания render target'ов.
//!
//! Слой сознательно узкий: wgpu сам является RHI, мы лишь фиксируем
//! правила инициализации (high-performance адаптер, sRGB свопчейн).

use wgpu::{
    AdapterInfo, CommandEncoder, CurrentSurfaceTexture, Device, Queue, Surface,
    SurfaceConfiguration, Texture, TextureFormat,
};

/// Контекст GPU: устройство, очередь и свопчейн окна.
pub struct Gfx {
    pub device: Device,
    pub queue: Queue,
    pub surface: Surface<'static>,
    pub config: SurfaceConfiguration,
    pub adapter_info: AdapterInfo,
}

impl Gfx {
    /// Шаг 1 (только главный поток): surface требует raw-хендлов окна,
    /// которых winit 0.30 вне главного потока не отдаёт. Готовый Surface
    /// потокобезопасен и уезжает в рендер-поток.
    pub fn create_surface(
        window: impl Into<wgpu::SurfaceTarget<'static>>,
    ) -> (wgpu::Instance, Surface<'static>) {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window)
            .expect("не удалось создать wgpu-поверхность окна");
        (instance, surface)
    }

    /// Шаг 2 (любой поток): адаптер/устройство/свопчейн по готовой поверхности.
    pub fn new(
        instance: wgpu::Instance,
        surface: Surface<'static>,
        width: u32,
        height: u32,
    ) -> Self {

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("не найден подходящий GPU-адаптер");

        let adapter_info = adapter.get_info();
        // GBuffer занимает 5 MRT (HDR + 3×RGBA8 + RG16F): валидатор wgpu считает
        // RGBA8 за 8 байт/сэмпл, дефолтный лимит 32 кончается. Десктопные GPU
        // держат 5 MRT свободно; для WebGPU-портов лимит придётся пересматривать.
        let limits = wgpu::Limits {
            max_color_attachment_bytes_per_sample: 64,
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("graphon device"),
            required_limits: limits,
            ..Default::default()
        }))
        .expect("не удалось создать логическое устройство");

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);

        // Базовую конфигурацию (color_space, alpha_mode и пр.) берём
        // дефолтную от поверхности, затем фиксируем свои инварианты.
        let config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .expect("поверхность не поддерживает рендер в текстуру");
        let config = SurfaceConfiguration {
            format,
            // COPY_SRC — захват кадра фототестом теней (P/T → PNG в artifacts/).
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            present_mode: wgpu::PresentMode::Fifo,
            ..config
        };
        surface.configure(&device, &config);

        Self { device, queue, surface, config, adapter_info }
    }

    /// Ресайз свопчейна. Нулевые размеры (свёрнутое окно) игнорируются.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        // configure идемпотентен, но не бесплатен (DXGI ResizeBuffers): при
        // драге окна ресайз прилетает на каждый тик мыши.
        if self.config.width == width && self.config.height == height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    /// Принудительная переконфигурация свопчейна тем же размером. После
    /// сворачивания/окклюзии окна acquire может вечно отдавать `Timeout`,
    /// хотя размер не менялся (`resize` в таком случае — no-op); лечится
    /// только reconfigure — например, по [`CurrentSurfaceTexture::Timeout`].
    pub fn reconfigure(&mut self) {
        self.surface.configure(&self.device, &self.config);
    }

    /// Формат свопчейна (sRGB).
    pub fn surface_format(&self) -> TextureFormat {
        self.config.format
    }

    /// Текущий кадр свопчейна. wgpu 30 возвращает статус-перечисление:
    /// `Success`/`Suboptimal` несут текстуру, остальные варианты — указание,
    /// что делать (см. draw() в graphon_app).
    pub fn acquire_frame(&self) -> CurrentSurfaceTexture {
        self.surface.get_current_texture()
    }

    /// Новый command encoder с меткой кадра.
    pub fn encoder(&self, label: &str) -> CommandEncoder {
        self.device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) })
    }

    /// Render target указанного формата и usage.
    pub fn create_rt(
        &self,
        label: &str,
        format: TextureFormat,
        usage: wgpu::TextureUsages,
    ) -> Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: self.config.width, height: self.config.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    }
}
