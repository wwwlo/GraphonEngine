//! Межкадровые ресурсы рендера: GBuffer-таргеты, теневой атлас, uniform-буферы,
//! пайплайны и бинд-группы. Пересоздаются только при изменении размера кадра.
//!
//! Раскладка uniform'ов зеркалит шейдеры (см. shaders/*.wgsl); размеры — константы
//! ниже, WGSL-структуры обязаны совпадать с ними побайтно.

use std::collections::HashMap;

use wgpu::{
    AddressMode, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, BlendComponent,
    BlendFactor, BlendOperation, BlendState, Buffer, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferSize, BufferUsages, ColorTargetState, ColorWrites, CompareFunction,
    ComputePipeline, ComputePipelineDescriptor, DepthStencilState, Device, Extent3d, Face,
    FilterMode, FragmentState, MultisampleState, Origin3d, PipelineLayoutDescriptor,
    PrimitiveState, PrimitiveTopology, Queue, RenderPipeline, RenderPipelineDescriptor, Sampler,
    SamplerBindingType, SamplerDescriptor, ShaderModuleDescriptor, ShaderSource, ShaderStages,
    TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect, TextureDescriptor,
    TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDescriptor, TextureViewDimension, VertexAttribute, VertexBufferLayout, VertexFormat,
    VertexState, VertexStepMode,
};

use crate::csm::{POINT_FACE_TOTAL, POINT_SHADOW_ATLAS_SIZE};
use crate::draw_list::SHADOW_CASCADES;
use crate::mesh::{skin_layout, vertex_layout, CpuMesh, GpuMesh, MeshId, MeshLibrary};
use crate::passes::gbuffer as gbuffer_spec;
use crate::shader_graph::{SgKind, ShaderGraph};
use crate::shader_graph_universal::free_source;
use crate::snapshot::{
    FrameFnSource, InstanceSnapshot, SgFnGraph, SgFrameGraph, INITIAL_INSTANCE_CAPACITY,
    MAX_DECALS, MAX_POINT_LIGHTS,
};
mod bgl_specs;
pub(crate) mod blue_noise;
mod contact_filter;
mod contact_rt_queue;
mod contact_shadows;
mod contact_vgsf;
pub(crate) mod shadow_denoiser;
mod shadow_denoiser_debug;
mod shadow_denoiser_spatial;
mod shadow_local;
mod shadow_penumbra;
mod shadow_tiles;
use bgl_specs::*;

pub(crate) mod decal_graph;
mod depth_bounds;
pub mod directional_sh;
mod directional_sh_apply;
pub mod directional_sh_spatial;
mod directional_sh_temporal;
pub(crate) mod dither_camera;
mod dither_spatial;
mod ensure;
mod native_material_shader;
use native_material_shader::{native_material_source, NativeMaterialPass};
pub(crate) mod fog_spatial;
mod frame_init;
mod frame_types;
mod getters;
pub use getters::MaterialTextureMemory;
mod groups;
/// Размер Frame-uniform (см. Frame в shaders/*.wgsl):
/// 4 mat4 + 9 vec4 + 4 mat4 (csm) + prev_view_proj + taa + fog + post +
/// shadows + pt_temporal + sky + gi_accum + shadow_params + gtao + viewport.
// === этап R2: механический вынос без изменения логики ===
mod layout;
mod occlusion_hiz;
pub mod physical_texture_pools;
pub mod texture_descriptor_table;
use physical_texture_pools::PhysicalTexturePools;
pub use physical_texture_pools::{PhysicalTextureLocation, TextureRole};
use texture_descriptor_table::GpuTextureDescriptorTable;
pub use texture_descriptor_table::{DescriptorSyncStats, GpuTextureDescriptor};
mod ray_cache;
mod ray_pipeline;
mod render_targets;
pub(crate) mod sh_adaptive;
pub(crate) mod signal_spatial;
pub use ray_pipeline::RayPipeline;
use ray_pipeline::RayShader;
mod sss;
#[cfg(test)]
mod tests;
mod volume;
pub(crate) use contact_shadows::ContactShadows;
pub(crate) use sss::SssDiffusion;

pub(crate) use frame_types::TessGpuState;
use frame_types::*;
pub use frame_types::{FrameResources, SgFreeComputePass, SgFreeLightPass};
pub(crate) use frame_types::{
    GraphDraw, MaterialPassDraw, MaterialPassVariant, SurfaceVariant, DEFAULT_PIPELINE_VARIANT,
    WHOLE_MESH_SECTION,
};
pub(crate) use layout::SG_PARAMS_PAGE_BYTES;
pub use layout::*;
pub use render_targets::RenderTargets;
pub(crate) use volume::{prepare_volume_runtime, VolumeRuntime};

// Начальная ёмкость SH-атласа проб (этап R2: константа переехала из layout.rs вместе с использованием).
const PROBE_SH_INITIAL: u64 = 4096;

/// Модули, доступные шейдерам для `#import "имя.wgsl"` (имя → исходник).
/// Общие структуры/функции живут в shaders/common.wgsl; здесь они лишь
/// вкомпиливаются в бинарник — wgpu не имеет своего include-механизма.
/// pub(crate): universal-импортёр (SG20a) раскрывает импорты с картой
/// смещений строк — ошибки lowering указывают строки ИСХОДНИКА.
pub(crate) const SHADER_MODULES: &[(&str, &str)] = &[
    ("common.wgsl", include_str!("../../../shaders/common.wgsl")),
    (
        "contact_lighting.wgsl",
        include_str!("../../../shaders/contact_lighting.wgsl"),
    ),
    (
        "csm_visibility.wgsl",
        include_str!("../../../shaders/csm_visibility.wgsl"),
    ),
    (
        "contact_sampling.wgsl",
        include_str!("../../../shaders/contact_sampling.wgsl"),
    ),
    (
        "alpha_hash.wgsl",
        include_str!("../../../shaders/alpha_hash.wgsl"),
    ),
    (
        "objects.wgsl",
        include_str!("../../../shaders/objects.wgsl"),
    ),
    ("morph.wgsl", include_str!("../../../shaders/morph.wgsl")),
    (
        "triangle_intersect.wgsl",
        include_str!("../../../shaders/triangle_intersect.wgsl"),
    ),
    (
        "proxies.wgsl",
        include_str!("../../../shaders/proxies.wgsl"),
    ),
    (
        "proxy_shading.wgsl",
        include_str!("../../../shaders/proxy_shading.wgsl"),
    ),
    (
        "triangle_query.wgsl",
        include_str!("../../../shaders/triangle_query.wgsl"),
    ),
    (
        "triangle_wide_query.wgsl",
        include_str!("../../../shaders/triangle_wide_query.wgsl"),
    ),
    ("probes.wgsl", include_str!("../../../shaders/probes.wgsl")),
    (
        "probe_sampling.wgsl",
        include_str!("../../../shaders/probe_sampling.wgsl"),
    ),
    (
        "gi_sh_hybrid.wgsl",
        include_str!("../../../shaders/gi_sh_hybrid.wgsl"),
    ),
    (
        "spherical_harmonics.wgsl",
        include_str!("../../../shaders/spherical_harmonics.wgsl"),
    ),
    (
        "gi_sh_mrt.wgsl",
        include_str!("../../../shaders/gi_sh_mrt.wgsl"),
    ),
    (
        "gi_sh_gather.wgsl",
        include_str!("../../../shaders/gi_sh_gather.wgsl"),
    ),
    (
        "gi_sh_resolve.wgsl",
        include_str!("../../../shaders/gi_sh_resolve.wgsl"),
    ),
    (
        "gi_sh_sampling.wgsl",
        include_str!("../../../shaders/gi_sh_sampling.wgsl"),
    ),
    (
        "denoise_common.wgsl",
        include_str!("../../../shaders/denoise_common.wgsl"),
    ),
    (
        "shading.wgsl",
        include_str!("../../../shaders/shading.wgsl"),
    ),
];

/// Разрешает директивы `#import "имя.wgsl"`: подставляет текст модуля вместо
/// строки директивы. Include-once — повторный импорт того же файла
/// пропускается (это же разрывает циклы). Раскрытие рекурсивное.
pub(crate) fn resolve_imports(src: &str) -> String {
    try_resolve_imports(src).unwrap_or_else(|e| panic!("shader #import: {e}"))
}

/// Не-паникующий вариант для пользовательских входов (SG16): рукописный
/// шейдер с неизвестным `#import` — ошибка валидации, а не падение кадра.
pub(crate) fn try_resolve_imports(src: &str) -> Result<String, String> {
    let mut out = String::with_capacity(src.len() * 2);
    try_expand_imports(src, &mut out, &mut std::collections::HashSet::new(), true)?;
    Ok(out)
}

fn try_expand_imports(
    src: &str,
    out: &mut String,
    seen: &mut std::collections::HashSet<&'static str>,
    triangles: bool,
) -> Result<(), String> {
    for line in src.lines() {
        let Some(name) = line.trim_start().strip_prefix("#import ") else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        let name = name.trim().trim_matches('"');
        let Some((module_name, module_src)) = SHADER_MODULES.iter().find(|(n, _)| *n == name)
        else {
            return Err(format!(
                "неизвестный модуль {name:?} (доступны common/objects/proxies)"
            ));
        };
        if seen.insert(module_name) {
            if !triangles && *module_name == "triangle_query.wgsl" {
                let (abi, _) = module_src
                    .split_once("//%RT_QUERY_IMPLEMENTATION%")
                    .expect("triangle query ABI marker");
                try_expand_imports(abi, out, seen, triangles)?;
                out.push_str(include_str!("../../../shaders/triangle_query_proxy.wgsl"));
                out.push('\n');
            } else {
                try_expand_imports(module_src, out, seen, triangles)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn resolve_ray_source(src: &str, triangles: bool) -> String {
    let mut out = String::new();
    try_expand_imports(
        src,
        &mut out,
        &mut std::collections::HashSet::new(),
        triangles,
    )
    .unwrap_or_else(|error| panic!("RT shader #import: {error}"));
    if triangles && crate::raytracing::wide_bvh_width() == 2 {
        // Preserve the smaller private traversal stack and eliminate the
        // wide branch on default BVH2 pipelines. Cache keys hash the source.
        out = out
            .replace(
                "const RT_WIDE_ENABLED: bool = true;",
                "const RT_WIDE_ENABLED: bool = false;",
            )
            .replace(
                "const RT_STACK_SIZE: u32 = 80u;",
                "const RT_STACK_SIZE: u32 = 32u;",
            );
    }
    out
}

pub(crate) fn native_ray_source(src: String) -> String {
    format!("enable wgpu_ray_query;\n{}", src
        .replace("//%RT_NATIVE_MODULE%", include_str!("../../../shaders/triangle_hardware.wgsl"))
        .replace("//%RT_NATIVE_DISPATCH%", "if (rt_enabled() && rt_native_map[0].x == 1u) { return rt_hardware_trace(ray, any_hit); }"))
}

pub(crate) fn ray_material_source(device: &Device, source: String) -> String {
    native_material_source(device, source, NativeMaterialPass::Frame)
}

fn shader(device: &Device, label: &str, src: &str) -> wgpu::ShaderModule {
    let resolved = resolve_imports(src);
    let resolved = if crate::raytracing::wide_bvh_width() == 2 {
        resolved
            .replace(
                "const RT_WIDE_ENABLED: bool = true;",
                "const RT_WIDE_ENABLED: bool = false;",
            )
            .replace(
                "const RT_STACK_SIZE: u32 = 80u;",
                "const RT_STACK_SIZE: u32 = 32u;",
            )
    } else {
        resolved
    };
    let resolved = if crate::raytracing::hardware::available(device)
        && resolved.contains("//%RT_NATIVE_MODULE%")
    {
        native_ray_source(resolved)
    } else {
        resolved
    };
    let native_pass = match label {
        _ if resolved.contains("fn rt_texture_lod(") => Some(NativeMaterialPass::Frame),
        "mesh.wgsl"
        | "mesh_forward.wgsl"
        | "mesh opaque forward geometry fill"
        | "decal.wgsl"
        | "glass.wgsl"
        | "particles.wgsl"
        | "debug_override.wgsl" => Some(NativeMaterialPass::Frame),
        "shadow.wgsl" | "sg_shadow.wgsl" | "particles_shadow.wgsl" => {
            Some(NativeMaterialPass::Shadow)
        }
        _ => None,
    };
    let resolved = if let Some(pass) = native_pass {
        native_material_source(device, resolved, pass)
    } else {
        resolved
    };
    device.create_shader_module(ShaderModuleDescriptor {
        label: Some(label),
        source: ShaderSource::Wgsl(std::borrow::Cow::Owned(resolved)),
    })
}

/// Синхронный сбор ошибки error scope (SG16, compile_raw_variant). Валидация
/// wgpu происходит на create_* сразу, так что future готов на первом опросе;
/// Pending — добираем device.poll. Не дождались — None: остаётся страховка
/// статических проверок shader_code.
pub(crate) fn captured_validation_error(
    device: &Device,
    guard: wgpu::ErrorScopeGuard,
) -> Option<String> {
    use std::future::Future;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};
    struct NoopWake;
    impl Wake for NoopWake {
        fn wake(self: Arc<Self>) {}
    }
    let waker = Waker::from(Arc::new(NoopWake));
    let mut future = Box::pin(guard.pop());
    let mut cx = Context::from_waker(&waker);
    for _ in 0..2 {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(error) => return error.map(|e| e.to_string()),
            Poll::Pending => {
                let _ = device.poll(wgpu::PollType::Poll);
            }
        }
    }
    None
}

/// Начальное состояние автоэкспозиции: adapted = 1.0 (нейтраль первого кадра).
fn exposure_buffer_mapped_init(buffer: &Buffer) {
    let mut data = buffer.get_mapped_range_mut(0..16).unwrap();
    data.copy_from_slice(&[1.0f32.to_ne_bytes(), [0; 4], [0; 4], [0; 4]].concat());
    drop(data);
    buffer.unmap();
}

fn uniform_buffer(device: &Device, label: &str, size: u64) -> Buffer {
    uniform_buffer_with_sharing(device, label, size, false)
}

/// Uniform-буфер с opt-in CONCURRENT sharing (async compute): на обычном
/// устройстве байт-в-байт прежний `create_buffer`.
fn uniform_buffer_with_sharing(device: &Device, label: &str, size: u64, shared: bool) -> Buffer {
    graphon_gfx::create_buffer_with_sharing(
        device,
        &BufferDescriptor {
            label: Some(label),
            size,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        },
        shared,
    )
}

fn rt_texture(
    device: &Device,
    label: &str,
    format: TextureFormat,
    size: (u32, u32),
    extra_usage: TextureUsages,
) -> (Texture, TextureView) {
    rt_texture_with_sharing(device, label, format, size, extra_usage, false)
}

/// `rt_texture` с opt-in CONCURRENT sharing. `shared=false` — прежний
/// `create_texture` (EXCLUSIVE); true — только для таргетов, которые читает
/// или пишет async compute-очередь.
fn rt_texture_with_sharing(
    device: &Device,
    label: &str,
    format: TextureFormat,
    size: (u32, u32),
    extra_usage: TextureUsages,
    shared: bool,
) -> (Texture, TextureView) {
    let texture = graphon_gfx::create_texture_with_sharing(
        device,
        &TextureDescriptor {
            label: Some(label),
            size: Extent3d {
                width: size.0.max(1),
                height: size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | extra_usage,
            view_formats: &[],
        },
        shared,
    );
    let view = texture.create_view(&TextureViewDescriptor::default());
    (texture, view)
}

/// Формат offscreen LDR-цепочки пост-стека (intermediate/smaa_output/
/// sharpened/upscaled). sRGB-энкод в цепочке делается ВРУЧНУЮ в шейдерах
/// (common.wgsl: srgb_encode/srgb_decode), поэтому таргеты создаются в
/// не-sRGB формате — аппаратный sRGB-view иначе задвоил бы энкод. Финальный
/// блит в свопчейн ветвится по `frame.output.x`: не-sRGB свопчейн (10-битный
/// Rgb10a2Unorm) получает ручной encode, sRGB8 — отдаёт линейное значение
/// (аппаратный view закодирует при записи).
pub fn ldr_format_of(target_format: TextureFormat) -> TextureFormat {
    match target_format {
        TextureFormat::Bgra8UnormSrgb => TextureFormat::Bgra8Unorm,
        TextureFormat::Rgba8UnormSrgb => TextureFormat::Rgba8Unorm,
        other => other,
    }
}

/// 3D-текстура froxel-объёма тумана.
fn fog_volume(
    device: &Device,
    size: (u32, u32),
    label: &str,
) -> (Texture, TextureView, (u32, u32, u32)) {
    let grid = (
        size.0.max(1).div_ceil(FOG_TILE),
        size.1.max(1).div_ceil(FOG_TILE),
        FOG_SLICES,
    );
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: grid.0,
            height: grid.1,
            depth_or_array_layers: grid.2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D3,
        // Формат — ВСЕГДА RGBA16F: тома пишутся storage-write (fog_scatter),
        // а R11G11B10 storage не умеет. Вне HDR-цепочки сцены — см.
        // gbuffer::light_buffer_format (рантайм-выбор формата цепочки).
        format: TextureFormat::Rgba16Float,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D3),
        ..Default::default()
    });
    (texture, view, grid)
}

/// Пара froxel-томов: ping-pong in/out temporal-истории (паритет кадра,
/// см. fog_scatter.wgsl — scatter читает один том и пишет другой).
fn fog_volume_pair(
    device: &Device,
    size: (u32, u32),
) -> (Texture, TextureView, Texture, TextureView, (u32, u32, u32)) {
    let (ta, va, grid) = fog_volume(device, size, "fog volume a");
    let (tb, vb, _) = fog_volume(device, size, "fog volume b");
    (ta, va, tb, vb, grid)
}

/// Отсечение граней из настроек графа (SG27f); None — без отсечения.
fn sg_cull_mode(c: crate::shader_graph::SgCull) -> Option<Face> {
    match c {
        crate::shader_graph::SgCull::Back => Some(Face::Back),
        crate::shader_graph::SgCull::Front => Some(Face::Front),
        crate::shader_graph::SgCull::Off => None,
    }
}

/// Блендинг цветовой цели из настроек графа (SG27f); Replace — None
/// (wgpu-дефолт без блендинга).
fn sg_blend_state(b: crate::shader_graph::SgBlend) -> Option<BlendState> {
    match b {
        crate::shader_graph::SgBlend::Replace => None,
        crate::shader_graph::SgBlend::Alpha => Some(BlendState::ALPHA_BLENDING),
        crate::shader_graph::SgBlend::Additive => Some(BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent::OVER,
        }),
    }
}

/// MRT-цели gbuffer-пайплайна (общие дефолтному пути и surface-вариантам).
/// Форматы GBuffer — по режиму нормалей (gbuffer_formats).
fn gbuffer_target_states(mode: gbuffer_spec::NormalsMode) -> [Option<ColorTargetState>; 7] {
    let formats = gbuffer_spec::gbuffer_formats(mode);
    [
        Some(ColorTargetState {
            format: gbuffer_spec::light_buffer_format(),
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: formats[0],
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: formats[1],
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: formats[2],
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: gbuffer_spec::VELOCITY_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: TextureFormat::R32Uint,
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
        Some(ColorTargetState {
            format: TextureFormat::Rgba32Uint,
            blend: None,
            write_mask: ColorWrites::ALL,
        }),
    ]
}

/// Цель ПОЗДНЕГО custom-indirect прохода (стадия custom_indirect): отдельный
/// fs_gbuffer_late пишет только gi_applied (replace всего custom-цвета).
/// Исходные gbuffer0/1/2, velocity и mask в пасс не прикрепляются: их данные
/// остаются нетронутыми для TAA/SSR/GI. Глубина — read-only LessEqual.
pub(crate) fn gbuffer_late_target_states() -> [Option<ColorTargetState>; 1] {
    [Some(ColorTargetState {
        format: gbuffer_spec::light_buffer_format(),
        blend: None,
        write_mask: ColorWrites::ALL,
    })]
}

/// Цели masked-заливки gbuffer (непрозрачный forward, пасс forward_lit):
/// та же MRT-подпись пасса (форматы обязаны совпадать), но пишутся только
/// velocity (TAA-репроекция) и mask (id-валидация истории); цветные таргеты
/// gbuffer не трогаем — deferred-эффекты под forward-пикселями посчитают
/// мусор, который forward-пасс перезапишет. Глубина пишется штатно.
pub(crate) fn gbuffer_fill_target_states(
    mode: gbuffer_spec::NormalsMode,
) -> [Option<ColorTargetState>; 7] {
    let mut targets = gbuffer_target_states(mode);
    for t in &mut targets[..4] {
        if let Some(t) = t {
            t.write_mask = ColorWrites::empty();
        }
    }
    targets
}

/// Цели masked-заливки С ЗАПИСЬЮ gbuffer1 (Э2 v2 forward_lit): таргет 2
/// (нормаль view + roughness) writable — GTAO, normal-offset марша теней
/// и TAA-валидация читают нормаль листвы вместо фоновой (глубина верная с
/// v1). gbuffer0/2 (1/3) остаются фоновыми, КРОМЕ режимов RG16/RGB10A2:
/// там шероховатость живёт в g0.a и fill обязан писать g0 (иначе под
/// forward-пикселями — фоновое значение; WebGPU требует output на каждый
/// writable attachment — он есть у fs_gbuffer/fs_forward_fill).
/// Только для forward fill-пайплайнов (default — mesh.wgsl fs_gbuffer,
/// SG — mesh_forward_fill.wgsl fs_forward_fill).
pub(crate) fn gbuffer_fill_target_states_normals(
    mode: gbuffer_spec::NormalsMode,
) -> [Option<ColorTargetState>; 7] {
    let mut targets = gbuffer_fill_target_states(mode);
    // Forward fills material albedo, normal/roughness and metallic/shading
    // model before SSR and GI. Do not retain the deferred background GBuffer.
    for i in [1usize, 2, 3] {
        if let Some(t) = &mut targets[i] {
            t.write_mask = ColorWrites::ALL;
        }
    }
    targets
}

/// FNV-1a по байтам (каноничная реализация — [`crate::hash::fnv1a`]).
fn fnv1a(data: &str) -> u64 {
    crate::hash::fnv1a(data.as_bytes())
}

/// Загрузка пользовательской 2D-текстуры из библиотеки (хвост SG24e):
/// 512² RGBA, формат по источнику (цветная — sRGB с декодом на сэмпле).
fn upload_user_2d(
    device: &Device,
    queue: &Queue,
    rgba: &[u8],
    srgb: bool,
) -> (Texture, TextureView) {
    let size = crate::textures::TEXTURE_SIZE;
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("sg user texture"),
        size: Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: if srgb {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        },
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size * 4),
            rows_per_image: None,
        },
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    let view = tex.create_view(&TextureViewDescriptor::default());
    (tex, view)
}

/// Загрузка пользовательского массива (П.3a): «имя;имя;…» → слои одной
/// texture_2d_array (стороны слоёв в библиотеке одинаковы — 512²).
fn upload_user_array(
    device: &Device,
    queue: &Queue,
    layers: &[(Vec<u8>, u64, bool)],
    srgb: bool,
) -> (Texture, TextureView) {
    let size = crate::textures::TEXTURE_SIZE;
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("sg user texture array"),
        size: Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers.len() as u32,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: if srgb {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        },
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (i, (rgba, _, _)) in layers.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: i as u32,
                },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: None,
            },
            Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = tex.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    (tex, view)
}
