//! graphon_gfx — тонкая надстройка над wgpu: инициализация device/surface,
//! ресайз свопчейна и хелперы для создания render target'ов.
//!
//! Слой сознательно узкий: wgpu сам является RHI, мы лишь фиксируем
//! правила инициализации (high-performance адаптер, sRGB свопчейн).

use graphon_runtime_config::Key as RuntimeKey;
use wgpu::{
    AdapterInfo, CommandEncoder, CurrentSurfaceTexture, Device, Queue, Surface,
    SurfaceConfiguration, Texture, TextureFormat,
};

/// Поддержка TIMESTAMP_QUERY устройством, созданным последним `Gfx::new`:
/// панель «Профайлер» включает галку GPU-таймингов только при Supported.
/// Статик, а не поле Gfx: устройство живёт в рендер-потоке, а читает флаг UI.
/// Три состояния: Unknown — Gfx ещё не создавался (смоуки/тесты без Gfx) —
/// панель оставляет текущие флаги нетронутыми.
static TIMESTAMP_QUERY_STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Состояние поддержки GPU-таймстампов (см. статик выше).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TimestampQueryState {
    /// Gfx не создавался — панель не трогает флаги.
    Unknown,
    Supported,
    Unsupported,
}

/// Поддержка GPU-таймстампов устройством приложения.
pub fn timestamp_query_state() -> TimestampQueryState {
    match TIMESTAMP_QUERY_STATE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => TimestampQueryState::Supported,
        2 => TimestampQueryState::Unsupported,
        _ => TimestampQueryState::Unknown,
    }
}

/// Поддержка GPU-таймстампов (false — Unknown тоже даёт false).
pub fn timestamp_query_supported() -> bool {
    timestamp_query_state() == TimestampQueryState::Supported
}

/// Глубина цвета вывода (настройка «Вывод» редактора).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OutputDepth {
    /// 10 бит/канал (`Rgb10a2Unorm`), если поверхность его поддерживает,
    /// иначе классический 8-битный sRGB.
    #[default]
    Auto,
    /// Принудительно 10 бит; поверхность без него — фолбэк на sRGB8
    /// (реальный формат виден через `Gfx::surface_format`).
    TenBit,
    /// Классический 8-битный sRGB (первый is_srgb из capabilities).
    Srgb8,
}

impl OutputDepth {
    /// Ключ настройки (yaml-строка).
    pub fn key(self) -> &'static str {
        match self {
            OutputDepth::Auto => "auto",
            OutputDepth::TenBit => "10bit",
            OutputDepth::Srgb8 => "srgb8",
        }
    }

    /// Разбор ключа настройки; неизвестная строка — None, применяющий код
    /// оставляет текущее значение (как VSync::from_key).
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "auto" => Some(OutputDepth::Auto),
            "10bit" => Some(OutputDepth::TenBit),
            "srgb8" => Some(OutputDepth::Srgb8),
            _ => None,
        }
    }

    /// Подпись для UI редактора.
    pub fn label(self) -> &'static str {
        match self {
            OutputDepth::Auto => "Авто (10 бит, если поддерживается)",
            OutputDepth::TenBit => "10 бит",
            OutputDepth::Srgb8 => "8 бит sRGB",
        }
    }
}

/// Выбор формата свопчейна по политике глубины цвета и capabilities
/// поверхности. `Rgb10a2Unorm` — единственный 10-битный формат вывода в
/// wgpu; sRGB-варианта у него нет, поэтому гамма кодируется вручную в
/// шейдерах пост-стека (encode/decode вокруг target_format-таргетов).
pub fn pick_output_format(depth: OutputDepth, formats: &[TextureFormat]) -> TextureFormat {
    let srgb8 = || {
        formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(formats[0])
    };
    match depth {
        OutputDepth::Srgb8 => srgb8(),
        OutputDepth::Auto | OutputDepth::TenBit => formats
            .iter()
            .copied()
            .find(|f| *f == TextureFormat::Rgb10a2Unorm)
            .unwrap_or_else(srgb8),
    }
}

/// Выбор формата HDR-цепочки сцены (light buffer, TAA ping-pong, пост
/// ping-pong, блум-пирамида, SSR): R11G11B10 — 4 Б/пкс против 8 у RGBA16F,
/// если адаптер поддерживает render+blend+filter; иначе RGBA16F. Бленд
/// обязателен — аддитивный накопитель света рендерится в light buffer.
/// Фиксируется в `Gfx::new`; до первого `Renderer::new` уезжает в
/// `graphon_render::passes::gbuffer::init_light_buffer_format`.
pub fn pick_light_buffer_format(adapter: &wgpu::Adapter) -> TextureFormat {
    let f = adapter.get_texture_format_features(TextureFormat::Rg11b10Ufloat);
    let ok = f
        .allowed_usages
        .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        && f.flags.contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
        && f.flags
            .contains(wgpu::TextureFormatFeatureFlags::FILTERABLE);
    if ok {
        TextureFormat::Rg11b10Ufloat
    } else {
        TextureFormat::Rgba16Float
    }
}

/// CPU-замеры всех попыток получить кадр. Пропущенные этапы остаются `None`.
#[derive(Clone, Copy, Debug, Default)]
pub struct AcquireProfile {
    pub attempts: u32,
    pub call_ms: f32,
    pub present_mode: wgpu::PresentMode,
    pub previous_submission_wait_ms: Option<f32>,
    pub acquire_next_image_ms: Option<f32>,
    pub win32_fence_wait_ms: Option<f32>,
}

impl AcquireProfile {
    pub fn recovery_ms(&self, acquire_ms: f32) -> f32 {
        (acquire_ms - self.call_ms).max(0.0)
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn add_vulkan_attempt(&mut self, timings: wgpu::hal::vulkan::NativeAcquireTimings) {
        *self.previous_submission_wait_ms.get_or_insert(0.0) +=
            timings.previous_submission_wait.as_secs_f32() * 1e3;
        if let Some(time) = timings.acquire_next_image {
            *self.acquire_next_image_ms.get_or_insert(0.0) += time.as_secs_f32() * 1e3;
        }
        if let Some(time) = timings.win32_fence_wait {
            *self.win32_fence_wait_ms.get_or_insert(0.0) += time.as_secs_f32() * 1e3;
        }
    }
}

/// Контекст GPU: устройство, очередь и свопчейн окна.
pub struct Gfx {
    pub device: Device,
    pub queue: Queue,
    pub surface: Surface<'static>,
    pub config: SurfaceConfiguration,
    pub adapter_info: AdapterInfo,
    /// Present-режимы, поддержанные поверхностью при создании (capabilities
    /// почти не меняются; [`Gfx::set_vsync`] выбирает из них без запроса).
    present_modes: Vec<wgpu::PresentMode>,
    /// Форматы поверхности из capabilities (для [`Gfx::set_output_depth`]
    /// без повторного запроса caps).
    formats: Vec<TextureFormat>,
    /// Формат HDR-цепочки сцены (`pick_light_buffer_format` по адаптеру):
    /// R11G11B10 или RGBA16F. Рендер-поток передаёт его в
    /// graphon_render при init (до первого Renderer::new).
    pub light_buffer_format: TextureFormat,
    /// Opt-in выделенная compute-очередь (native async compute). `Some` только
    /// если `GRAPHON_ASYNC_COMPUTE=1` и адаптер дал отдельную compute-only
    /// семью с timeline semaphores; иначе `None` и поведение прежнее.
    pub compute_queue: Option<wgpu::ComputeQueue>,
    /// `GRAPHON_ASYNC_COMPUTE=1` был запрошен, но адаптер не дал отдельную
    /// compute-семью — вызывающий один раз предупреждает и работает sync.
    pub async_compute_unavailable: bool,
    /// Real adapter capability, not a claim that a native pipeline is bound.
    pub mesh_shader_adapter_supported: bool,
    /// Remains false until a validated native mesh pipeline is actually used.
    pub mesh_shader_path_active: bool,
    pub mesh_shader_fallback_reason: &'static str,
}

/// Включён ли opt-in async compute (`GRAPHON_ASYNC_COMPUTE=1`, default off).
/// Единственный переключатель: глобального backend-флага нет.
pub fn async_compute_requested() -> bool {
    RuntimeKey::AsyncCompute.enabled()
}

/// true — устройство открыто с выделенной compute-очередью. Ресурсы,
/// которые читает/пишет и graphics-, и compute-очередь, обязаны создаваться
/// через `create_*_shared`; на обычном устройстве те же хелперы сохраняют
/// EXCLUSIVE-поведение (`create_texture`/`create_buffer`).
pub fn device_has_async_compute(device: &Device) -> bool {
    device.compute_queue().is_some()
}

/// `create_texture_shared` при `shared`, иначе обычный `create_texture`.
/// Один helper для ресурсов, переживающих ресайз: путь EXCLUSIVE не меняется.
#[must_use]
pub fn create_texture_with_sharing(
    device: &Device,
    desc: &wgpu::TextureDescriptor<'_>,
    shared: bool,
) -> Texture {
    if shared {
        device.create_texture_shared(desc)
    } else {
        device.create_texture(desc)
    }
}

/// `create_buffer_shared` при `shared`, иначе обычный `create_buffer`.
#[must_use]
pub fn create_buffer_with_sharing(
    device: &Device,
    desc: &wgpu::BufferDescriptor<'_>,
    shared: bool,
) -> wgpu::Buffer {
    if shared {
        device.create_buffer_shared(desc)
    } else {
        device.create_buffer(desc)
    }
}

/// Варианты вертикальной синхронизации (настройка «Синхронизация» редактора).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum VSync {
    /// Без синхронизации: разрывы кадров, темп держит лимитер FPS.
    Off,
    /// Каждый vblank — классический vsync (PresentMode::Fifo, поддержан
    /// спецификацией wgpu всегда).
    #[default]
    EveryVBlank,
    /// Каждый второй vblank — половина частоты монитора. PresentMode остаётся
    /// Fifo: wgpu не умеет DXGI SyncInterval=2, половинную частоту делает
    /// пейсер рендер-потока (graphon_app::render_thread).
    HalfVBlank,
}

impl VSync {
    /// Ключ настройки (yaml-строка).
    pub fn key(self) -> &'static str {
        match self {
            VSync::Off => "off",
            VSync::EveryVBlank => "every_vblank",
            VSync::HalfVBlank => "half_vblank",
        }
    }

    /// Разбор ключа настройки; неизвестная строка (секция из будущей версии
    /// или чужой руки) — None, применяющий код оставляет текущее значение.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "off" => Some(VSync::Off),
            "every_vblank" => Some(VSync::EveryVBlank),
            "half_vblank" => Some(VSync::HalfVBlank),
            _ => None,
        }
    }

    /// Подпись для UI редактора.
    pub fn label(self) -> &'static str {
        match self {
            VSync::Off => "Выкл",
            VSync::EveryVBlank => "Каждый vblank",
            VSync::HalfVBlank => "Каждый второй vblank",
        }
    }

    /// Выбор PresentMode из поддержанных поверхностью. Fifo гарантирован
    /// спецификацией wgpu; Immediate («Выкл») — по capabilities, при отказе
    /// фолбэк на Fifo (драйвер/композитор не дали отключить vsync).
    pub fn present_mode(self, supported: &[wgpu::PresentMode]) -> wgpu::PresentMode {
        match self {
            VSync::Off if supported.contains(&wgpu::PresentMode::Immediate) => {
                wgpu::PresentMode::Immediate
            }
            _ => wgpu::PresentMode::Fifo,
        }
    }
}

/// Лимиты устройства GraphonEngine (десктоп). Единая точка для Gfx::new и
/// смок-бинов: расхождение роняет смоки на валидации лейаутов.
/// База — `adapter.limits()` целиком (не WebGPU-дефолт): патhtrace-буферы
/// (аккумуляция/квадраты/фильтр, ~16 Б на внутренний пиксель) при render
/// scale > 1 перерастают дефолтные 128 Мб биндинга и 256 Мб буфера —
/// 2026-11-13 краш «range exceeds max_*_buffer_binding_size» на
/// `pathtrace group (hist a → out b)`. Запрос ровно adapter-значений
/// валиден всегда (required ≤ supported).
/// - `max_color_attachment_bytes_per_sample = 64`: 5-MRT GBuffer (HDR +
///   3×RGBA8 + RG16F) — валидатор считает RGBA8 за 8 байт/сэмпл, дефолт 32
///   кончается.
/// - `max_sampled_textures_per_shader_stage = 32`: композит (этап 34b)
///   сэмплит 17 текстур во фрагменте, дефолт 16. Десктопные DX12/Vulkan
///   держат сотни; для WebGPU-портов лимит придётся пересматривать.
pub fn native_compute_timestamps(device: &Device) -> bool {
    if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        return false;
    }
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        // SAFETY: read-only Vulkan physical-device capability; no raw resource
        // access, destruction or queue submission.
        unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
            .is_some_and(|hal| hal.compute_timestamps_full_width())
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// Optional: Sorted transparency stays functional on adapters without fragment storage or primitive IDs.
pub fn hybrid_refraction_features(adapter: &wgpu::Adapter) -> wgpu::Features {
    if adapter
        .get_downlevel_capabilities()
        .flags
        .contains(wgpu::DownlevelFlags::FRAGMENT_WRITABLE_STORAGE)
    {
        adapter.features() & wgpu::Features::PRIMITIVE_INDEX
    } else {
        wgpu::Features::empty()
    }
}

pub fn desktop_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    let mut limits = adapter.limits();
    limits.max_color_attachment_bytes_per_sample = 64;
    // Frame and Post/Sky may both be present in one pipeline. Budget two
    // roles in each, independently of support for binding arrays.
    let requested = RuntimeKey::NativePoolSlots
        .integer()
        .expect("native pool budget");
    // Keep native texture-pool slot budgeting; Forward SG late resolve
    // needs at least 36 fragment textures and falls back when unavailable.
    let sampled = limits.max_sampled_textures_per_shader_stage;
    limits.max_sampled_textures_per_shader_stage = if sampled >= 48 {
        sampled.min(32u32.saturating_add(requested.saturating_mul(4)))
    } else {
        sampled.min(32)
    };
    limits
}

/// Indirect validation wgpu создаёт staging-buffer при `CommandEncoder::finish`.
/// GE сам формирует indirect-аргументы через cull/compute-стадии; по умолчанию
/// эта внешняя проверка выключена. Явный WGPU_VALIDATION_INDIRECT_CALL=1
/// сохраняет её для диагностики, не снимая остальные DEBUG-проверки.
fn indirect_validation_policy(
    mut flags: wgpu::InstanceFlags,
    enabled: bool,
) -> wgpu::InstanceFlags {
    flags.set(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL, enabled);
    flags
}

impl Gfx {
    /// Шаг 1 (только главный поток): surface требует raw-хендлов окна,
    /// которых winit 0.30 вне главного потока не отдаёт. Готовый Surface
    /// потокобезопасен и уезжает в рендер-поток.
    pub fn create_surface(
        window: impl Into<wgpu::SurfaceTarget<'static>>,
    ) -> (wgpu::Instance, Surface<'static>) {
        // Бэкенды из WGPU_BACKEND (vulkan/dx12/gl/all и пр.); без переменной —
        // все включённые, выбор адаптера — wgpu (HighPerformance + поверхность).
        // Дефолтный new_without_display_handle() env НЕ читает.
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        descriptor.flags =
            indirect_validation_policy(descriptor.flags, RuntimeKey::ValidateIndirect.enabled());
        let instance = wgpu::Instance::new(descriptor);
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
        output_depth: OutputDepth,
    ) -> Self {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("не найден подходящий GPU-адаптер");

        let adapter_info = adapter.get_info();
        // GPU-тайминги «Профайлера» (план «Профайлер», этап 3): фичу
        // запрашиваем, только если адаптер её поддерживает — иначе устройство
        // не создалось бы вовсе. Флаг читает UI-сторона (статик выше).
        let timestamp_query = adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        TIMESTAMP_QUERY_STATE.store(
            if timestamp_query { 1 } else { 2 },
            std::sync::atomic::Ordering::Relaxed,
        );
        // Лимиты — desktop_limits(): 5-MRT GBuffer и 17 сэмпловых текстур
        // композита (см. док-комментарий функции).
        // Фичи: TIMESTAMP_QUERY — по капам адаптера (см. выше);
        // RG11B10UFLOAT_RENDERABLE — R11G11B10 как render-таргет HDR-цепочки
        // сцены: строгий валидатор wgpu-core требует фичу даже когда
        // бэкенд умеет формат (паттерн Ahjo-Wgpu#15: get_texture_format_
        // features смотрит на ФИЧИ АДАПТЕРА, валидация пайплайна — на
        // фичи УСТРОЙСТВА). Без фичи pick_light_buffer_format всё равно
        // дал бы фолбэк RGBA16F — запрос лишь снимает ложный отказ.
        let mut required_features = if timestamp_query {
            wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        };
        if timestamp_query {
            required_features |= adapter.features() & wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
        }
        if adapter
            .features()
            .contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE)
        {
            required_features |= wgpu::Features::RG11B10UFLOAT_RENDERABLE;
        }
        // Opt-in native async compute: только явный флаг и реальная
        // dedicated compute-семья. Без флага — прежний request_device и
        // побайтно прежнее устройство; глобального backend-переключателя нет.
        if RuntimeKey::RtCache.enabled() || RuntimeKey::ShaderPipelineCache.enabled() {
            required_features |= adapter.features() & wgpu::Features::PIPELINE_CACHE;
        }
        // Optional deformable compute tiers; FP32 remains available on every device.
        required_features |= hybrid_refraction_features(&adapter);
        required_features |=
            adapter.features() & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP);
        // Native .gtex BC pools opt in only on BC-capable adapters. Devices
        // without this feature retain the existing RGBA8 sampling fallback.
        required_features |= adapter.features()
            & (wgpu::Features::TEXTURE_COMPRESSION_BC | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
        // Opt in to material descriptor indexing only when the complete
        // sampled-array feature pair and a useful binding budget are present.
        // Partial support must not break devices using the RGBA array fallback.
        let descriptor_indexing = wgpu::Features::TEXTURE_BINDING_ARRAY
            | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
        if adapter.features().contains(descriptor_indexing)
            && adapter.limits().max_binding_array_elements_per_shader_stage >= 8
            && adapter.limits().max_sampled_textures_per_shader_stage >= 48
        {
            required_features |= descriptor_indexing;
        }
        let descriptor = wgpu::DeviceDescriptor {
            label: Some("graphon device"),
            required_features,
            required_limits: desktop_limits(&adapter),
            ..Default::default()
        };
        let async_requested = async_compute_requested();
        let async_supported = adapter.async_compute_supported();
        let hardware_requested = RuntimeKey::HardwareRt.enabled();
        let native = if hardware_requested
            && adapter
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        {
            let native_descriptor = wgpu::DeviceDescriptor {
                label: Some("graphon native RT device"),
                required_features: required_features | wgpu::Features::EXPERIMENTAL_RAY_QUERY,
                required_limits: desktop_limits(&adapter),
                // Explicit user opt-in: wgpu ray queries are experimental.
                experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
                ..Default::default()
            };
            // Hardware ray query and dedicated compute are independent
            // opt-ins; prefer a device with both instead of silently losing
            // the physical compute queue when hardware RT is enabled.
            let requested = if async_requested && async_supported {
                match pollster::block_on(adapter.request_device_async_compute(&native_descriptor)) {
                    Ok(pair) => Ok(pair),
                    Err(error) => {
                        eprintln!("native RT + async compute unavailable: {error}; trying native RT on graphics");
                        pollster::block_on(adapter.request_device(&native_descriptor))
                    }
                }
            } else {
                pollster::block_on(adapter.request_device(&native_descriptor))
            };
            match requested {
                Ok(pair) => Some(pair),
                Err(error) => {
                    eprintln!("native RT unavailable: {error}");
                    None
                }
            }
        } else {
            None
        };
        let (device, queue) = if let Some(pair) = native {
            Ok(pair)
        } else if async_requested && async_supported {
            pollster::block_on(adapter.request_device_async_compute(&descriptor))
        } else {
            pollster::block_on(adapter.request_device(&descriptor))
        }
        .expect("не удалось создать логическое устройство");
        let compute_queue = device.compute_queue();
        let async_compute_unavailable = async_requested && compute_queue.is_none();
        // Mesh shaders in vendored wgpu 30.0.1 are experimental. A feature
        // advertised by a Vulkan/DX12 adapter is NOT equivalent to a working
        // renderer backend: all pass pipelines and device feature opt-in
        // must be verified before reporting the native path as active.
        let mesh_shader_adapter_supported = matches!(
            adapter_info.backend,
            wgpu::Backend::Vulkan | wgpu::Backend::Dx12
        ) && adapter
            .features()
            .contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER);
        let mesh_shader_fallback_reason = if !matches!(
            adapter_info.backend,
            wgpu::Backend::Vulkan | wgpu::Backend::Dx12
        ) {
            "backend_not_supported"
        } else if !mesh_shader_adapter_supported {
            "adapter_mesh_shader_feature_missing"
        } else if !device
            .features()
            .contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER)
        {
            "experimental_feature_not_enabled_on_device"
        } else {
            "native_pipeline_not_validated"
        };
        eprintln!(
            "mesh_shader_path_active=false mesh_shader_adapter_supported={} mesh_shader_fallback_reason={}",
            mesh_shader_adapter_supported,
            mesh_shader_fallback_reason,
        );

        let caps = surface.get_capabilities(&adapter);
        let format = pick_output_format(output_depth, &caps.formats);

        // Базовую конфигурацию (color_space, alpha_mode и пр.) берём
        // дефолтную от поверхности, затем фиксируем свои инварианты.
        let config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .expect("поверхность не поддерживает рендер в текстуру");
        let config = SurfaceConfiguration {
            format,
            // COPY_SRC — захват кадра фототестом теней (P/T → PNG в artifacts/).
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            present_mode: VSync::default().present_mode(&caps.present_modes),
            ..config
        };
        surface.configure(&device, &config);

        Self {
            device,
            queue,
            surface,
            config,
            adapter_info,
            present_modes: caps.present_modes,
            formats: caps.formats,
            light_buffer_format: pick_light_buffer_format(&adapter),
            compute_queue,
            async_compute_unavailable,
            mesh_shader_adapter_supported,
            mesh_shader_path_active: false,
            mesh_shader_fallback_reason,
        }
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

    /// Смена режима вертикальной синхронизации на живом свопчейне:
    /// configure() легален в любой момент кадра, пересоздавать ничего не
    /// нужно. Тот же режим — no-op (настройки мира применяются заново на
    /// каждой смене сцены). Возвращает фактически установленный PresentMode —
    /// фолбэк «Выкл»→Fifo виден вызывающему коду.
    pub fn set_vsync(&mut self, vsync: VSync) -> wgpu::PresentMode {
        let mode = vsync.present_mode(&self.present_modes);
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            self.surface.configure(&self.device, &self.config);
        }
        mode
    }

    /// Смена глубины цвета на живом свопчейне: пересборка format и
    /// configure() (как `set_vsync`). Возвращает фактически установленный
    /// формат — вызывающий код сверяет его с прежним: смена формата требует
    /// пересоздания таргетов/пост-пайплайнов рендера (target_format
    /// проброшен в их создание).
    pub fn set_output_depth(&mut self, depth: OutputDepth) -> TextureFormat {
        let format = pick_output_format(depth, &self.formats);
        if self.config.format != format {
            self.config.format = format;
            self.surface.configure(&self.device, &self.config);
        }
        format
    }

    /// Формат свопчейна (sRGB8 либо Rgb10a2Unorm по выбору `OutputDepth`).
    pub fn surface_format(&self) -> TextureFormat {
        self.config.format
    }

    /// Текущий кадр свопчейна. wgpu 30 возвращает статус-перечисление:
    /// `Success`/`Suboptimal` несут текстуру, остальные варианты — указание,
    /// что делать (см. draw() в graphon_app).
    pub fn acquire_frame(&self) -> CurrentSurfaceTexture {
        self.surface.get_current_texture()
    }

    /// Забираем тайминги до обработки статуса, пока retry не заменил свопчейн.
    pub fn acquire_frame_profiled(&self, profile: &mut AcquireProfile) -> CurrentSurfaceTexture {
        let start = std::time::Instant::now();
        let frame = self.acquire_frame();
        profile.call_ms += start.elapsed().as_secs_f32() * 1e3;
        profile.attempts += 1;
        profile.present_mode = self.config.present_mode;
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        if self.adapter_info.backend == wgpu::Backend::Vulkan {
            // SAFETY: the render thread owns acquire/reconfigure. Only consume
            // CPU timings under the swapchain lock, without touching raw handles.
            if let Some(timings) = unsafe { self.surface.as_hal::<wgpu::hal::api::Vulkan>() }
                .and_then(|surface| surface.take_native_acquire_timings())
            {
                profile.add_vulkan_attempt(timings);
            }
        }
        frame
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
            size: wgpu::Extent3d {
                width: self.config.width,
                height: self.config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIFO: wgpu::PresentMode = wgpu::PresentMode::Fifo;
    const IMMEDIATE: wgpu::PresentMode = wgpu::PresentMode::Immediate;
    const MAILBOX: wgpu::PresentMode = wgpu::PresentMode::Mailbox;

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    #[test]
    fn acquire_profile_sums_retries_and_distinguishes_skipped_waits() {
        use std::time::Duration;
        use wgpu::hal::vulkan::NativeAcquireTimings;

        let mut profile = AcquireProfile::default();
        assert_eq!(profile.previous_submission_wait_ms, None);
        profile.add_vulkan_attempt(NativeAcquireTimings {
            previous_submission_wait: Duration::ZERO,
            ..Default::default()
        });
        assert_eq!(profile.previous_submission_wait_ms, Some(0.0));
        assert_eq!(profile.acquire_next_image_ms, None);
        profile.add_vulkan_attempt(NativeAcquireTimings {
            previous_submission_wait: Duration::from_millis(1),
            acquire_next_image: Some(Duration::from_millis(2)),
            win32_fence_wait: None,
        });
        assert_eq!(profile.win32_fence_wait_ms, None);
        profile.add_vulkan_attempt(NativeAcquireTimings {
            previous_submission_wait: Duration::from_millis(2),
            acquire_next_image: Some(Duration::from_millis(3)),
            win32_fence_wait: Some(Duration::from_millis(4)),
        });
        assert_eq!(profile.previous_submission_wait_ms, Some(3.0));
        assert_eq!(profile.acquire_next_image_ms, Some(5.0));
        assert_eq!(profile.win32_fence_wait_ms, Some(4.0));
    }

    /// Fifo — единственный режим, гарантированный спецификацией wgpu:
    /// «Каждый vblank» и «Каждый второй» (пейсер) выбирают всегда его.
    #[test]
    fn fifo_backed_modes_always_pick_fifo() {
        let empty: [wgpu::PresentMode; 0] = [];
        assert_eq!(VSync::EveryVBlank.present_mode(&empty), FIFO);
        assert_eq!(VSync::HalfVBlank.present_mode(&empty), FIFO);
        let all = [FIFO, MAILBOX, IMMEDIATE];
        assert_eq!(VSync::EveryVBlank.present_mode(&all), FIFO);
        assert_eq!(VSync::HalfVBlank.present_mode(&all), FIFO);
    }

    /// «Выкл» ставит Immediate только если поверхность его поддерживает;
    /// иначе фолбэк на Fifo (отключить vsync нельзя).
    #[test]
    fn off_takes_immediate_only_when_supported() {
        let no_immediate = [FIFO, MAILBOX];
        assert_eq!(VSync::Off.present_mode(&no_immediate), FIFO);
        let with_immediate = [FIFO, IMMEDIATE];
        assert_eq!(VSync::Off.present_mode(&with_immediate), IMMEDIATE);
    }

    /// Ключи настройки — замкнутый набор: неизвестная строка возвращает
    /// None (применение оставляет текущее значение, как gi_mode).
    #[test]
    fn key_round_trip_and_unknown() {
        for v in [VSync::Off, VSync::EveryVBlank, VSync::HalfVBlank] {
            assert_eq!(VSync::from_key(v.key()), Some(v));
        }
        assert_eq!(VSync::from_key("adaptive"), None);
    }

    /// Auto/TenBit берут Rgb10a2Unorm, только если он есть в capabilities;
    /// иначе фолбэк на первый sRGB. Srgb8 игнорирует 10-битный формат.
    #[test]
    fn pick_output_format_prefers_rgb10a2_when_available() {
        let srgb = [TextureFormat::Bgra8UnormSrgb];
        assert_eq!(
            pick_output_format(OutputDepth::Auto, &srgb),
            TextureFormat::Bgra8UnormSrgb
        );
        assert_eq!(
            pick_output_format(OutputDepth::TenBit, &srgb),
            TextureFormat::Bgra8UnormSrgb
        );
        assert_eq!(
            pick_output_format(OutputDepth::Srgb8, &srgb),
            TextureFormat::Bgra8UnormSrgb
        );

        let with10 = [TextureFormat::Bgra8UnormSrgb, TextureFormat::Rgb10a2Unorm];
        assert_eq!(
            pick_output_format(OutputDepth::Auto, &with10),
            TextureFormat::Rgb10a2Unorm
        );
        assert_eq!(
            pick_output_format(OutputDepth::TenBit, &with10),
            TextureFormat::Rgb10a2Unorm
        );
        assert_eq!(
            pick_output_format(OutputDepth::Srgb8, &with10),
            TextureFormat::Bgra8UnormSrgb
        );
    }

    /// Ключи OutputDepth — замкнутый набор (аналог VSync).
    #[test]
    fn output_depth_key_round_trip() {
        for v in [OutputDepth::Auto, OutputDepth::TenBit, OutputDepth::Srgb8] {
            assert_eq!(OutputDepth::from_key(v.key()), Some(v));
        }
        assert_eq!(OutputDepth::from_key("hdr10"), None);
    }

    #[test]
    fn indirect_validation_is_opt_in_without_disabling_other_debug_checks() {
        let flags = wgpu::InstanceFlags::debugging();
        let default = indirect_validation_policy(flags, false);
        assert!(!default.contains(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL));
        assert!(default.contains(wgpu::InstanceFlags::DEBUG));
        assert!(default.contains(wgpu::InstanceFlags::VALIDATION));

        let explicit = indirect_validation_policy(flags, true);
        assert!(explicit.contains(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL));
    }
}
