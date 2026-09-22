//! Межкадровые ресурсы рендера: GBuffer-таргеты, теневой атлас, uniform-буферы,
//! пайплайны и бинд-группы. Пересоздаются только при изменении размера кадра.
//!
//! Раскладка uniform'ов зеркалит шейдеры (см. shaders/*.wgsl); размеры — константы
//! ниже, WGSL-структуры обязаны совпадать с ними побайтно.

use std::collections::HashMap;

use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, BlendComponent, BlendState, Buffer,
    BufferBindingType, BufferDescriptor, BufferSize, BufferUsages, ColorTargetState, ColorWrites,
    CompareFunction, DepthStencilState, Device, Extent3d, FilterMode, FragmentState,
    MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor,
    ShaderModuleDescriptor, ShaderSource, Texture, TextureDescriptor, TextureDimension,
    TextureFormat, TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor,
    TextureViewDimension, VertexState,
};

use crate::csm::SHADOW_ATLAS_SIZE;
use crate::draw_list::SHADOW_CASCADES;
use crate::passes::gbuffer as gbuffer_spec;
use crate::mesh::{self, GpuMesh, MeshId, vertex_layout};
use crate::snapshot::{MAX_DECALS, MAX_INSTANCES, MAX_POINT_LIGHTS};

/// Размер Frame-uniform (см. Frame в shaders/*.wgsl):
/// 4 mat4 + 9 vec4 + 4 mat4 (csm) + prev_view_proj + taa + fog vec4.
pub const FRAME_UNIFORM_SIZE: u64 = 768;
/// Uniform-массив точечного света: 32 × { vec4 pos_radius, vec4 color }.
pub const LIGHTS_UNIFORM_SIZE: u64 = (MAX_POINT_LIGHTS * 32) as u64;
/// Сетка кластеров света (фаза 3, приём Bevy): 16×16 экран × 16 слайсов глубины.
pub const CLUSTER_TILES: u32 = 16;
pub const CLUSTER_SLICES: u32 = 16;
/// Битмаски кластеров: u32 на кластер (до 32 огней).
pub const CLUSTER_BUFFER_SIZE: u64 =
    (CLUSTER_TILES * CLUSTER_TILES * CLUSTER_SLICES * 4) as u64;
/// Прокси сцены для GI-фолбэка: заголовок + до 64 сфер + до 64 OBB.
pub const GI_PROXY_BUFFER_SIZE: u64 = 8192;
/// Per-object uniform: model + normal_mat + albedo + params.
pub const OBJECT_UNIFORM_SIZE: u64 = 224;
/// Cascade view-proj: одна mat4.
pub const SHADOW_VP_SIZE: u64 = 64;
/// Декаль: model + inv_model + color_alpha.
pub const DECAL_UNIFORM_SIZE: u64 = 160;
/// Срезов по глубине в froxel-объёме тумана.
pub const FOG_SLICES: u32 = 64;
/// Экранных пикселей на фроксель по XY.
pub const FOG_TILE: u32 = 16;

fn shader(device: &Device, label: &str, src: &str) -> wgpu::ShaderModule {
    device.create_shader_module(ShaderModuleDescriptor {
        label: Some(label),
        source: ShaderSource::Wgsl(std::borrow::Cow::Borrowed(src)),
    })
}

fn uniform_buffer(device: &Device, label: &str, size: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn rt_texture(
    device: &Device,
    label: &str,
    format: TextureFormat,
    size: (u32, u32),
    extra_usage: TextureUsages,
) -> (Texture, TextureView) {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | extra_usage,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    (texture, view)
}

/// 3D-текстура froxel-объёма тумана.
fn fog_volume(device: &Device, size: (u32, u32)) -> (Texture, TextureView, (u32, u32, u32)) {
    let grid = (
        size.0.max(1).div_ceil(FOG_TILE),
        size.1.max(1).div_ceil(FOG_TILE),
        FOG_SLICES,
    );
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("fog volume"),
        size: Extent3d { width: grid.0, height: grid.1, depth_or_array_layers: grid.2 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D3,
        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D3),
        ..Default::default()
    });
    (texture, view, grid)
}

/// Цветные/depth таргеты кадра (пересоздаются при ресайзе).
pub struct RenderTargets {
    pub size: (u32, u32),
    pub light_buffer: TextureView,
    pub gbuffer0: TextureView,
    pub gbuffer1: TextureView,
    pub gbuffer2: TextureView,
    pub depth: TextureView,
    /// SSAO (R8).
    pub ssao: TextureView,
    /// Velocity (RG16F): NDC-дельта кадра, вход TAA.
    pub velocity: TextureView,
    /// Material Mask (R32U): биты юзерских пост-эффектов (Unigine).
    pub mask: TextureView,
    /// Сцена с SSR (вход тумана).
    pub reflect: TextureView,
    /// Косинус-иррадианс SSRTGI (¼ разрешения).
    pub gi: TextureView,
    /// Сцена с SSR + GI (вход тумана).
    pub gi_applied: TextureView,
    /// Результат композита после CAS (вход blit).
    pub sharpened: TextureView,
    /// Сцена с туманом — вход TAA.
    pub fogged: TextureView,
    /// TAA ping-pong (RGBA16F ×2).
    pub taa_a: TextureView,
    pub taa_b: TextureView,
    /// Промежуточный sRGB-таргет композита (читается blit-стадией).
    pub intermediate: TextureView,
    #[allow(dead_code)]
    keep_alive: Vec<Texture>,
}

impl RenderTargets {
    fn new(device: &Device, target_format: TextureFormat, size: (u32, u32)) -> Self {
        let mut keep_alive = Vec::with_capacity(10);
        let mut make = |label: &str, format: TextureFormat| {
            let (texture, view) =
                rt_texture(device, label, format, size, TextureUsages::empty());
            keep_alive.push(texture);
            view
        };
        let light_buffer = make("light buffer", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let gbuffer0 = make("gbuffer0", gbuffer_spec::GBUFFER_FORMATS[0]);
        let gbuffer1 = make("gbuffer1", gbuffer_spec::GBUFFER_FORMATS[1]);
        let gbuffer2 = make("gbuffer2", gbuffer_spec::GBUFFER_FORMATS[2]);
        let depth = make("depth", gbuffer_spec::DEPTH_FORMAT);
        let ssao = make("ssao", TextureFormat::R8Unorm);
        let velocity = make("velocity", gbuffer_spec::VELOCITY_FORMAT);
        let mask = make("material mask", TextureFormat::R32Uint);
        let reflect = make("reflect", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let fogged = make("fogged", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let taa_a = make("taa a", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let taa_b = make("taa b", gbuffer_spec::LIGHT_BUFFER_FORMAT);
        let intermediate = make("intermediate", target_format);
        let sharpened = make("sharpened", target_format);
        // GI: ¼-разрешение (замыкание make уже неактивно).
        let (gi, gi_applied) = {
            let (gi_tex, gi_view) = rt_texture(
                device,
                "gi irradiance",
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                (size.0.max(4) / 4, size.1.max(4) / 4),
                TextureUsages::empty(),
            );
            let (ap_tex, ap_view) = rt_texture(
                device,
                "gi applied",
                gbuffer_spec::LIGHT_BUFFER_FORMAT,
                size,
                TextureUsages::empty(),
            );
            keep_alive.push(gi_tex);
            keep_alive.push(ap_tex);
            (gi_view, ap_view)
        };
        Self {
            size,
            light_buffer,
            gbuffer0,
            gbuffer1,
            gbuffer2,
            depth,
            ssao,
            velocity,
            mask,
            reflect,
            gi,
            gi_applied,
            fogged,
            taa_a,
            taa_b,
            intermediate,
            sharpened,
            keep_alive,
        }
    }
}

/// Бинд-группы, зависящие от таргетов (пересоздаются вместе с ними).
struct RtGroups {
    light: BindGroup,
    sky: BindGroup,
    ssao: BindGroup,
    ssr: BindGroup,
    gi_trace: BindGroup,
    gi_apply: BindGroup,
    cas: BindGroup,
    /// Рассеяние тумана (compute → объём).
    fog_scatter: BindGroup,
    /// Интеграция тумана (LightBuffer → fogged).
    fog_apply: BindGroup,
    /// TAA с историей в A (выход в B); текущий кадр читает fogged.
    taa_a: BindGroup,
    /// TAA с историей в B (выход в A).
    taa_b: BindGroup,
    /// Композит читает выход TAA = B (пари 0).
    composite_a: BindGroup,
    /// Композит читает выход TAA = A (пари 1).
    composite_b: BindGroup,
    blit: BindGroup,
}

/// Лейауты для пересборки rt-групп.
struct RtLayouts<'a> {
    light: &'a BindGroupLayout,
    sky: &'a BindGroupLayout,
    composite: &'a BindGroupLayout,
    blit: &'a BindGroupLayout,
    ssao: &'a BindGroupLayout,
    taa: &'a BindGroupLayout,
    fog_scatter: &'a BindGroupLayout,
    fog_apply: &'a BindGroupLayout,
    ssr: &'a BindGroupLayout,
    gi_trace: &'a BindGroupLayout,
    gi_apply: &'a BindGroupLayout,
    cas: &'a BindGroupLayout,
}

pub struct FrameResources {
    // Лейауты (публичные используются тестами/расширениями).
    pub bgl_frame: BindGroupLayout,
    pub bgl_object: BindGroupLayout,
    #[allow(dead_code)]
    bgl_light: BindGroupLayout,
    bgl_sky: BindGroupLayout,
    bgl_composite: BindGroupLayout,
    bgl_blit: BindGroupLayout,
    bgl_ssao: BindGroupLayout,
    bgl_taa: BindGroupLayout,
    #[allow(dead_code)]
    #[allow(dead_code)]
    bgl_decal: BindGroupLayout, // используется decal_pipeline
    #[allow(dead_code)]
    bgl_fog_scatter: BindGroupLayout,
    bgl_fog_apply: BindGroupLayout,
    bgl_ssr: BindGroupLayout,
    bgl_gi_trace: BindGroupLayout,
    bgl_gi_apply: BindGroupLayout,
    bgl_cas: BindGroupLayout,

    pub shadow_pipeline: RenderPipeline,
    pub gbuffer_pipeline: RenderPipeline,
    pub light_pipeline: RenderPipeline,
    pub sky_pipeline: RenderPipeline,
    pub composite_pipeline: RenderPipeline,
    pub blit_pipeline: RenderPipeline,
    pub ssao_pipeline: RenderPipeline,
    pub taa_pipeline: RenderPipeline,
    pub decal_pipeline: RenderPipeline,
    pub fog_scatter_pipeline: wgpu::ComputePipeline,
    pub fog_apply_pipeline: RenderPipeline,
    pub ssr_pipeline: RenderPipeline,
    pub gi_trace_pipeline: RenderPipeline,
    pub gi_apply_pipeline: RenderPipeline,
    pub cas_pipeline: RenderPipeline,

    pub frame_buffer: Buffer,
    pub lights_buffer: Buffer,
    pub cluster_buffer: Buffer,
    pub gi_proxy_buffer: Buffer,
    frame_group: BindGroup,
    frame_group_compute: BindGroup,
    object_buffers: Vec<Buffer>,
    object_groups: Vec<BindGroup>,
    decal_buffers: Vec<Buffer>,
    decal_groups: Vec<BindGroup>,
    shadow_vp_buffers: Vec<Buffer>,
    shadow_vp_groups: Vec<BindGroup>,

    pub shadow_atlas: Texture,
    pub shadow_atlas_view: TextureView,

    pub fog_volume: Texture,
    pub fog_volume_view: TextureView,
    /// Сетка фрокселей (x, y, slices).
    pub fog_grid: (u32, u32, u32),

    pub meshes: HashMap<MeshId, GpuMesh>,
    pub linear_sampler: Sampler,
    pub comparison_sampler: Sampler,

    pub rt: RenderTargets,
    groups: RtGroups,
    target_format: TextureFormat,
}

impl FrameResources {
    pub fn new(device: &Device, target_format: TextureFormat, size: (u32, u32)) -> Self {
        // --- Лейауты -----------------------------------------------------
        let bgl_frame = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(FRAME_UNIFORM_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(LIGHTS_UNIFORM_SIZE),
                    },
                    count: None,
                },
                // Кластерные битмаски света; лишний для остальных шейдеров
                // биндинг в лейауте допустим (naga требует покрытия, не 1:1).
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(4),
                    },
                    count: None,
                },
            ],
        });

        // Тот же Frame-uniform для compute-стадий (fog scatter).
        let bgl_frame_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame compute"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(FRAME_UNIFORM_SIZE),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(LIGHTS_UNIFORM_SIZE),
                    },
                    count: None,
                },
            ],
        });

        let bgl_object = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl object"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(OBJECT_UNIFORM_SIZE),
                },
                count: None,
            }],
        });

        let bgl_shadow_vp = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow vp"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(SHADOW_VP_SIZE),
                },
                count: None,
            }],
        });

        let color_tex = |binding: u32, filterable: bool| BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let depth_tex = |binding: u32| BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let depth_tex_compute = |binding: u32| BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };

        let bgl_light = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl light pass"),
            entries: &[
                color_tex(0, true),
                color_tex(1, true),
                color_tex(2, true),
                depth_tex(3),
                depth_tex(4),
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Comparison),
                    count: None,
                },
                color_tex(7, true), // ssao
            ],
        });

        let bgl_sky = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sky"),
            entries: &[depth_tex(0)],
        });

        let bgl_composite = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl composite"),
            entries: &[
                color_tex(0, true),
                depth_tex(1),
                color_tex(2, true),
                color_tex(3, true),
                color_tex(4, true),
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                color_tex(6, true),  // ssao
                color_tex(7, true),  // velocity
                color_tex(9, true),  // gi (¼ res)
                BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Uint,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let bgl_blit = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl blit"),
            // группа 1: только текстура+сэмплер (uniform идёт группой 0)
            entries: &[
                color_tex(0, true),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_ssao = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssao"),
            entries: &[
                depth_tex(0),
                color_tex(1, true),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_taa = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl taa"),
            entries: &[
                color_tex(0, true),
                color_tex(1, true),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                depth_tex(3),
                color_tex(4, true), // velocity
            ],
        });

        let bgl_decal = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl decal"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(DECAL_UNIFORM_SIZE),
                },
                count: None,
            }],
        });

        let bgl_fog_scatter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog scatter"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        view_dimension: TextureViewDimension::D3,
                    },
                    count: None,
                },
                depth_tex_compute(1),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: BindingType::Sampler(SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });

        let bgl_fog_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog apply"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                depth_tex(2),
                color_tex(3, true),
            ],
        });

        let bgl_ssr = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr"),
            entries: &[
                color_tex(0, true), // scene (light_buffer)
                depth_tex(1),
                color_tex(2, true), // normal+rough
                color_tex(3, true), // metal/f0
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_cas = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl cas"),
            entries: &[
                color_tex(0, true),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bgl_gi_trace = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gi trace"),
            entries: &[
                color_tex(0, true), // scene (reflect)
                depth_tex(1),
                color_tex(2, true), // normal+rough
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });

        let bgl_gi_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gi apply"),
            entries: &[
                color_tex(0, true), // scene (reflect)
                color_tex(1, true), // gi ¼
                color_tex(2, true), // albedo
                depth_tex(3),
                BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        // --- Шейдеры и пайплайны -----------------------------------------
        let mesh_shader = shader(device, "mesh.wgsl", include_str!("../../../shaders/mesh.wgsl"));
        let shadow_shader =
            shader(device, "shadow.wgsl", include_str!("../../../shaders/shadow.wgsl"));
        let light_shader = shader(device, "light.wgsl", include_str!("../../../shaders/light.wgsl"));
        let sky_shader = shader(device, "sky.wgsl", include_str!("../../../shaders/sky.wgsl"));
        let composite_shader =
            shader(device, "composite.wgsl", include_str!("../../../shaders/composite.wgsl"));
        let blit_shader = shader(device, "blit.wgsl", include_str!("../../../shaders/blit.wgsl"));
        let ssao_shader = shader(device, "ssao.wgsl", include_str!("../../../shaders/ssao.wgsl"));
        let taa_shader = shader(device, "taa.wgsl", include_str!("../../../shaders/taa.wgsl"));
        let decal_shader =
            shader(device, "decal.wgsl", include_str!("../../../shaders/decal.wgsl"));
        let fog_scatter_shader =
            shader(device, "fog_scatter.wgsl", include_str!("../../../shaders/fog_scatter.wgsl"));
        let fog_apply_shader =
            shader(device, "fog_apply.wgsl", include_str!("../../../shaders/fog_apply.wgsl"));
        let ssr_shader = shader(device, "ssr.wgsl", include_str!("../../../shaders/ssr.wgsl"));
        let cas_shader = shader(device, "cas.wgsl", include_str!("../../../shaders/cas.wgsl"));
        let gi_trace_shader =
            shader(device, "gi_trace.wgsl", include_str!("../../../shaders/gi_trace.wgsl"));
        let gi_apply_shader =
            shader(device, "gi_apply.wgsl", include_str!("../../../shaders/gi_apply.wgsl"));

        let pl = |layouts: &[Option<&BindGroupLayout>]| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("pipeline layout"),
                bind_group_layouts: layouts,
                immediate_size: 0,
            })
        };
        fn fullscreen_vertex_state(module: &wgpu::ShaderModule) -> VertexState<'_> {
            VertexState {
                module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            }
        }

        let shadow_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow depth"),
            layout: Some(&pl(&[Some(&bgl_shadow_vp), Some(&bgl_object)])),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let gbuffer_targets: [Option<ColorTargetState>; 6] = [
            Some(ColorTargetState { format: gbuffer_spec::LIGHT_BUFFER_FORMAT, blend: None, write_mask: ColorWrites::ALL }),
            Some(ColorTargetState { format: gbuffer_spec::GBUFFER_FORMATS[0], blend: None, write_mask: ColorWrites::ALL }),
            Some(ColorTargetState { format: gbuffer_spec::GBUFFER_FORMATS[1], blend: None, write_mask: ColorWrites::ALL }),
            Some(ColorTargetState { format: gbuffer_spec::GBUFFER_FORMATS[2], blend: None, write_mask: ColorWrites::ALL }),
            Some(ColorTargetState { format: gbuffer_spec::VELOCITY_FORMAT, blend: None, write_mask: ColorWrites::ALL }),
            Some(ColorTargetState { format: TextureFormat::R32Uint, blend: None, write_mask: ColorWrites::ALL }),
        ];
        let gbuffer_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gbuffer"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_object)])),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_gbuffer"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Свет копится аддитивно в LightBuffer, где уже лежит emissive (Flax).
        let additive = BlendState {
            color: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let light_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("deferred light"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_light)])),
            vertex: fullscreen_vertex_state(&light_shader),
            fragment: Some(FragmentState {
                module: &light_shader,
                entry_point: Some("fs_deferred_light"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(additive),
                    write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let sky_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sky"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_sky)])),
            vertex: fullscreen_vertex_state(&sky_shader),
            fragment: Some(FragmentState {
                module: &sky_shader,
                entry_point: Some("fs_sky"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let composite_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("post composite"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_composite)])),
            vertex: fullscreen_vertex_state(&composite_shader),
            fragment: Some(FragmentState {
                module: &composite_shader,
                entry_point: Some("fs_composite"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let blit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("blit copy"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_blit)])),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let ssao_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ssao"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_ssao)])),
            vertex: fullscreen_vertex_state(&ssao_shader),
            fragment: Some(FragmentState {
                module: &ssao_shader,
                entry_point: Some("fs_ssao"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: ColorWrites::RED,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let taa_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("taa resolve"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_taa)])),
            vertex: fullscreen_vertex_state(&taa_shader),
            fragment: Some(FragmentState {
                module: &taa_shader,
                entry_point: Some("fs_taa"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Декаль: blend по альфе в GBuffer0, остальные MRT не трогает.
        let decal_alpha = BlendState {
            color: BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let decal_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("decals"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_decal)])),
            vertex: VertexState {
                module: &decal_shader,
                entry_point: Some("vs_decal"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &decal_shader,
                entry_point: Some("fs_decal"),
                targets: &[
                    // MRT0 light_buffer — декали его не пишут, но пасс связан
                    // с 6-таргетным фреймбуфером.
                    Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[0],
                        blend: Some(decal_alpha),
                        write_mask: ColorWrites::ALL,
                    }),
                    // gbuffer1: мокрые нормали (RG) + roughness (B), lerp по альфе.
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[1],
                        blend: Some(decal_alpha),
                        write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[2],
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::VELOCITY_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    // Material Mask: uint-таргет без блендинга — пишем бит поверх.
                    Some(ColorTargetState {
                        format: TextureFormat::R32Uint,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let fog_scatter_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("fog scatter"),
                layout: Some(&pl(&[Some(&bgl_frame_compute), Some(&bgl_fog_scatter)])),
                module: &fog_scatter_shader,
                entry_point: Some("cs_froxel"),
                compilation_options: Default::default(),
                cache: None,
            });

        let fog_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fog apply"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_fog_apply)])),
            vertex: fullscreen_vertex_state(&fog_apply_shader),
            fragment: Some(FragmentState {
                module: &fog_apply_shader,
                entry_point: Some("fs_fog_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let ssr_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ssr"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_ssr)])),
            vertex: fullscreen_vertex_state(&ssr_shader),
            fragment: Some(FragmentState {
                module: &ssr_shader,
                entry_point: Some("fs_ssr"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let cas_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("cas"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_cas)])),
            vertex: fullscreen_vertex_state(&cas_shader),
            fragment: Some(FragmentState {
                module: &cas_shader,
                entry_point: Some("fs_cas"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let gi_trace_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gi trace"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_gi_trace)])),
            vertex: fullscreen_vertex_state(&gi_trace_shader),
            fragment: Some(FragmentState {
                module: &gi_trace_shader,
                entry_point: Some("fs_gi_trace"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let gi_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gi apply"),
            layout: Some(&pl(&[Some(&bgl_frame), Some(&bgl_gi_apply)])),
            vertex: fullscreen_vertex_state(&gi_apply_shader),
            fragment: Some(FragmentState {
                module: &gi_apply_shader,
                entry_point: Some("fs_gi_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // --- Uniform-буферы и группы --------------------------------------
        let frame_buffer = uniform_buffer(device, "frame uniform", FRAME_UNIFORM_SIZE);
        let lights_buffer = uniform_buffer(device, "lights uniform", LIGHTS_UNIFORM_SIZE);
        let cluster_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("light clusters"),
            size: CLUSTER_BUFFER_SIZE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gi_proxy_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("gi proxies"),
            size: GI_PROXY_BUFFER_SIZE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group"),
            layout: &bgl_frame,
            entries: &[
                BindGroupEntry { binding: 0, resource: frame_buffer.as_entire_binding() },
                BindGroupEntry { binding: 1, resource: lights_buffer.as_entire_binding() },
                BindGroupEntry { binding: 2, resource: cluster_buffer.as_entire_binding() },
            ],
        });
        let frame_group_compute = device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group compute"),
            layout: &bgl_frame_compute,
            entries: &[
                BindGroupEntry { binding: 0, resource: frame_buffer.as_entire_binding() },
                BindGroupEntry { binding: 1, resource: lights_buffer.as_entire_binding() },
            ],
        });

        let object_buffers: Vec<Buffer> = (0..MAX_INSTANCES)
            .map(|i| uniform_buffer(device, &format!("object {i}"), OBJECT_UNIFORM_SIZE))
            .collect();
        let object_groups: Vec<BindGroup> = object_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some(&format!("object group {i}")),
                    layout: &bgl_object,
                    entries: &[BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
                })
            })
            .collect();

        let shadow_vp_buffers: Vec<Buffer> = (0..SHADOW_CASCADES)
            .map(|i| uniform_buffer(device, &format!("cascade vp {i}"), SHADOW_VP_SIZE))
            .collect();
        let shadow_vp_groups: Vec<BindGroup> = shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some(&format!("cascade vp group {i}")),
                    layout: &bgl_shadow_vp,
                    entries: &[BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
                })
            })
            .collect();

        let decal_buffers: Vec<Buffer> = (0..MAX_DECALS)
            .map(|i| uniform_buffer(device, &format!("decal {i}"), DECAL_UNIFORM_SIZE))
            .collect();
        let decal_groups: Vec<BindGroup> = decal_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some(&format!("decal group {i}")),
                    layout: &bgl_decal,
                    entries: &[BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() }],
                })
            })
            .collect();

        // --- Тени, геометрия, сэмплеры ------------------------------------
        let (shadow_atlas, shadow_atlas_view) = rt_texture(
            device,
            "shadow atlas",
            gbuffer_spec::DEPTH_FORMAT,
            (SHADOW_ATLAS_SIZE, SHADOW_ATLAS_SIZE),
            TextureUsages::COPY_SRC, // диагностика: дамп атласа
        );
        let (fog_volume, fog_volume_view, fog_grid) = fog_volume(device, size);

        let meshes: HashMap<MeshId, GpuMesh> = mesh::MESHES
            .iter()
            .map(|&id| {
                let cpu = mesh::cpu_mesh(id);
                (id, cpu.build(device, &format!("mesh {id:?}")))
            })
            .collect();

        let linear_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("linear"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let comparison_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("shadow comparison"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            compare: Some(CompareFunction::Less),
            ..Default::default()
        });

        let rt = RenderTargets::new(device, target_format, size);
        let groups = Self::build_rt_groups(
            device,
            &rt,
            &shadow_atlas_view,
            &fog_volume_view,
            &gi_proxy_buffer,
            RtLayouts {
                light: &bgl_light,
                sky: &bgl_sky,
                composite: &bgl_composite,
                blit: &bgl_blit,
                ssao: &bgl_ssao,
                taa: &bgl_taa,
                fog_scatter: &bgl_fog_scatter,
                fog_apply: &bgl_fog_apply,
                ssr: &bgl_ssr,
                gi_trace: &bgl_gi_trace,
                gi_apply: &bgl_gi_apply,
                cas: &bgl_cas,
            },
            (&linear_sampler, &comparison_sampler),
        );

        Self {
            bgl_frame,
            bgl_object,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_ssao,
            bgl_taa,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_gi_trace,
            bgl_gi_apply,
            bgl_cas,
            shadow_pipeline,
            gbuffer_pipeline,
            light_pipeline,
            sky_pipeline,
            composite_pipeline,
            blit_pipeline,
            ssao_pipeline,
            taa_pipeline,
            decal_pipeline,
            fog_scatter_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            gi_trace_pipeline,
            gi_apply_pipeline,
            cas_pipeline,
            frame_buffer,
            lights_buffer,
            cluster_buffer,
            gi_proxy_buffer,
            frame_group,
            frame_group_compute,
            object_buffers,
            object_groups,
            decal_buffers,
            decal_groups,
            shadow_vp_buffers,
            shadow_vp_groups,
            shadow_atlas,
            shadow_atlas_view,
            fog_volume,
            fog_volume_view,
            fog_grid,
            meshes,
            linear_sampler,
            comparison_sampler,
            rt,
            groups,
            target_format,
        }
    }

    fn build_rt_groups(
        device: &Device,
        rt: &RenderTargets,
        atlas: &TextureView,
        fog_volume_view: &TextureView,
        gi_proxy: &Buffer,
        layouts: RtLayouts<'_>,
        samplers: (&Sampler, &Sampler),
    ) -> RtGroups {
        let RtLayouts {
            light,
            sky,
            composite,
            blit,
            ssao,
            taa,
            fog_scatter,
            fog_apply,
            ssr,
            gi_trace,
            gi_apply,
            cas,
        } = layouts;
        let (linear, comparison) = samplers;
        fn tex(view: &TextureView) -> BindingResource<'_> {
            BindingResource::TextureView(view)
        }

        let light = device.create_bind_group(&BindGroupDescriptor {
            label: Some("light pass group"),
            layout: light,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.gbuffer0) },
                BindGroupEntry { binding: 1, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 2, resource: tex(&rt.gbuffer2) },
                BindGroupEntry { binding: 3, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 4, resource: tex(atlas) },
                BindGroupEntry { binding: 5, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 6, resource: BindingResource::Sampler(comparison) },
                BindGroupEntry { binding: 7, resource: tex(&rt.ssao) },
            ],
        });
        let sky = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sky group"),
            layout: sky,
            entries: &[BindGroupEntry { binding: 0, resource: tex(&rt.depth) }],
        });
        let ssao = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssao group"),
            layout: ssao,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 1, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
            ],
        });
        let fog_scatter = device.create_bind_group(&BindGroupDescriptor {
            label: Some("fog scatter group"),
            layout: fog_scatter,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(fog_volume_view),
                },
                BindGroupEntry { binding: 1, resource: tex(atlas) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(comparison) },
            ],
        });
        let fog_apply = device.create_bind_group(&BindGroupDescriptor {
            label: Some("fog apply group"),
            layout: fog_apply,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(fog_volume_view) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 2, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 3, resource: tex(&rt.gi_applied) },
            ],
        });
        let ssr = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr group"),
            layout: ssr,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.light_buffer) },
                BindGroupEntry { binding: 1, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 2, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 3, resource: tex(&rt.gbuffer2) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(linear) },
            ],
        });
        let gi_trace = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi trace group"),
            layout: gi_trace,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.reflect) },
                BindGroupEntry { binding: 1, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 2, resource: tex(&rt.gbuffer1) },
                BindGroupEntry { binding: 3, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 4, resource: BindingResource::Buffer(gi_proxy.as_entire_buffer_binding()) },
            ],
        });
        let gi_apply = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi apply group"),
            layout: gi_apply,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.reflect) },
                BindGroupEntry { binding: 1, resource: tex(&rt.gi) },
                BindGroupEntry { binding: 2, resource: tex(&rt.gbuffer0) },
                BindGroupEntry { binding: 3, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 4, resource: BindingResource::Sampler(linear) },
            ],
        });
        let cas = device.create_bind_group(&BindGroupDescriptor {
            label: Some("cas group"),
            layout: cas,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.intermediate) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
            ],
        });
        let taa_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("taa group a→b"),
            layout: taa,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.fogged) },
                BindGroupEntry { binding: 1, resource: tex(&rt.taa_a) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 3, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 4, resource: tex(&rt.velocity) },
            ],
        });
        let taa_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("taa group b→a"),
            layout: taa,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.fogged) },
                BindGroupEntry { binding: 1, resource: tex(&rt.taa_b) },
                BindGroupEntry { binding: 2, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 3, resource: tex(&rt.depth) },
                BindGroupEntry { binding: 4, resource: tex(&rt.velocity) },
            ],
        });
        #[allow(clippy::too_many_arguments)]
        fn composite_entry<'a>(
            view: &'a TextureView,
            ssao: &'a TextureView,
            velocity: &'a TextureView,
            gi: &'a TextureView,
            mask: &'a TextureView,
            depth: &'a TextureView,
            g0: &'a TextureView,
            g1: &'a TextureView,
            g2: &'a TextureView,
            linear: &'a Sampler,
        ) -> Vec<BindGroupEntry<'a>> {
            vec![
                BindGroupEntry { binding: 0, resource: tex(view) },
                BindGroupEntry { binding: 1, resource: tex(depth) },
                BindGroupEntry { binding: 2, resource: tex(g0) },
                BindGroupEntry { binding: 3, resource: tex(g1) },
                BindGroupEntry { binding: 4, resource: tex(g2) },
                BindGroupEntry { binding: 5, resource: BindingResource::Sampler(linear) },
                BindGroupEntry { binding: 6, resource: tex(ssao) },
                BindGroupEntry { binding: 7, resource: tex(velocity) },
                BindGroupEntry { binding: 9, resource: tex(gi) },
                BindGroupEntry { binding: 8, resource: tex(mask) },
            ]
        }
        let composite_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("composite group (taa=out b)"),
            layout: composite,
            entries: &composite_entry(
                &rt.taa_b,
                &rt.ssao,
                &rt.velocity,
                &rt.gi,
                &rt.mask,
                &rt.depth,
                &rt.gbuffer0,
                &rt.gbuffer1,
                &rt.gbuffer2,
                linear,
            ),
        });
        let composite_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("composite group (taa=out a)"),
            layout: composite,
            entries: &composite_entry(
                &rt.taa_a,
                &rt.ssao,
                &rt.velocity,
                &rt.gi,
                &rt.mask,
                &rt.depth,
                &rt.gbuffer0,
                &rt.gbuffer1,
                &rt.gbuffer2,
                linear,
            ),
        });
        let blit = device.create_bind_group(&BindGroupDescriptor {
            label: Some("blit group"),
            layout: blit,
            entries: &[
                BindGroupEntry { binding: 0, resource: tex(&rt.sharpened) },
                BindGroupEntry { binding: 1, resource: BindingResource::Sampler(linear) },
            ],
        });
        RtGroups {
            light,
            sky,
            ssao,
            ssr,
            gi_trace,
            gi_apply,
            cas,
            fog_scatter,
            fog_apply,
            taa_a,
            taa_b,
            composite_a,
            composite_b,
            blit,
        }
    }

    /// Пересоздаёт таргеты, если размер кадра изменился.
    pub fn ensure_size(&mut self, device: &Device, size: (u32, u32)) {
        if self.rt.size != size {
            self.rt = RenderTargets::new(device, self.target_format, size);
            let (vol, view, grid) = fog_volume(device, size);
            self.fog_volume = vol;
            self.fog_volume_view = view;
            self.fog_grid = grid;
            self.groups = Self::build_rt_groups(
                device,
                &self.rt,
                &self.shadow_atlas_view,
                &self.fog_volume_view,
                &self.gi_proxy_buffer,
                RtLayouts {
                    light: &self.bgl_light,
                    sky: &self.bgl_sky,
                    composite: &self.bgl_composite,
                    blit: &self.bgl_blit,
                    ssao: &self.bgl_ssao,
                    taa: &self.bgl_taa,
                    fog_scatter: &self.bgl_fog_scatter,
                    fog_apply: &self.bgl_fog_apply,
                    ssr: &self.bgl_ssr,
                    gi_trace: &self.bgl_gi_trace,
                    gi_apply: &self.bgl_gi_apply,
                    cas: &self.bgl_cas,
                },
                (&self.linear_sampler, &self.comparison_sampler),
            );
        }
    }

    pub fn frame_group(&self) -> &BindGroup {
        &self.frame_group
    }

    /// Frame-группа с compute-видимостью (fog scatter).
    pub fn frame_group_compute(&self) -> &BindGroup {
        &self.frame_group_compute
    }

    pub fn object(&self, index: usize) -> &BindGroup {
        &self.object_groups[index]
    }

    pub fn object_buffer(&self, index: usize) -> &Buffer {
        &self.object_buffers[index]
    }

    pub fn shadow_vp(&self, cascade: usize) -> (&BindGroup, &Buffer) {
        (&self.shadow_vp_groups[cascade], &self.shadow_vp_buffers[cascade])
    }

    pub fn decal(&self, index: usize) -> &BindGroup {
        &self.decal_groups[index]
    }

    pub fn decal_buffer(&self, index: usize) -> &Buffer {
        &self.decal_buffers[index]
    }

    pub fn fog_scatter_group(&self) -> &BindGroup {
        &self.groups.fog_scatter
    }

    pub fn fog_apply_group(&self) -> &BindGroup {
        &self.groups.fog_apply
    }

    pub fn ssr_group(&self) -> &BindGroup {
        &self.groups.ssr
    }

    pub fn gi_trace_group(&self) -> &BindGroup {
        &self.groups.gi_trace
    }

    pub fn gi_apply_group(&self) -> &BindGroup {
        &self.groups.gi_apply
    }

    pub fn cas_group(&self) -> &BindGroup {
        &self.groups.cas
    }

    /// Теневой атлас (диагностика).
    pub fn shadow_atlas_texture(&self) -> &Texture {
        &self.shadow_atlas
    }

    pub fn light_group(&self) -> &BindGroup {
        &self.groups.light
    }

    pub fn sky_group(&self) -> &BindGroup {
        &self.groups.sky
    }

    pub fn ssao_group(&self) -> &BindGroup {
        &self.groups.ssao
    }

    /// TAA-группа по паритету кадра: 0 — история A (выход B), 1 — наоборот.
    pub fn taa_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.taa_a
        } else {
            &self.groups.taa_b
        }
    }

    /// View-выход TAA по паритету (совпадает с тем, что читает композит).
    pub fn taa_out_view(&self, parity: u32) -> &TextureView {
        if parity.is_multiple_of(2) {
            &self.rt.taa_b
        } else {
            &self.rt.taa_a
        }
    }

    /// Композит-группа по паритету (читает выход TAA этого кадра).
    pub fn composite_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.composite_a
        } else {
            &self.groups.composite_b
        }
    }

    pub fn blit_group(&self) -> &BindGroup {
        &self.groups.blit
    }
}
