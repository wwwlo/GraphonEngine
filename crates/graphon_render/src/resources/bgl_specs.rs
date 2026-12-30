//! Статичные дескрипторы бинд-групп кадра (R6b): чистые списки входов,
//! не требующие Device. Единственный источник истины для
//! `FrameResources::create_layouts` и снапшот-тестов ниже: правка
//! биндингов проходит через этот файл и ловится тестами (лимиты текстур
//! на стадию wgpu считает по ЛЕЙАУТУ — ловушка SG12).

use super::gbuffer_spec;
use super::{
    DECAL_STORAGE_MIN_SIZE, FOG_VOLUMES_UNIFORM_SIZE, FRAME_UNIFORM_SIZE, INSTANCE_RECORD_SIZE,
    LIGHTS_UNIFORM_SIZE, POST_PARAMS_SIZE, SHADOW_VP_SIZE, TESS_PARAMS_SIZE,
};
use wgpu::{
    BindGroupEntry, BindGroupLayoutEntry, BindingResource, BindingType, BufferBindingType,
    BufferSize, Sampler, SamplerBindingType, ShaderStages, TextureFormat, TextureSampleType,
    TextureView, TextureViewDimension,
};

/// Uniform-буфер на фрагментной стадии (запечённые проб-вольюмы APV и др.).
fn uniform_ro_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
/// Read-only storage-буфер на фрагментной стадии (SH проб APV и др.).
fn storage_ro_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
fn color_tex_entry(binding: u32, filterable: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
/// Фильтруемая float-текстура заданной размерности на фрагментной стадии
/// (кубмапа спекулярного IBL и др.).
fn float_tex_entry(binding: u32, dim: TextureViewDimension) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: dim,
            multisampled: false,
        },
        count: None,
    }
}
fn depth_tex_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Depth,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
fn uint_tex_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Uint,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
fn depth_tex_compute_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Depth,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
fn compute_tex_entry(binding: u32, filterable: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
fn uint_tex_compute_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Uint,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// `bgl frame` — входы лейаута (владелец: FrameResources::create_layouts).
pub(crate) fn sky_layout(stage: ShaderStages) -> [BindGroupLayoutEntry; 2] {
    [
        BindGroupLayoutEntry {
            binding: 82,
            visibility: stage,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 83,
            visibility: stage,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}

pub(crate) fn sky_entries<'a>(
    view: &'a TextureView,
    linear: &'a Sampler,
) -> [BindGroupEntry<'a>; 2] {
    [
        BindGroupEntry {
            binding: 82,
            resource: BindingResource::TextureView(view),
        },
        BindGroupEntry {
            binding: 83,
            resource: BindingResource::Sampler(linear),
        },
    ]
}

pub(super) fn bgl_frame_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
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
        // Альбедо-текстуры материалов (этап 7b): массив слоёв + сэмплер.
        // Видимость VERTEX_FRAGMENT: текстурные ноды с мип-режимом LOD
        // легальны в vertex-стадии (textureSampleLevel, как в Unity).
        BindGroupLayoutEntry {
            binding: 8,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        // Параметры пост-стека (Beautify): единый буфер всех пассов.
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(POST_PARAMS_SIZE),
            },
            count: None,
        },
        // Карты данных материала (44b): normal/MR — ЛИНЕЙНЫЙ массив
        // (rgba8unorm, без sRGB-декода); сэмплер общий с b3 (b4).
        // VERTEX_FRAGMENT — как у b3: LOD-выборка нормал-карты в vertex.
        BindGroupLayoutEntry {
            binding: 9,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        // NB: теневой атлас (SG12) не здесь — лимит
        // max_sampled_textures_per_shader_stage (16) считается по
        // ЛЕЙАУТУ; +1 к bgl_frame ломает чужие пассы. Атлас живёт в
        // bgl_geometry_sg (только у SG-вариантов). b6 (44b) — в бюджете:
        // 16 − 2 (b3+b6) − 1 (атлас SG-вариантов) = запас есть.
        // Сэмплер ClampToEdge (SG26e) — сэмплеры в лимит текстур не входят.
        // VERTEX_FRAGMENT — легаси-сэмплер текстурных нод LOD в vertex-стадии.
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        color_tex_entry(3, true),
        BindGroupLayoutEntry {
            binding: super::CELESTIAL_BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(super::CELESTIAL_BYTES),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: super::CLOUD_PROJECTION_BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(super::CLOUD_PROJECTION_BYTES),
            },
            count: None,
        },
    ]
}
/// `bgl frame compute` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_frame_compute_entries() -> Vec<BindGroupLayoutEntry> {
    let mut entries = vec![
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
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(POST_PARAMS_SIZE),
            },
            count: None,
        },
    ];
    // Share material textures with the software triangle consumers (SSR/PT).
    entries.extend(
        bgl_frame_entries()
            .into_iter()
            .filter(|e| {
                matches!(
                    e.binding,
                    8 | 4 | 9 | 3 | super::CLOUD_PROJECTION_BINDING | super::CELESTIAL_BINDING
                )
            })
            .map(|mut e| {
                e.visibility = wgpu::ShaderStages::COMPUTE;
                e
            }),
    );
    entries.sort_by_key(|e| e.binding);
    entries
}
/// `bgl geometry` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_geometry_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                // Смещение на регион списка видимого меша.
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        // Палитра скиннинга (этап 13c): base блока инстанса — в
        // Object.info.y; статичные шейдеры биндинг не объявляют.
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(64),
            },
            count: None,
        },
        // Палитра прошлого кадра — скелетная составляющая velocity.
        // 25 свободен после пресетов 11..23 и point-shadow атласа 24.
        BindGroupLayoutEntry {
            binding: 25,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(64),
            },
            count: None,
        },
    ]
}
/// `bgl geometry sg` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_geometry_sg_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                // Смещение на регион списка видимого меша.
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(64),
            },
            count: None,
        },
        // Палитра прошлого кадра — тот же контракт, что bgl_geometry@25.
        BindGroupLayoutEntry {
            binding: 25,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(64),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 3,
            // Vertex-стадия шейдер-графа (SG18b) тоже читает страницу
            // параметров/констант — видимость обеих стадий.
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(
                    crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4,
                ),
            },
            count: None,
        },
        // Planar reflections (Etap 5): PlanarParams (zerk. VP +
        // ploskost) i tekstura zerkalnogo kadra - chitaet noda
        // «Planarnoe otrazhenie» (injektciya SG_PLANAR_DECLS).
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(crate::resources::PLANAR_TABLE_BYTES),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        // Кастомные параметры поверхностей (42a) и материала (42b): блоки
        // по инстансам, индекс — obj (flat из vs). Читают только
        // surface-варианты с соответствующими нодами; остальным биндинг
        // не объявляется.
        BindGroupLayoutEntry {
            binding: 9,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 10,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        // Теневой атлас (SG12): декларируют только SG-варианты с
        // нодой shadow-atten (инжект shader_graph::SG_SHADOW_DECLS).
        // Лейаутовый лимит сэмпл-текстур — см. NB в bgl_frame.
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        // Equirect-окружение (SG26f): массив слоёв rgba16float, сэмпл
        // направлением (sg_env_sample). Декларируют только surface-варианты
        // с нодой sample-cubemap (инжект SG_ENV_DECLS); бюджет текстур
        // фрагментной стадии: b3+b6 (g0) + атлас + env = 4 ≤ 16.
        BindGroupLayoutEntry {
            binding: 8,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        // Ручной indirect в surface-графе: APV (b26/b27) и reflection-пробы
        // (b28/b29). Сэмплер новый не добавляется — общий material_sampler.
        BindGroupLayoutEntry {
            binding: 26,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(crate::probe::PROBE_TABLE_BYTES as u64),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 27,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 28,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::CubeArray,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 29,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(
                    crate::snapshot::MAX_REFLECTION_PROBES as u64 * 112,
                ),
            },
            count: None,
        },
        // Атлас теней точечных (38d): декларируют только SG-варианты с
        // нодой point-shadow-atten (инжект SG_POINT_SHADOW_DECLS). Сэмплер
        // НЕ добавляем — бюджет сэмплеров фрагментной стадии 16/16
        // (2 legacy + sg_shadow_sampler + 13 пресетов); сравнение глубины
        // ручное через material_sampler (g0b4). Бюджет текстур: 5 → 6 ≤ 16.
        BindGroupLayoutEntry {
            binding: 24,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ]
    .into_iter()
    // Пресеты сэмплеров (SamplerState, по образцу Unity): раскладка
    // строится из shader_graph::SG_PRESETS — тот же источник, что кодоген
    // деклараций (SG_PRESET_BINDING_BASE + i). Декларируют только варианты
    // с подключённой нодой SamplerState. Статические пресеты: per-material
    // ничего не биндится, слоты не расходуются. Бюджет фрагментной стадии:
    // 3 (g0/g1 легаси) + 13 = 16, запас 0 (см. SG_PRESETS).
    // VERTEX_FRAGMENT: LOD-выборка текстур в vertex-стадии.
    .chain(sg_preset_entries())
    .chain(crate::raytracing::shared_deformation_enabled().then(shared_vertex_entry))
    .collect()
}

/// Записи пресетов сэмплеров для bgl_geometry_sg — по таблице shader_graph.
fn shared_vertex_entry() -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding: 30,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(16),
        },
        count: None,
    }
}

fn sg_preset_entries() -> impl Iterator<Item = BindGroupLayoutEntry> {
    crate::shader_graph::SG_PRESETS
        .iter()
        .enumerate()
        .map(|(i, _)| BindGroupLayoutEntry {
            binding: crate::shader_graph::SG_PRESET_BINDING_BASE + i as u32,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        })
}
/// `bgl cull compute` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_cull_compute_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        // Окклюзионный куллинг (Hi-Z против пирамиды глубины кадра N−1):
        // настройки узла «Мир» (x = вкл, y = порог кадров, z = глубинный
        // запас, w = mip-сдвиг) + позиция камеры кадра N−1 (глубина передней
        // точки сферы — зеркалит struct OcclParams в cull.wgsl).
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(48),
            },
            count: None,
        },
        // Пирамида глубины прошлого кадра (чтение по mip через textureLoad,
        // как у GTAO — фильтр не нужен, R32Float нефильтруем).
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        // Persistent per-instance state:
        // [object id, occlusion hysteresis, visibility, epoch, selected LOD].
        // Object id prevents slot reuse from inheriting stale state.
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        // Слово статистики: [0] = число инстансов, отсечённых окклюзией
        // (readback в профайлер; CPU обнуляет перед диспетчем).
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        // Флаги видимости по слоту инстанса кадра (0 = видим — буфер
        // создаётся нулевым; 1 = окклюзирован). CPU забирает readback'ом
        // и фильтрует extract — мировой контент рисуется CPU-бакетами
        // (sectioned по дизайну «Материал = поверхность»), поэтому сам
        // отсев списков cs_cull их не касается.
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
    ]
}

/// `bgl tessellate` — входы лейаута (владелец: FrameResources::create_layouts).
/// Группа собирается НА МЕШ (буферы источника/результата) и кэшируется в
/// TessGpuState; текстура высот — общий data-массив карт (view меняется при
/// росте библиотеки — группа пересобирается по счётчику версии).
pub(super) fn bgl_tessellate_entries() -> Vec<BindGroupLayoutEntry> {
    let storage = |binding, read_only| BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(4),
        },
        count: None,
    };
    vec![
        // VB/IB источника (тот же формат [f32;16]/u32 — usage STORAGE добавлен
        // при сборке GpuMesh) — cs_tessellate читает их read-only.
        storage(0, true),
        storage(1, true),
        // VB/IB результата тесселяции (64 Б/вершину, identity-индексы).
        storage(2, false),
        storage(3, false),
        // Текстура высот: слой data-массива (rgba8unorm, textureLoad).
        BindGroupLayoutEntry {
            binding: 9,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        // TessParams на меш (динамический offset = MeshId·UNIFORM_SLOT_BYTES).
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(TESS_PARAMS_SIZE),
            },
            count: None,
        },
    ]
}
/// `bgl shadow vp` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_shadow_vp_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(SHADOW_VP_SIZE),
            },
            count: None,
        },
        // id рисуемого меша (динамический оффсет, слоты по 256 Б):
        // без фильтра в vs_shadow каждый меш рисовался с матрицей
        // КАЖДОГО инстанса — гигантские «линзы»-блокеры в атласе.
        // Point FS читает позицию огня и 1/радиус для @frag_depth.
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                // 32 Б: слот-пара vec4 — mesh id / позиция огня + 1/радиус.
                min_binding_size: BufferSize::new(32),
            },
            count: None,
        },
        // Список кастеров (объём, меш) (38c, динамический оффсет):
        // vs_shadow берёт инстанс косвенно — cs_shadow_cull отобрал его
        // по фрустуму объёма и флагу cast_shadows (38a).
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        // Альбедо-массив + сэмплер (срез альфы, листва): те же индексы
        // b3/b4, что в mesh.wgsl. Фрагментная стадия fs_shadow сэмплит
        // альфу и discard'ит ниже params3.w.
        BindGroupLayoutEntry {
            binding: 16,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        // Время кадра: x — секунды, y — индекс кадра (золотое фазирование
        // blue-noise дизера среза альфы, Э2).
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        // Blue-noise тайл 64×64 дизера (Э2, Wolfe 2021): пространственно
        // синий шум + золотая фаза по кадрам — теневой TAA сходится быстрее
        // белого time-хэша. Сэмплер — общий material_sampler (Repeat).
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ]
}

/// `bgl shadow sg vp` — группа 0 теневого SG-пайплайна (per-графный срез
/// альфы в тенях). b0/b5 — общие с common.wgsl (frame и post объявляет
/// импорт; пост-параметры биндятся, чтобы размер совпал, читает их никто).
/// Свои: cascade_vp (b1), sel (b2), shadow_list (b3), материальный массив
/// (b4) и его сэмплер (b6), shadow_time (b7), точечные огни (b8),
/// data-массив карт (b9), clamp-сэмплер (b10). Бюджет сэмпл-текстур
/// фрагментной стадии: material_tex + data_tex (g0) + env (g1b8) = 3 ≤ 16.
pub(super) fn bgl_shadow_sg_vp_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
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
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(SHADOW_VP_SIZE),
            },
            count: None,
        },
        // Слот sel (объём): каскады пишут id меша, грани — позицию огня
        // + 1/радиус; динамический offset, 32-Б окна (как bgl_shadow_vp b1).
        // Point FS использует те же значения для точного @frag_depth.
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(32),
            },
            count: None,
        },
        // Список кастеров (объём, слот) — динамический offset.
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        // Материальный массив: textureSampleGrad возможен и в vertex-стадии
        // (мип-порты нод) — видимость VERTEX_FRAGMENT.
        BindGroupLayoutEntry {
            binding: 16,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        // PostParams из common.wgsl (b5) — биндится для совпадения размера.
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(POST_PARAMS_SIZE),
            },
            count: None,
        },
        // Общий сэмплер материального массива (как b4 в bgl_shadow_vp).
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        // Время кадра (dither среза альфы).
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 8,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(LIGHTS_UNIFORM_SIZE),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 17,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 10,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        // Blue-noise тайл дизера среза альфы (Э2) — как b6 у bgl_shadow_vp.
        BindGroupLayoutEntry {
            binding: 11,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ]
}

/// `bgl shadow sg geom` — группа 1 теневого SG-пайплайна: geometry_sg БЕЗ
/// теневых атласов (b6/b7 солнца и b24 точечных свободны — атласы есть
/// depth-таргеты своих пассов, биндинг в группе дал бы feedback-ошибку
/// валидации) и без prev-палитры b25 (тени не пишут velocity). Нумерация
/// остальных биндингов совпадает с bgl_geometry_sg — кодогенные шапки
/// кастомные параметры g1b9/b10, env g1b8, пресеты g1b11+) общие с
/// surface-вариантом. Пресеты — VERTEX_FRAGMENT (LOD-выборка в vs, как у
/// geometry_sg).
pub(super) fn bgl_shadow_sg_geom_entries() -> Vec<BindGroupLayoutEntry> {
    bgl_geometry_sg_entries()
        .into_iter()
        .filter(|e| !matches!(e.binding, 4 | 5 | 6 | 7 | 24 | 25 | 26 | 27 | 28 | 29))
        .collect()
}
/// `bgl shadow cull` — compute-куллер кастеров (38c): инстансы, буфер
/// списков/аргументов (атомарная запись), uniform VP теневых объёмов.
pub(super) fn bgl_shadow_cull_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(crate::resources::SHADOW_CULL_PLANE_BUFFER_SIZE),
            },
            count: None,
        },
    ]
}
/// `bgl light pass` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_light_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        color_tex_entry(1, true),
        color_tex_entry(2, true),
        depth_tex_entry(3),
        depth_tex_entry(4),
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        // Накопленная видимость теней (фаза 5b), экранное разрешение.
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        color_tex_entry(7, true), // ssao
        // Атлас теней точечных + компаратор (38d): point_shadow_factor.
        depth_tex_entry(8),
        BindGroupLayoutEntry {
            binding: 9,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Comparison),
            count: None,
        },
        // Запечённый объём световых проб (APV этап 1): meta uniform +
        // SH storage — см. probes.wgsl (ambient-ветка свет-пасса).
        uniform_ro_entry(10),
        storage_ro_entry(11),
        // SAO (второй AO поверх GTAO): ambient *= min(gtao, sao).
        color_tex_entry(12, true),
        // Спекулярный IBL (план отражений, Этап 1): префильтрованная
        // кубмапа окружения + split-sum BRDF LUT (сэмплы — shading.wgsl
        // env_specular; декларации там же, биндинги общие с forward).
        float_tex_entry(13, TextureViewDimension::Cube),
        float_tex_entry(14, TextureViewDimension::D2),
        // Атлас теней солнца для атлас-марша ЗЕРКАЛЬНОГО кадра (Э4 плана
        // снятия ограничений, shading.wgsl, флаг debug_extra.z): основной
        // кадр ходит через экранный shadow_vis — биндится основной атлас.
        depth_tex_entry(15),
        uint_tex_entry(16),
        uint_tex_entry(17),
        uint_tex_entry(19),
    ]
}

/// `bgl forward light` — световой набор forward-пасса (владелец:
/// FrameResources::create_layouts). Те же binding-номера, что у bgl_light
/// (b5..b12), но без gbuffer-текстур и атласа CSM: shading.wgsl объявляет
/// их одинаково, forward-пасс биндит slim-набор в группе 1. b15 — атлас
/// теней солнца для атлас-марша зеркального кадра (Э4; у зеркала биндится
/// свой мини-атлас, у основного кадра — основной).
pub(super) fn bgl_forward_light_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, false), // final decal-composited G0
        color_tex_entry(1, false), // final G1
        color_tex_entry(2, false), // final G2
        uint_tex_entry(3),         // winning receiver ID + decal bit
        color_tex_entry(4, false), // frame-valid diffused irradiance
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        // Накопленная видимость теней (фаза 5b), экранное разрешение.
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        color_tex_entry(7, true), // ssao
        // Атлас теней точечных + компаратор (38d): point_shadow_factor.
        depth_tex_entry(8),
        BindGroupLayoutEntry {
            binding: 9,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Comparison),
            count: None,
        },
        uniform_ro_entry(10),      // probe_table (probes.wgsl)
        storage_ro_entry(11),      // probe_sh
        color_tex_entry(12, true), // sao
        // Спекулярный IBL — общие номера с bgl_light (shading.wgsl).
        float_tex_entry(13, TextureViewDimension::Cube),
        float_tex_entry(14, TextureViewDimension::D2),
        // Атлас теней солнца для атлас-марша зеркального кадра (Э4):
        // зеркало биндит свой мини-атлас planar_shadow, основной кадр —
        // основной атлас (марш не бежит, слот для декларации shading).
        depth_tex_entry(15),
        uint_tex_entry(17),
        color_tex_entry(18, false),
        uint_tex_entry(19),
    ]
}

// Five views already exist in late screen-indirect; the two shadow atlases
// also exist in the geometry SG group. Keeping
// a compact lighting layout preserves the pre-existing 36-view late budget.
pub(super) fn forward_late_uses_light_binding(binding: u32) -> bool {
    !matches!(binding, 1 | 3 | 6 | 8 | 15 | 17 | 18)
}
pub(super) fn bgl_forward_late_light_entries() -> Vec<BindGroupLayoutEntry> {
    let mut entries = bgl_forward_light_entries();
    entries.retain(|entry| forward_late_uses_light_binding(entry.binding));
    entries.extend([color_tex_entry(20, false), color_tex_entry(21, false)]);
    entries
}

/// `bgl env spec` — входы compute-пасса бейка спекулярного IBL
/// (env_spec_bake.wgsl): источник радианса (тот же equirect, что у sky-
/// группы) + сэмплер, далее один storage-биндинг на мип кубмапы (storage
/// текстура биндит один уровень — вью собираются на Rust) + BRDF LUT.
pub(super) fn bgl_env_spec_entries() -> Vec<BindGroupLayoutEntry> {
    let mut v = vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ];
    for mip in 0..crate::resources::ENV_SPEC_MIPS {
        v.push(BindGroupLayoutEntry {
            binding: 2 + mip,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::Rgba16Float,
                view_dimension: TextureViewDimension::D2Array,
            },
            count: None,
        });
    }
    v.push(BindGroupLayoutEntry {
        binding: 2 + crate::resources::ENV_SPEC_MIPS,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: TextureFormat::Rgba16Float,
            view_dimension: TextureViewDimension::D2,
        },
        count: None,
    });
    v
}
/// `bgl sky` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_sky_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        depth_tex_entry(0),
        // HDRI-небо: equirect rgba16float (фильтруемый float) + сэмплер.
        // Пустой env — 1×1 чёрная, кадрируется frame.sky.x.
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl depth pyramid (seed)` — сид уровня 0: главная глубина → storage.
pub(super) fn bgl_depth_pyramid_seed_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::R32Float,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
    ]
}
/// `bgl depth pyramid (down)` — max-даунсемпл: предыдущий мип → следующий.
pub(super) fn bgl_depth_pyramid_down_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: false },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::R32Float,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
    ]
}
/// `bgl composite` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_composite_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        depth_tex_entry(1),
        color_tex_entry(2, true),
        color_tex_entry(3, true),
        color_tex_entry(4, true),
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        color_tex_entry(6, true),  // ssao
        color_tex_entry(7, true),  // velocity
        color_tex_entry(9, true),  // gi (¼ res)
        color_tex_entry(10, true), // shadow_vis (накопленное поле теней)
        color_tex_entry(11, true), // pt_display (HDR-среднее path tracer'а)
        color_tex_entry(12, true), // gi_applied (сцена + indirect, полное разрешение)
        color_tex_entry(14, true), // pt_display_pol_b (пост-полировка, флаг shadows.w)
        color_tex_entry(16, true), // bloom up0 (½-res, пост-стек Beautify)
        color_tex_entry(18, true), // lens flares (¼-res, адд до тонмапа)
        // Этап 34b: пирамида глубины — R32Float, нефильтруемая (textureLoad).
        BindGroupLayoutEntry {
            binding: 19,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: false },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        color_tex_entry(20, true), // light_buffer raw (light_complexity, 34c–34e)
        color_tex_entry(21, true), // sao (второй AO, debug-вью)
        // Атлас направленных теней (debug mode 47). Depth32Float: класс
        // SampleType::Depth (texture_depth_2d в шейдере), чтение textureLoad.
        depth_tex_entry(22),
        // Отражения (debug modes 48–50): SSR-карта, маска промахов SSR,
        // планарное зеркало воды. Читаются фильтрующим сэмплером композита.
        color_tex_entry(13, true),  // reflect (сцена + вклад SSR)
        color_tex_entry(15, true),  // ssr_miss (R8Unorm — filterable float)
        color_tex_entry(23, true),  // planar_reflect (960×540)
        color_tex_entry(24, false), // contact sun
        uint_tex_entry(25),         // contact local
        BindGroupLayoutEntry {
            binding: 17,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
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
    ]
}
/// `bgl blit` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_blit_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        // группа 1: только текстура+сэмплер (uniform идёт группой 0)
        color_tex_entry(0, true),
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        // egui-оверлей UI (sRGB8): блендится финальным блитом (output_final).
        color_tex_entry(2, true),
        // Игровой UI (ui overlay, sRGB8): блендится там же, до egui-оверлея.
        color_tex_entry(3, true),
    ]
}
/// `bgl sg post` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_sg_post_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(6, false), // resolved alpha coverage
        color_tex_entry(0, true),  // scene_color
        depth_tex_entry(1),        // g_depth
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        // Линейный data-массив (44b): ParamTexture выбирает массив по знаку
        // слоя страницы параметров — пост-графам нужен оба.
        BindGroupLayoutEntry {
            binding: 8,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        // Страница параметров пост-графа (SG8): layout биндит буфер
        // один на все страницы, offset выбирает draw (пост-цепочка).
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(
                    crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4,
                ),
            },
            count: None,
        },
    ]
}
/// `bgl gtao main` — GTAO-интеграл: глубина + нормали GBuffer1 → ao_raw,
/// пирамида глубины для мип-сэмплинга дальних сэмплов (эталон XeGTAO).
pub(super) fn bgl_gtao_main_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        depth_tex_compute_entry(0),
        compute_tex_entry(1, false),
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::Rgba8Unorm,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
        compute_tex_entry(3, false),
        BindGroupLayoutEntry {
            binding: 9,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
    ]
}
/// `bgl gtao denoise` — edge-aware 3×3: read-storage вход → write-storage
/// выход, глубина для весов граней (общая b0 с main).
pub(super) fn bgl_gtao_denoise_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        depth_tex_compute_entry(0),
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::ReadOnly,
                format: TextureFormat::Rgba8Unorm,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::Rgba8Unorm,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
    ]
}
/// `bgl sg compute` — группа(1) compute-графов (SG15): входы шаблона
/// compute_graph.wgsl. chain_in/chain_out — пинг-понг стека сцены
/// (пермуutation двух бинд-групп, как у post_group(0|1)); последний граф
/// стека пишет в view rt.ssao. Все чтения textureLoad — non-filterable.
pub(super) fn bgl_sg_compute_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        depth_tex_compute_entry(0),
        compute_tex_entry(1, false),
        compute_tex_entry(2, false),
        compute_tex_entry(3, false),
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::Rgba8Unorm,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
        // Страница параметров (SG8): динамический offset по номеру записи
        // стека — общий буфер graph_params_buffer.
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(
                    crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4,
                ),
            },
            count: None,
        },
    ]
}
/// `bgl taa` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_taa_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        color_tex_entry(1, true),
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        depth_tex_entry(3),
        color_tex_entry(4, true), // velocity
        // Дисокклюзионная валидация истории (silhouette-ghost при орбите —
        // кламп 3×3 чужую историю не сбрасывает): глубина и id-маска ПРОШЛОГО
        // кадра (снимки конца TAA-стадии — passes/taa.rs), маска текущего
        // кадра и нормаль (обе точки — текущий кадр, прокси прошлой геометрии).
        depth_tex_entry(5),
        uint_tex_entry(6),
        uint_tex_entry(7),
        color_tex_entry(8, false),
        uniform_ro_entry(9), // FogParams: reactive-вес тумана по движению камеры
        color_tex_entry(10, true), // отдельная R8-маска оптической плотности тумана
        color_tex_entry(11, false), // premultiplied transparent motion + coverage (RGBA16F)
    ]
}
/// `bgl bloom` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_bloom_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        color_tex_entry(1, true),
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl sao` — расчёт AO (fs_sao): только глубина. Отдельно от блюра:
/// sao-пасс пишет sao_a, блюр читает его — общая текстура в одном пассе
/// была бы RENDER_ATTACHMENT+TEXTURE_BINDING (конфликт usage у wgpu).
pub(super) fn bgl_sao_entries() -> Vec<BindGroupLayoutEntry> {
    vec![depth_tex_entry(0)]
}
/// `bgl sao blur` — сепарабельный блюр: вход прошлого пасса (AO в .r,
/// ключ края в .a), билинейный сэмплер и глубина (fs_blur_h считает фейд
/// с дистанцией — порт combine GShade).
pub(super) fn bgl_sao_blur_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        depth_tex_entry(0),
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        color_tex_entry(2, true),
    ]
}
/// `bgl exposure` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_exposure_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
    ]
}
/// `bgl dof` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_dof_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        depth_tex_entry(1),
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl dlaa` — DLAA (порт GShade DLAA.fx): общий для обоих пассов (edge
/// читает intermediate, fuse читает dlaa) — цвет + linear-сэмплер.
pub(super) fn bgl_dlaa_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl smaa_weights` — SMAA 1x (порт SMAA.h v2.8), пасс весов: edges +
/// area LUT (bilinear обязателен — площади интерполируются) + search LUT
/// (point — таблица длин добора) + linear + nearest сэмплеры.
pub(super) fn bgl_smaa_weights_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        color_tex_entry(1, true),
        // search LUT: только point-доступ (NonFiltering).
        color_tex_entry(2, false),
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::NonFiltering),
            count: None,
        },
    ]
}
/// `bgl smaa_blend` — SMAA 1x, финальный бленд: цвет + веса + linear.
pub(super) fn bgl_smaa_blend_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        color_tex_entry(1, true),
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl flares` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_flares_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        depth_tex_entry(1),
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl decal` — входы лейаута (владелец: FrameResources::create_layouts).
/// Storage-массив декалей + копии GBuffer0/1/2 и маски, глубина сцены (текстуры
/// читаются textureLoad'ом, сэмплер не нужен).
pub(super) fn bgl_decal_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(DECAL_STORAGE_MIN_SIZE),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        depth_tex_entry(4),
        uint_tex_entry(5),
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
    ]
}
fn fog_density_tex(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D3,
            multisampled: false,
        },
        count: None,
    }
}
/// `bgl fog scatter` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_fog_scatter_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                // Формат froxel-тома фиксирован RGBA16F (storage-write,
                // R11G11B10 не умеет) — см. resources::fog_volume.
                format: TextureFormat::Rgba16Float,
                view_dimension: TextureViewDimension::D3,
            },
            count: None,
        },
        depth_tex_compute_entry(1),
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Sampler(SamplerBindingType::Comparison),
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(FOG_VOLUMES_UNIFORM_SIZE),
            },
            count: None,
        },
        // Атлас теней точечных (38d): точечные гасятся в рассеянии.
        depth_tex_compute_entry(4),
        // Ленты тумана + параметры шума (FogParams в fog_scatter.wgsl).
        BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(crate::resources::FOG_PARAMS_UNIFORM_SIZE),
            },
            count: None,
        },
        // Текстура шума (luma8, тайлинг Repeat) и её сэмплер.
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        fog_density_tex(8),
        fog_density_tex(9),
        fog_density_tex(12),
        fog_density_tex(13),
        // История froxel-тома (паритетный том прошлого кадра) и её сэмплер
        // (Clamp — Repeat завернул бы край фрустума на противоположную
        // сторону; тот же Clamp обслуживает поля плотности).
        BindGroupLayoutEntry {
            binding: 10,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D3,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 11,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// Count actual layouts, including shared frame entries unused by the shader:
/// wgpu validates these against the negotiated device limit at pipeline creation.
pub(super) fn fog_sampled_textures() -> u32 {
    bgl_frame_compute_entries()
        .into_iter()
        .chain(bgl_fog_scatter_entries())
        .filter(|e| {
            e.visibility.contains(wgpu::ShaderStages::COMPUTE)
                && matches!(e.ty, BindingType::Texture { .. })
        })
        .map(|e| e.count.map_or(1, |c| c.get()))
        .sum()
}
/// `bgl fog apply` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_fog_apply_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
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
        depth_tex_entry(2),
        color_tex_entry(3, true),
        depth_tex_entry(5),
        depth_tex_entry(6),
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Comparison),
            count: None,
        },
        // FogParams: дальность тома по Z (wind.z) — та же разводка срезов,
        // что и в scatter (единая точка правды — fog_volume_far).
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(crate::resources::FOG_PARAMS_UNIFORM_SIZE),
            },
            count: None,
        },
    ]
}
/// `bgl ssr` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_ssr_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true), // scene (light_buffer)
        depth_tex_entry(1),
        color_tex_entry(2, true), // normal+rough
        color_tex_entry(3, true), // metal/f0
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        // g0: шероховатость в режимах RG16/RGB10A2 живёт в g0.a (общий декод
        // g1_rough; в режиме 0 не используется, но биндинг статичен) и
        // альбедо для F0 металлов.
        color_tex_entry(5, true),
        // Blue-noise тайл джиттера луча (Этап 2 плана отражений).
        color_tex_entry(6, true),
        // MIN/MAX bounds merged depth (Hi-Z SSR):
        // textureLoad по мипам — фильтрация не нужна.
        color_tex_entry(7, false),
    ]
}
/// `bgl_ssr_acc` — темпоральный накопитель SSR (Этап 3 плана «аналог
/// HDRP»): текущий reflect + история ДЕЛЬТЫ отражения (ping-pong
/// ssr_delta) + velocity (репроекция, идиома fs_taa) + малый
/// uniform-параметров (copy-режим, α, speed rejection) + light_buffer
/// (сцена до SSR — база дельты и композита) + GBuffer0/1 и material mask
/// для 5-tap edge-aware фильтра текущей дельты и variance-clamp истории.
pub(super) fn bgl_ssr_acc_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true), // current (reflect = scene + отражение)
        color_tex_entry(1, true), // history дельты (ping-pong ssr_delta)
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        depth_tex_entry(3),
        color_tex_entry(4, true), // velocity (формат gbuffer_spec::VELOCITY_FORMAT)
        uniform_ro_entry(5),
        color_tex_entry(6, true), // scene_pre (light_buffer)
        color_tex_entry(7, true), // gbuffer0: albedo + roughness (режимы 1/2)
        color_tex_entry(8, true), // gbuffer1: normal + roughness (режим 0)
        color_tex_entry(10, true), // G2 receiver policy
        uint_tex_entry(9),        // material mask: object id для edge-stop
    ]
}
/// `bgl cas` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_cas_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl easu` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_easu_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl rcas` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_rcas_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        // egui-оверлей: fs_rcas блендит его в output_final (сэмплер + текстура;
        // сэмплера в лейауте раньше не было — RCAS читал тапы textureLoad'ом).
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        color_tex_entry(2, true),
        // Игровой UI: fs_rcas блендит его в output_final до egui-оверлея.
        color_tex_entry(3, true),
    ]
}
/// `bgl ui` — атлас UI + сэмплер (пасс ui_overlay, Этап 1 docs/ui.md).
pub(super) fn bgl_ui_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),
        color_tex_entry(2, true), // финальный цвет сцены для GlassPanel
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl shadow march` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_shadow_march_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        depth_tex_entry(0),       // главная глубина (приёмник)
        depth_tex_entry(1),       // теневой атлас (поле блокеров)
        color_tex_entry(2, true), // нормали (normal-offset приёмника)
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl shadow taa` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_shadow_taa_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true), // сырая видимость марча
        color_tex_entry(1, true), // история (prev)
        depth_tex_entry(2),
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl shadow blur` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_shadow_blur_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true), // источник: vis или tmp (сепарабельный blur)
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}
/// `bgl gi trace` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_gi_trace_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        sky_layout(ShaderStages::FRAGMENT)[0],
        sky_layout(ShaderStages::FRAGMENT)[1],
        storage_ro_entry(13),
        storage_ro_entry(14),
        color_tex_entry(0, true), // scene (reflect)
        depth_tex_entry(1),
        color_tex_entry(2, true), // normal+rough
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        color_tex_entry(4, false), // gi_hist — накопитель (textureLoad)
        BindGroupLayoutEntry {
            // Прокси-сцена: слот общий с ssr_fallback — объявление
            // буфера живёт в shaders/proxies.wgsl (binding 9).
            binding: 9,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        // Запечённый объём световых проб (APV этап 1) — ветка ProbeVolume
        // gi_trace сэмплит объём по world-позиции (см. probes.wgsl).
        uniform_ro_entry(10),
        storage_ro_entry(11),
        BindGroupLayoutEntry {
            binding: 12, // GI-only spatiotemporal RG8 blue-noise array
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
    ]
}
/// `bgl sg screen indirect` — поздний custom-indirect проход (стадия
/// custom_indirect): группа 3 late-пайплайна [frame, geometry_sg, fade,
/// sg_screen_indirect]. Отдельный layout, чтобы bgl_geometry_sg и прочие
/// пайплайны не менялись. Паритетная группа (ssr_delta — выход накопителя
/// текущего кадра): b0 — ¼-буфер gi_trace, b1 — ssr_delta, b2 — главная
/// глубина (depth-aware апсемпл GI).
pub(super) fn bgl_sg_screen_indirect_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true),   // gi (¼, сырой irradiance)
        color_tex_entry(1, true),   // ssr_delta (накопленная дельта кадра)
        depth_tex_entry(2),         // rt.depth
        color_tex_entry(3, false),  // filtered SH L00
        color_tex_entry(4, false),  // L1 Y
        color_tex_entry(5, false),  // L1 Z
        color_tex_entry(6, false),  // L1 X
        uint_tex_entry(7),          // SH geometry history
        uint_tex_entry(8),          // final surface mask
        color_tex_entry(9, false),  // final GBuffer normal
        color_tex_entry(10, false), // resolved sun contact
        uint_tex_entry(11),         // resolved local contact
        color_tex_entry(12, false), // current VGSF moments
        uint_tex_entry(13),         // current VGSF receiver guide
        color_tex_entry(14, false), // penumbra / hit distance
        color_tex_entry(15, false), // raw CSM visibility
        color_tex_entry(16, true),  // shared R8Unorm shadow history, bilinear Forward lighting
        depth_tex_entry(17),        // Forward late mesh blend
    ]
}
/// Early SG VGSF only textureLoads b16 and supports its unfilterable RGBA32F neutral view.
/// The late screen layout always binds the real filterable R8Unorm history.
pub(super) fn bgl_sg_forward_vgsf_entries() -> Vec<BindGroupLayoutEntry> {
    [
        bgl_fade_entries().as_slice(),
        &bgl_sg_screen_indirect_entries()[12..16],
        &[color_tex_entry(16, false)],
    ]
    .concat()
}

/// wgpu validates every layout entry, including unused shader bindings.
pub(super) fn forward_resolve_sampled_textures() -> u32 {
    [
        bgl_frame_entries(),
        bgl_forward_late_light_entries(),
        bgl_geometry_sg_entries(),
        bgl_sg_screen_indirect_entries(),
    ]
    .into_iter()
    .flatten()
    .filter(|entry| {
        entry.visibility.contains(wgpu::ShaderStages::FRAGMENT)
            && matches!(entry.ty, BindingType::Texture { .. })
    })
    .map(|entry| entry.count.map_or(1, |count| count.get()))
    .sum()
}

/// `bgl ssr fallback` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_ssr_fallback_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        compute_tex_entry(0, false), // маска промахов
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        compute_tex_entry(2, true), // scene (LightBuffer)
        BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        compute_tex_entry(4, true), // нормали+roughness
        compute_tex_entry(5, true), // metal/f0
        // Альбедо для окраски F0 металлов (паритет с ssr.wgsl).
        compute_tex_entry(6, true),
        BindGroupLayoutEntry {
            // Прокси-сцена: слот общий с gi_trace — объявление
            // буфера живёт в shaders/proxies.wgsl (binding 9).
            binding: 9,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                // reflect: storage-write BVH-фолбэка — формат фиксирован
                // RGBA16F (R11G11B10 storage не умеет); WGSL
                // ssr_fallback.wgsl: texture_storage_2d<rgba16float, write>.
                format: TextureFormat::Rgba16Float,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 8,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        // Префильтр окружения env_spec — небо-фолбэк (план отражений
        // Этап 3): тот же радианс, что у IBL/видимого неба, с LOD по
        // шероховатости пикселя.
        BindGroupLayoutEntry {
            binding: 10,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::Cube,
                multisampled: false,
            },
            count: None,
        },
        // Reflection-пробы (Этап 4 плана «аналог HDRP»): параметры активных
        // проб (позиция/радиус/кромка/интенсивность) — ветка полного промаха
        // гасит небо-фолбэк в объёме проб (проба покроет пиксель в gi_apply).
        uniform_ro_compute_entry(11),
        // Маска GBuffer (R32U): код reflection-пробы (биты 25..29, этап Г) —
        // Off-пиксель небо не гасим, Simple — только якорная проба.
        BindGroupLayoutEntry {
            binding: 12,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Uint,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        // Blue-noise тайл GGX/VNDF — общий с основным SSR (b13).
        compute_tex_entry(13, true),
        compute_tex_entry(14, false), // BRDF LUT (textureLoad)
        compute_tex_entry(15, true),  // SSAO
        compute_tex_entry(16, true),  // SAO
        BindGroupLayoutEntry {
            binding: 17,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::CubeArray,
                multisampled: false,
            },
            count: None,
        },
    ]
}
/// Uniform-буфер на compute-стадии (параметры reflection-проб и др.).
fn uniform_ro_compute_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
/// `bgl gi apply` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_gi_apply_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true), // scene (reflect)
        color_tex_entry(1, true), // gi ¼
        color_tex_entry(2, true), // albedo
        depth_tex_entry(3),
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        color_tex_entry(5, true), // нормали+roughness (BRDF-lobe радиус)
        color_tex_entry(6, true), // SSAO (гид денойзера)
        color_tex_entry(7, true), // gbuffer2 (shading model, SG12)
        // Surface mask for directional GI. Reflections already resolved in SSR.
        uint_tex_entry(12),
    ]
}
/// `bgl probe prefilter` — входы лейаута конволюции проб (владелец:
/// FrameResources::create_layouts). Источник — sampled-вью mip0 слоя
/// (disjoint с storage-мипами назначения — чтение и запись одной
/// текстуры без overlap разрешены на уровне подресурсов).
pub(super) fn bgl_probe_prefilter_entries() -> Vec<BindGroupLayoutEntry> {
    let mut v = vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::Cube,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ];
    for mip in 1..crate::resources::PROBE_CUBE_MIPS {
        v.push(BindGroupLayoutEntry {
            binding: 1 + mip,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::Rgba16Float,
                view_dimension: TextureViewDimension::D2Array,
            },
            count: None,
        });
    }
    v
}
/// `bgl pathtrace` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_pt_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        sky_layout(ShaderStages::COMPUTE)[0],
        sky_layout(ShaderStages::COMPUTE)[1],
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::Rgba16Float,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            // Прокси-сцена: слот общий с gi_trace/ssr_fallback —
            // объявление буфера живёт в shaders/proxies.wgsl.
            binding: 9,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        depth_tex_compute_entry(3), // главная глубина (приёмник/валидация)
        compute_tex_entry(4, false), // gbuffer0: albedo
        compute_tex_entry(5, false), // gbuffer1: нормаль+roughness
        // Сырой сэмпл кадра — storage-буфер: буфер, в отличие от
        // текстуры, допустимо читать и писать в одном кадре.
        BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        compute_tex_entry(7, true),  // velocity (RG16F)
        depth_tex_compute_entry(11), // история глубины прошлого кадра (валидация cs_resolve)
        // Выход resolve'а (ping-pong: читаем accum, пишем accum_out).
        BindGroupLayoutEntry {
            binding: 10,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        // Вторые моменты сэмплов (ping-pong синхронно с 0/10):
        // σ распределения пикселя для статистического теста истории.
        BindGroupLayoutEntry {
            binding: 12,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 13,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        // Денойзнутый сэмпл кадра (выход цепочки cs_filter) — вход
        // cs_resolve. Всегда pt_filter_b: фильтр-цепочка заканчивается
        // в b и при 4 итерациях, и в identity-режиме.
        BindGroupLayoutEntry {
            binding: 14,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        // Material-маска текущего кадра (R32U: бит 0 — декаль, биты 1..31 —
        // хэш id объекта): валидация истории cs_resolve и edge-stop денойза.
        uint_tex_compute_entry(29),
        // Маска ПРОШЛОГО кадра (снимок rt.mask — passes/pathtrace.rs):
        // несовпадение id в репроецированном пикселе — чужая история.
        uint_tex_compute_entry(30),
    ]
}
/// `bgl pathtrace filter` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_pt_filter_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        // Номера 15..20 — не пересекаются с bgl_pt в том же @group(1).
        BindGroupLayoutEntry {
            binding: 15,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 16,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        depth_tex_compute_entry(17), // главная глубина (edge stop по глубине)
        compute_tex_entry(18, false), // gbuffer0: albedo (демодуляция цвета)
        compute_tex_entry(19, false), // gbuffer1: нормаль (edge stop)
        BindGroupLayoutEntry {
            binding: 20,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        // Дисперсия/среднее истории того же паритета (SVGF-вес).
        BindGroupLayoutEntry {
            binding: 21,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 22,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
        // Material-маска (id-хэши объектов): id edge-stop денойза.
        uint_tex_compute_entry(29),
    ]
}
/// `bgl pathtrace post` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_pt_post_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 23,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: false },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 24,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: TextureFormat::Rgba16Float,
                view_dimension: TextureViewDimension::D2,
            },
            count: None,
        },
        depth_tex_compute_entry(25),  // главная глубина
        compute_tex_entry(26, false), // gbuffer0: albedo
        compute_tex_entry(27, false), // gbuffer1: нормаль
        BindGroupLayoutEntry {
            binding: 28,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        },
    ]
}
/// `bgl indirect apply` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_indirect_apply_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        color_tex_entry(0, true), // pt_display (накопленное непрямое)
        depth_tex_entry(1),
        color_tex_entry(3, true), // pt_display_pol_b (пост-полировка, shadows.w)
        BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        color_tex_entry(4, true), // gbuffer2 (shading model, SG12)
    ]
}
/// `bgl glass` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_glass_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        sky_layout(ShaderStages::FRAGMENT)[0],
        sky_layout(ShaderStages::FRAGMENT)[1],
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        color_tex_entry(2, true), // scene_color
        depth_tex_entry(3),
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        // gi_applied — отражённая проба стекла (план отражений Этап 4):
        // в зеркале стекла видны SSR-отражения и GI мира. Слот b6: b5 у
        // SG-варианта (bgl_glass_sg) — страница параметров.
        color_tex_entry(6, true),
        // Planar-отражение (Этап 9 доработки): нода «Планарное отражение»
        // разрешена в glass-графах (вода) — PlanarParams + зеркальный кадр.
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(crate::resources::PLANAR_TABLE_BYTES as u64),
            },
            count: None,
        },
        float_tex_entry(8, TextureViewDimension::D2Array),
    ]
}
/// `bgl glass sg` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_glass_sg_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        sky_layout(ShaderStages::FRAGMENT)[0],
        sky_layout(ShaderStages::FRAGMENT)[1],
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(INSTANCE_RECORD_SIZE),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(4),
            },
            count: None,
        },
        color_tex_entry(2, true), // scene_color
        depth_tex_entry(3),
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
        BindGroupLayoutEntry {
            // SG52: VERTEX_FRAGMENT — Param* ноды читают страницу и в
            // vertex-стадии стекла (смещения волн параметром).
            binding: 5,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(
                    crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4,
                ),
            },
            count: None,
        },
        // gi_applied — общий с bgl_glass слот отражённой пробы (Этап 4):
        // шаблон glass.wgsl один на оба лейаута, декларация g1b6 всегда есть.
        color_tex_entry(6, true),
        // Planar-отражение (Этап 9 доработки): общий с bgl_glass — слоты
        // b7/b8, нода «Планарное отражение» разрешена в glass-графах (вода).
        BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(crate::resources::PLANAR_TABLE_BYTES as u64),
            },
            count: None,
        },
        float_tex_entry(8, TextureViewDimension::D2Array),
    ]
    .into_iter()
    .chain(sg_preset_entries())
    .chain(crate::raytracing::shared_deformation_enabled().then(shared_vertex_entry))
    .collect()
}
/// `bgl particles` — входы лейаута (владелец: FrameResources::create_layouts).
pub(super) fn bgl_particles_entries() -> Vec<BindGroupLayoutEntry> {
    vec![
        BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(
                    (crate::snapshot::PARTICLE_RECORD_FLOATS * 4) as u64,
                ),
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(crate::snapshot::PARTICLE_SYSTEM_PARAMS_BYTES),
            },
            count: None,
        },
        depth_tex_entry(2),
        // Grab-копия fogged для hot-air distortion; основной pass её не читает.
        color_tex_entry(3, true),
        // Динамические параметры Particle Shader Graph: страница на систему.
        BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(
                    crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4,
                ),
            },
            count: None,
        },
    ]
}

/// `bgl fade` — глубина prepass без mesh-blend инстансов (стадия
/// fade_depth_copy): единственный вход — depth-текстура копии; сэмплится
/// gbuffer/forward-шейдерами (mesh.wgsl g2b0, mesh_forward*.wgsl).
/// Отдельный лейаут, а не +1 в bgl_frame/bgl_geometry: лимит sampled
/// textures считается по лейауту (см. NB у bgl_frame), а geometry-групп
/// сотни (пересборка при ресайзе) — здесь одна группа на кадр.
pub(super) fn bgl_fade_entries() -> Vec<BindGroupLayoutEntry> {
    vec![depth_tex_entry(0)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::ShaderStages;

    fn entries(name: &str) -> Vec<BindGroupLayoutEntry> {
        match name {
            "bgl_frame" => bgl_frame_entries(),
            "bgl_frame_compute" => bgl_frame_compute_entries(),
            "bgl_geometry" => bgl_geometry_entries(),
            "bgl_geometry_sg" => bgl_geometry_sg_entries(),
            "bgl_cull_compute" => bgl_cull_compute_entries(),
            "bgl_shadow_vp" => bgl_shadow_vp_entries(),
            "bgl_shadow_sg_vp" => bgl_shadow_sg_vp_entries(),
            "bgl_shadow_sg_geom" => bgl_shadow_sg_geom_entries(),
            "bgl_shadow_cull" => bgl_shadow_cull_entries(),
            "bgl_light" => bgl_light_entries(),
            "bgl_forward_light" => bgl_forward_light_entries(),
            "bgl_forward_late_light" => bgl_forward_late_light_entries(),
            "bgl_env_spec" => bgl_env_spec_entries(),
            "bgl_sky" => bgl_sky_entries(),
            "bgl_composite" => bgl_composite_entries(),
            "bgl_depth_pyramid_seed" => bgl_depth_pyramid_seed_entries(),
            "bgl_depth_pyramid_down" => bgl_depth_pyramid_down_entries(),
            "bgl_blit" => bgl_blit_entries(),
            "bgl_ui" => bgl_ui_entries(),
            "bgl_sg_post" => bgl_sg_post_entries(),
            "bgl_gtao_main" => bgl_gtao_main_entries(),
            "bgl_gtao_denoise" => bgl_gtao_denoise_entries(),
            "bgl_sg_compute" => bgl_sg_compute_entries(),
            "bgl_taa" => bgl_taa_entries(),
            "bgl_sao" => bgl_sao_entries(),
            "bgl_sao_blur" => bgl_sao_blur_entries(),
            "bgl_bloom" => bgl_bloom_entries(),
            "bgl_exposure" => bgl_exposure_entries(),
            "bgl_dof" => bgl_dof_entries(),
            "bgl_flares" => bgl_flares_entries(),
            "bgl_decal" => bgl_decal_entries(),
            "bgl_fog_scatter" => bgl_fog_scatter_entries(),
            "bgl_fog_apply" => bgl_fog_apply_entries(),
            "bgl_ssr" => bgl_ssr_entries(),
            "bgl_ssr_acc" => bgl_ssr_acc_entries(),
            "bgl_cas" => bgl_cas_entries(),
            "bgl_dlaa" => bgl_dlaa_entries(),
            "bgl_smaa_weights" => bgl_smaa_weights_entries(),
            "bgl_smaa_blend" => bgl_smaa_blend_entries(),
            "bgl_easu" => bgl_easu_entries(),
            "bgl_rcas" => bgl_rcas_entries(),
            "bgl_shadow_march" => bgl_shadow_march_entries(),
            "bgl_shadow_taa" => bgl_shadow_taa_entries(),
            "bgl_shadow_blur" => bgl_shadow_blur_entries(),
            "bgl_gi_trace" => bgl_gi_trace_entries(),
            "bgl_ssr_fallback" => bgl_ssr_fallback_entries(),
            "bgl_gi_apply" => bgl_gi_apply_entries(),
            "bgl_probe_prefilter" => bgl_probe_prefilter_entries(),
            "bgl_pt" => bgl_pt_entries(),
            "bgl_pt_filter" => bgl_pt_filter_entries(),
            "bgl_pt_post" => bgl_pt_post_entries(),
            "bgl_indirect_apply" => bgl_indirect_apply_entries(),
            "bgl_glass" => bgl_glass_entries(),
            "bgl_glass_sg" => bgl_glass_sg_entries(),
            "bgl_particles" => bgl_particles_entries(),
            "bgl_fade" => bgl_fade_entries(),
            _ => panic!("неизвестный лейаут {name}"),
        }
    }

    /// Снапшот состава: (лейаут, число входов). Любое расхождение —
    /// сознательная правка биндингов, а не случайность.
    const EXPECTED_COUNTS: &[(&str, usize)] = &[
        ("bgl_frame", 11),
        ("bgl_frame_compute", 9),
        ("bgl_geometry", 4),
        (
            "bgl_geometry_sg",
            17 + crate::shader_graph::SG_PRESETS.len(),
        ),
        ("bgl_cull_compute", 7),
        ("bgl_shadow_vp", 7),
        ("bgl_shadow_sg_vp", 12),
        (
            "bgl_shadow_sg_geom",
            7 + crate::shader_graph::SG_PRESETS.len(),
        ),
        ("bgl_shadow_cull", 3),
        ("bgl_light", 19),
        ("bgl_forward_light", 19),
        ("bgl_forward_late_light", 14),
        ("bgl_env_spec", 11),
        ("bgl_sky", 3),
        ("bgl_composite", 26),
        ("bgl_depth_pyramid_seed", 2),
        ("bgl_depth_pyramid_down", 2),
        ("bgl_blit", 4),
        ("bgl_ui", 3), // atlas, scene color (GlassPanel), sampler
        ("bgl_sg_post", 7),
        ("bgl_gtao_main", 5),
        ("bgl_sao", 1),
        ("bgl_sao_blur", 3),
        ("bgl_gtao_denoise", 3),
        ("bgl_sg_compute", 6),
        ("bgl_taa", 12),
        ("bgl_bloom", 3),
        ("bgl_exposure", 3),
        ("bgl_dof", 3),
        ("bgl_flares", 3),
        ("bgl_decal", 7),
        ("bgl_fog_scatter", 14),
        ("bgl_fog_apply", 8),
        ("bgl_ssr", 8),
        ("bgl_ssr_acc", 11),
        ("bgl_cas", 2),
        ("bgl_dlaa", 2),
        ("bgl_smaa_weights", 5),
        ("bgl_smaa_blend", 3),
        ("bgl_easu", 2),
        ("bgl_rcas", 4),
        ("bgl_shadow_march", 4),
        ("bgl_shadow_taa", 4),
        ("bgl_shadow_blur", 2),
        ("bgl_gi_trace", 13),
        ("bgl_ssr_fallback", 18),
        ("bgl_gi_apply", 9),
        (
            "bgl_probe_prefilter",
            2 + (crate::resources::PROBE_CUBE_MIPS - 1) as usize,
        ),
        ("bgl_pt", 17),
        ("bgl_pt_filter", 9),
        ("bgl_pt_post", 6),
        ("bgl_indirect_apply", 5),
        ("bgl_glass", 10),
        ("bgl_glass_sg", 11 + crate::shader_graph::SG_PRESETS.len()),
        ("bgl_particles", 5),
        ("bgl_fade", 1),
    ];

    #[test]
    fn early_and_late_forward_shadow_history_keep_their_sample_types() {
        for (entries, filterable) in [
            (bgl_sg_forward_vgsf_entries(), false),
            (bgl_sg_screen_indirect_entries(), true),
        ] {
            let history = entries.iter().find(|e| e.binding == 16).unwrap();
            assert!(
                matches!(history.ty, BindingType::Texture { sample_type: TextureSampleType::Float { filterable: x }, .. } if x == filterable)
            );
        }
    }

    #[test]
    fn lit_fog_fits_the_webgpu_baseline_without_binding_arrays() {
        assert!(
            fog_sampled_textures() <= wgpu::Limits::default().max_sampled_textures_per_shader_stage
        );
        for b in [8, 9, 12, 13] {
            let entries = bgl_fog_scatter_entries();
            assert!(entries.iter().any(|e| e.binding == b
                && e.count.is_none()
                && matches!(
                    e.ty,
                    BindingType::Texture {
                        view_dimension: TextureViewDimension::D3,
                        ..
                    }
                )));
        }
    }

    #[test]
    fn forward_resolve_accounts_for_all_fragment_textures() {
        assert_eq!(forward_resolve_sampled_textures(), 3 + 10 + 5 + 18);
    }

    #[test]
    fn vgsf_late_layout_has_unique_bindings() {
        let entries = bgl_sg_screen_indirect_entries();
        assert_eq!(entries.len(), 18);
        assert_eq!(entries[17], depth_tex_entry(17));
        for binding in 12..=16 {
            let entry = entries.iter().find(|e| e.binding == binding).unwrap();
            assert_eq!(entry.visibility, wgpu::ShaderStages::FRAGMENT);
            assert!(matches!(entry.ty, BindingType::Texture { .. }));
        }
        let mut bindings: Vec<_> = entries.iter().map(|e| e.binding).collect();
        bindings.sort_unstable();
        bindings.dedup();
        assert_eq!(bindings.len(), entries.len());
    }

    #[test]
    fn bgl_counts_match_snapshot() {
        for (name, expected) in EXPECTED_COUNTS {
            let got = entries(name);
            let shared = crate::raytracing::shared_deformation_enabled()
                && matches!(
                    *name,
                    "bgl_geometry_sg" | "bgl_shadow_sg_geom" | "bgl_glass_sg"
                );
            assert_eq!(
                got.len(),
                *expected + usize::from(shared),
                "{name}: число входов изменилось"
            );
            let mut bindings: Vec<_> = got.iter().map(|e| e.binding).collect();
            bindings.sort_unstable();
            bindings.dedup();
            assert_eq!(bindings.len(), got.len(), "{name}: дубликат binding");
        }
    }

    #[test]
    fn particle_system_params_are_storage_table() {
        let entries = bgl_particles_entries();
        let params = &entries[1];
        assert_eq!(params.binding, 1);
        assert!(matches!(
            params.ty,
            BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size,
            } if min_binding_size == BufferSize::new(crate::snapshot::PARTICLE_SYSTEM_PARAMS_BYTES)
        ));
        let sg = entries.iter().find(|e| e.binding == 4).unwrap();
        assert!(matches!(
            sg.ty,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size,
            } if min_binding_size == BufferSize::new(
                crate::shader_graph::SG_PARAMS_PAGE_FLOATS as u64 * 4
            )
        ));
    }

    /// Теневой SG-пайплайн рендерит В атлас теней — ни одна группа его
    /// лейаута не может биндить depth-текстуру (feedback-ошибка валидации
    /// пасса). Страж против случайного возврата атласа в shadow_sg_*.
    #[test]
    fn shadow_sg_layouts_bind_no_depth_texture() {
        for name in ["bgl_shadow_sg_vp", "bgl_shadow_sg_geom"] {
            for e in entries(name) {
                assert!(
                    !matches!(
                        e.ty,
                        BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            ..
                        }
                    ),
                    "{name}@{}: depth-текстура в теневом лейауте (feedback)",
                    e.binding
                );
            }
        }
    }

    /// Point fragment-entry читает позицию/радиус огня из sel для frag_depth.
    #[test]
    fn point_shadow_sel_is_visible_to_fragment() {
        for (entries, binding) in [
            (bgl_shadow_vp_entries(), 1),
            (bgl_shadow_sg_vp_entries(), 2),
        ] {
            let entry = entries.iter().find(|e| e.binding == binding).unwrap();
            assert!(entry.visibility.contains(ShaderStages::VERTEX));
            assert!(entry.visibility.contains(ShaderStages::FRAGMENT));
        }
    }

    /// shadow_sg_geom — geometry_sg без атласа: совпадают нумерации и типы
    /// общих биндингов (кодогенные шапки шарятся между вариантами).
    #[test]
    fn shadow_sg_geom_mirrors_geometry_sg() {
        let full: std::collections::HashMap<u32, BindGroupLayoutEntry> = bgl_geometry_sg_entries()
            .into_iter()
            .map(|e| (e.binding, e))
            .collect();
        for e in bgl_shadow_sg_geom_entries() {
            let f = &full[&e.binding];
            assert_eq!(e.visibility, f.visibility, "b{}", e.binding);
            assert_eq!(e.ty, f.ty, "b{}", e.binding);
        }
    }

    /// SG12: лимит max_sampled_textures_per_shader_stage считается по
    /// ЛЕЙАУТУ пайплайна — текстуры фрагментной стадии в bgl_frame
    /// фиксированы (материальный массив + data-массив карт 44b; атлас
    /// живёт в bgl_geometry_sg).
    #[test]
    fn frame_fragment_textures_pinned() {
        let entries = bgl_frame_entries();
        let textures: Vec<_> = entries
            .iter()
            .filter(|e| {
                e.visibility.contains(ShaderStages::FRAGMENT)
                    && matches!(e.ty, BindingType::Texture { .. })
            })
            .collect();
        assert_eq!(
            textures.len(),
            3,
            "bgl_frame: material + data + cloud shadow"
        );
        let e = &entries[3];
        assert!(
            matches!(
                e.ty,
                BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                }
            ),
            "bgl_frame@8: материальный массив слоёв изменился"
        );
        let d = &entries[6];
        assert!(
            matches!(
                d.ty,
                BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                }
            ),
            "bgl_frame@9: data-массив карт (44b) изменился"
        );
        assert_eq!(
            entries[4].ty,
            BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            "bgl_frame@4: сэмплер материалов"
        );
    }

    /// Размеры uniform-входов frame-группы (расхождение = несоответствие
    /// раскладке структур на CPU/в WGSL).
    #[test]
    fn frame_uniform_sizes_pinned() {
        for (binding, size) in [
            (0, super::FRAME_UNIFORM_SIZE),
            (1, super::LIGHTS_UNIFORM_SIZE),
            (5, super::POST_PARAMS_SIZE),
        ] {
            let e = &bgl_frame_entries()[binding];
            match e.ty {
                BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    min_binding_size,
                    ..
                } => {
                    assert_eq!(
                        min_binding_size.unwrap().get(),
                        size,
                        "bgl_frame@{binding}: неверный размер uniform"
                    );
                }
                _ => panic!("bgl_frame@{binding}: ожидается uniform"),
            }
        }
    }

    /// Теневой атлас SG12 живёт в bgl_geometry_sg (depth D2 на биндинге 6 +
    /// сэмплер 7), а не в bgl_frame — лимит сэмпл-текстур на стадию
    /// считается по лейауту.
    #[test]
    fn shadow_atlas_lives_in_geometry_sg() {
        let entries = bgl_geometry_sg_entries();
        let find = |binding: u32| {
            entries
                .iter()
                .find(|e| e.binding == binding)
                .unwrap_or_else(|| panic!("bgl_geometry_sg@{binding}: вход отсутствует"))
        };
        let atlas = find(6);
        assert!(
            atlas.visibility.contains(ShaderStages::FRAGMENT),
            "атлас: фрагментная стадия"
        );
        assert!(
            matches!(
                atlas.ty,
                BindingType::Texture {
                    sample_type: TextureSampleType::Depth,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                }
            ),
            "атлас: depth-текстура D2"
        );
        assert!(
            matches!(find(7).ty, BindingType::Sampler(_)),
            "атлас: сэмплер на биндинге 7"
        );
        // В bgl_frame depth-атласа нет — иначе чужие пассы теряют лимит.
        assert!(
            bgl_frame_entries().iter().all(|e| !matches!(
                e.ty,
                BindingType::Texture {
                    sample_type: TextureSampleType::Depth,
                    ..
                }
            )),
            "bgl_frame не должен декларировать depth-атлас"
        );
    }

    /// wgpu допускает в vertex-стадии только read-only storage —
    /// инвариант по всем лейаутам сразу.
    #[test]
    fn vertex_storage_is_read_only() {
        for (name, _) in EXPECTED_COUNTS {
            for e in entries(name) {
                if let BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only },
                    ..
                } = e.ty
                {
                    if e.visibility.contains(ShaderStages::VERTEX) {
                        assert!(read_only, "{name}@{}: vertex-storage на запись", e.binding);
                    }
                }
            }
        }
    }

    /// Compute-вариант frame-группы не содержит графических стадий.
    #[test]
    fn frame_compute_is_compute_only() {
        for e in bgl_frame_compute_entries() {
            assert_eq!(
                e.visibility,
                ShaderStages::COMPUTE,
                "bgl_frame_compute@{}: лишняя стадия",
                e.binding
            );
        }
    }

    /// SG21a: BGL ресурсной таблицы light.wgsl — группа 1 в точности
    /// равна bgl_light: свои 0..9 и импортированные (#import) APV
    /// probe_table/probe_sh 10/11; группа 0 — frame/post из common.wgsl
    /// + собственные огни/кластеры, покрытие сверяется с bgl_frame.
    #[test]
    fn free_graph_light_resources_match_engine_bgls() {
        let src = include_str!("../../../../shaders/light.wgsl");
        let (graph, _fns) = crate::shader_graph_universal::wgsl_to_free_graph(src, "light")
            .expect("импорт light.wgsl");
        let groups = crate::sg_runtime::bgl_entries(&graph.resources, ShaderStages::FRAGMENT);

        assert_eq!(groups.len(), 2, "light.wgsl: группы 0 и 1");
        // Свои ресурсы группы 1 совпадают с bgl_light в точности; 10/11 —
        // APV-импорт: движковый лейаут держит min_binding_size None,
        // табличный — sizeof типа, поэтому сверяем только BindingType.
        let engine_light = bgl_light_entries();
        let own_light: Vec<_> = engine_light
            .iter()
            .filter(|e| e.binding < 10)
            .cloned()
            .collect();
        assert_eq!(
            groups[&1][..own_light.len()],
            own_light[..],
            "группа 1 light.wgsl (свои ресурсы) не совпала с bgl_light"
        );
        assert_eq!(
            groups[&1].len(),
            engine_light.len(),
            "группа 1: APV probe_table/probe_sh (импорт) в таблице"
        );
        // Движковые 10/11 держат min_binding_size None, табличные —
        // sizeof типа: сравниваем семейство слота, не размер.
        let family = |ty: &BindingType| match ty {
            BindingType::Buffer { ty, .. } => match ty {
                BufferBindingType::Uniform => "uniform",
                BufferBindingType::Storage { read_only: true } => "storage-ro",
                BufferBindingType::Storage { .. } => "storage-rw",
            },
            BindingType::Texture { .. } => "texture",
            BindingType::Sampler(k) => match k {
                SamplerBindingType::Comparison => "sampler-compare",
                SamplerBindingType::Filtering => "sampler",
                SamplerBindingType::NonFiltering => "sampler",
            },
            _ => "other",
        };
        for e in &groups[&1][own_light.len()..] {
            let engine = engine_light
                .iter()
                .find(|f| f.binding == e.binding)
                .unwrap_or_else(|| panic!("bgl_light@{}: биндинг отсутствует", e.binding));
            assert_eq!(
                family(&e.ty),
                family(&engine.ty),
                "группа 1 light.wgsl@{} ≠ bgl_light",
                e.binding
            );
        }

        // Группа 0: frame/post (common.wgsl) + point_lights/light_clusters.
        // Видимость у движкового bgl_frame шире (VERTEX_FRAGMENT), сверяем
        // тип слота — покрытие, как в ensure_free_light.
        let frame = bgl_frame_entries();
        assert_eq!(
            groups[&0].len(),
            6,
            "группа 0: frame + post + point_lights + light_clusters + cloud_shadow"
        );
        for e in &groups[&0] {
            let engine = frame
                .iter()
                .find(|f| f.binding == e.binding)
                .unwrap_or_else(|| panic!("bgl_frame@{}: биндинг отсутствует", e.binding));
            assert_eq!(
                family(&e.ty),
                family(&engine.ty),
                "группа 0 light.wgsl@{} ≠ bgl_frame",
                e.binding
            );
        }
    }
}
