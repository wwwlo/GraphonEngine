//! Render graph — статическая топология конвейера и отчёт исполнения кадра.
//!
//! Топология — зеркало docs/RENDER_PIPELINE.md §4–5: пассы в порядке
//! [`crate::default_stages`], ресурсы кадра, рёбра «пишет/читает». Панель
//! «Конвейер» (graphon_app) рисует её как DAG; [`FrameReport`] несёт живые
//! данные кадра — что исполнилось, что пропущено и почему, GPU-пассы стадии
//! и её CPU-время.
//!
//! Рёбра двух сортов: [`EdgeKind::SameFrame`] — зависимость текущего кадра
//! (строгий DAG, по нему считается раскладка), [`EdgeKind::PrevFrame`] —
//! чтение предыдущего кадра (ping-pong истории TAA/теней/PT-глубины):
//! цикл для раскладки размыкается, в панели рисуется дугой «назад».

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Сорт ребра топологии.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EdgeKind {
    /// Чтение/запись текущего кадра.
    SameFrame,
    /// Чтение истории предыдущего кадра (ping-pong, feedback-петля).
    PrevFrame,
}

/// Категория пасса — цвет ноды и бэкдроп-кластер панели «Конвейер».
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PassCategory {
    Geometry,
    Occlusion,
    Shadows,
    Lighting,
    Indirect,
    Reflection,
    Transparent,
    Atmosphere,
    Post,
    Debug,
    Editor,
    Output,
}

impl PassCategory {
    /// Русское название категории (легенда панели).
    pub fn name_ru(self) -> &'static str {
        match self {
            PassCategory::Geometry => "геометрия",
            PassCategory::Occlusion => "экранное затенение",
            PassCategory::Shadows => "тени",
            PassCategory::Lighting => "свет",
            PassCategory::Indirect => "непрямое освещение",
            PassCategory::Reflection => "отражения",
            PassCategory::Transparent => "прозрачное",
            PassCategory::Atmosphere => "атмосфера",
            PassCategory::Post => "пост-обработка",
            PassCategory::Debug => "диагностика",
            PassCategory::Editor => "редактор",
            PassCategory::Output => "вывод",
        }
    }
}

/// Пасс конвейера (одна стадия [`crate::default_stages`]).
pub struct PassNode {
    /// Имя стадии — ключ синхронизации с исполнением и `FrameReport`.
    pub name: &'static str,
    /// Отображаемое имя панели.
    pub title: &'static str,
    pub category: PassCategory,
}

/// Ресурс кадра (таргет `RenderTargets` или атлас/объём).
pub struct ResourceNode {
    /// Идентификатор рёбер (например `"depth"`).
    pub id: &'static str,
    /// Отображаемое имя панели.
    pub title: &'static str,
    /// Формат-подпись для сокета и карточки (например `"RGBA16F"`).
    pub format: &'static str,
    /// Размерная подпись (`"внутр"`, `"¼ внутр"`, `"полный"`, `"4096²"`).
    pub size_hint: &'static str,
    /// Внутренняя кухня стадии (ping-pong, цепочки фильтров) — в панели
    /// скрывается по умолчанию, чтобы не зашумлять DAG.
    pub internal: bool,
}

/// Hazard between two GPU command ranges that may overlap on independent
/// queues. Read/read sharing is legal; each write introduces an ordering
/// requirement unless external synchronization is provided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConcurrentHazardKind {
    ReadAfterWrite,
    WriteAfterRead,
    WriteAfterWrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConcurrentHazard {
    pub resource: usize,
    pub kind: ConcurrentHazardKind,
}

/// Статическая топология конвейера: двудольный граф «пассы ⇄ ресурсы».
pub struct Topology {
    /// В порядке [`crate::default_stages`] — индекс пасса = индекс стадии.
    pub passes: Vec<PassNode>,
    pub resources: Vec<ResourceNode>,
    /// (пасс, ресурс) — пасс пишет ресурс в этом кадре.
    pub writes: Vec<(usize, usize)>,
    /// (пасс, ресурс, сорт) — пасс читает ресурс.
    pub reads: Vec<(usize, usize, EdgeKind)>,
}

impl Topology {
    /// Индекс ресурса по id (паникует на опечатке — таблица зашита тестами).
    pub fn resource(&self, id: &str) -> usize {
        self.resources
            .iter()
            .position(|r| r.id == id)
            .unwrap_or_else(|| panic!("render_graph: нет ресурса {id}"))
    }

    /// Индекс пасса по имени стадии.
    pub fn pass(&self, name: &str) -> usize {
        self.passes
            .iter()
            .position(|p| p.name == name)
            .unwrap_or_else(|| panic!("render_graph: нет пасса {name}"))
    }

    /// Ресурсы, которые пасс пишет.
    pub fn writes_of(&self, pass: usize) -> Vec<usize> {
        self.writes
            .iter()
            .filter(|(p, _)| *p == pass)
            .map(|(_, r)| *r)
            .collect()
    }

    /// Ресурсы, которые пасс читает.
    pub fn reads_of(&self, pass: usize) -> Vec<usize> {
        self.reads
            .iter()
            .filter(|(p, _, _)| *p == pass)
            .map(|(_, r, _)| *r)
            .collect()
    }

    /// Conservative conflicts when two ordered stage ranges execute on
    /// different queues concurrently. Previous-frame reads are included:
    /// the static graph cannot prove that the underlying ping-pong texture
    /// is disjoint from a write on the other queue.
    ///
    /// The graph is a diagnostic resource inventory, so callers must still
    /// synchronize resources not represented in this table. It must not be
    /// treated as a replacement for backend barriers or wgpu validation.
    pub fn concurrent_hazards(
        &self,
        earlier: std::ops::Range<usize>,
        later: std::ops::Range<usize>,
    ) -> Vec<ConcurrentHazard> {
        debug_assert!(earlier.end <= later.start);
        let mut hazards = Vec::new();
        for resource in 0..self.resources.len() {
            let reads = |range: &std::ops::Range<usize>| {
                self.reads
                    .iter()
                    .any(|(pass, id, _)| *id == resource && range.contains(pass))
            };
            let writes = |range: &std::ops::Range<usize>| {
                self.writes
                    .iter()
                    .any(|(pass, id)| *id == resource && range.contains(pass))
            };
            let first_read = reads(&earlier);
            let first_write = writes(&earlier);
            let second_read = reads(&later);
            let second_write = writes(&later);
            if first_write && second_read {
                hazards.push(ConcurrentHazard {
                    resource,
                    kind: ConcurrentHazardKind::ReadAfterWrite,
                });
            }
            if first_read && second_write {
                hazards.push(ConcurrentHazard {
                    resource,
                    kind: ConcurrentHazardKind::WriteAfterRead,
                });
            }
            if first_write && second_write {
                hazards.push(ConcurrentHazard {
                    resource,
                    kind: ConcurrentHazardKind::WriteAfterWrite,
                });
            }
        }
        hazards
    }

    /// Рёбра SameFrame как «пасс → пасс» (для топологической сортировки
    /// и подсветки цепочек в панели). Пары «писатель после читателя»
    /// пропускаются: это аддитивные аккумуляторы с `LoadOp::Load`
    /// (light_buffer: gbuffer → decals → deferred_light → sky), где порядок
    /// задаёт список стадий, а не зависимость данных — конвейер по
    /// архитектуре список (docs/RENDER_PIPELINE.md §3), а не граф.
    pub fn same_frame_deps(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (writer, res) in &self.writes {
            for (reader, res2, kind) in &self.reads {
                if res == res2
                    && *kind == EdgeKind::SameFrame
                    && writer != reader
                    && writer < reader
                {
                    out.push((*writer, *reader));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// Цвет сокета по формату (линейный RGB 0..1) — типизация портов, как
/// в нодовых композиторах: HDR, LDR, глубина, velocity, маска.
pub fn format_color(format: &str) -> [f32; 3] {
    match format {
        "RGBA16F" => [0.98, 0.62, 0.20], // оранжевый — HDR-цвет
        "RGBA8" => [0.55, 0.75, 0.95],   // голубой — LDR-геометрия
        "D32F" => [0.95, 0.90, 0.55],    // жёлтый — глубина
        "RG16F" => [0.85, 0.45, 0.90],   // фиолетовый — velocity
        "R32U" => [0.60, 0.90, 0.60],    // зелёный — маска
        "R8" => [0.65, 0.85, 0.75],      // морская — одиночный канал
        "R32F" => [0.90, 0.75, 0.60],    // песочный — пирамида
        "sRGB8" => [0.95, 0.95, 0.95],   // белый — вывод
        _ => [0.70, 0.70, 0.70],
    }
}

/// Метаданные стадии (заголовок и кластер панели) по имени.
fn stage_meta(name: &'static str) -> (&'static str, PassCategory) {
    match name {
        "gpu_cull" => ("Куллинг (GPU)", PassCategory::Geometry),
        "shadow_cull" => ("Куллинг кастеров теней", PassCategory::Shadows),
        "shadow_csm" => ("Тени CSM", PassCategory::Shadows),
        "planar_shadow" => ("Тени в зеркале (мини-CSM)", PassCategory::Shadows),
        "planar_mips" => ("Мипы зеркала (даунсэмпл)", PassCategory::Reflection),
        "point_shadow" => ("Тени точечных (атлас)", PassCategory::Shadows),
        "depth_prepass" => ("Early depth prepass", PassCategory::Geometry),
        "gpu_cull_late" => ("Late GPU culling", PassCategory::Geometry),
        "depth_prepass_late" => ("Late depth prepass", PassCategory::Geometry),
        "fade_depth_copy" => ("Копия глубины (fade/shadow)", PassCategory::Geometry),
        "tessellate" => ("Тесселяция", PassCategory::Geometry),
        "gbuffer" => ("GBuffer", PassCategory::Geometry),
        "material_passes_pre_light" => ("Material passes (до света)", PassCategory::Geometry),
        "material_passes_post_light" => {
            ("Material passes (после света)", PassCategory::Transparent)
        }
        "material_passes_post_fog" => ("Material passes (после тумана)", PassCategory::Transparent),
        "decals" => ("Декали", PassCategory::Geometry),
        "glass_depth" => ("TransparentDepth (стекло)", PassCategory::Occlusion),
        "composite_depth" => ("CompositeDepth resolve", PassCategory::Occlusion),
        "composite_depth_late" => ("CompositeDepth после частиц", PassCategory::Occlusion),
        "depth_pyramid" => ("Пирамида глубины", PassCategory::Debug),
        "debug_wireframe" => ("Wireframe", PassCategory::Debug),
        "debug_overdraw" => ("Overdraw", PassCategory::Debug),
        "ssao" => ("AO (GTAO / SG-стек)", PassCategory::Occlusion),
        "sao" => ("SAO (второй AO)", PassCategory::Occlusion),
        "shadow_taa" => ("Мягкие тени + TAA", PassCategory::Shadows),
        "env_spec" => ("IBL: бейк отражений неба", PassCategory::Lighting),
        "probe_capture" => ("Пробы: захват граней", PassCategory::Reflection),
        "probe_prefilter" => ("Пробы: GGX-конволюция", PassCategory::Reflection),
        "planar_reflection" => ("Planar: зеркало воды", PassCategory::Reflection),
        "deferred_light" => ("Освещение", PassCategory::Lighting),
        "indirect_apply" => ("Непрямое (webray)", PassCategory::Indirect),
        "sky_bake" => ("Небо и атмосфера", PassCategory::Lighting),
        "cloud_shadow" => ("Тени облаков", PassCategory::Atmosphere),
        "cloud_trace" => ("Объёмные облака", PassCategory::Atmosphere),
        "sky" => ("Небо", PassCategory::Lighting),
        "ssr" => ("SSR", PassCategory::Reflection),
        "ssr_accumulate" => ("Накопление SSR", PassCategory::Reflection),
        "gi_trace" => ("GI: трассировка ¼", PassCategory::Indirect),
        "gi_apply" => ("GI: применение", PassCategory::Indirect),
        "custom_indirect" => ("Custom indirect (SG)", PassCategory::Indirect),
        "particles" => ("Частицы", PassCategory::Transparent),
        "volumetric_fog" => ("Объёмный туман", PassCategory::Atmosphere),
        "particles_distortion" => ("Частицы: hot-air", PassCategory::Transparent),
        "forward_opaque_base" => ("Forward Opaque Base", PassCategory::Lighting),
        "forward_opaque_resolve" => ("Forward Opaque Resolve", PassCategory::Lighting),
        "forward_scene_color_pyramid" => ("HDR-пирамида стекла", PassCategory::Transparent),
        "forward_transparent" => ("Обычная прозрачность", PassCategory::Transparent),
        "forward_refraction" => ("Преломление стекла", PassCategory::Transparent),
        "forward_transparency_resolve" => ("Resolve прозрачности", PassCategory::Transparent),
        "surface_flash" => ("Вспышка поверхности", PassCategory::Editor),
        "editor_grid" => ("Сетка редактора", PassCategory::Editor),
        "editor_outline" => ("Контур выделения", PassCategory::Editor),
        "taa" => ("TAA", PassCategory::Post),
        "path_trace" => ("Path tracer", PassCategory::Indirect),
        "motion_blur" => ("Motion Blur (motion vectors)", PassCategory::Post),
        "local_exposure" => ("Local Exposure", PassCategory::Post),
        "shader_post" => ("Шейдер-пост (.gsg)", PassCategory::Post),
        "dof" => ("DoF", PassCategory::Post),
        "bloom_down" => ("Bloom ↓", PassCategory::Post),
        "bloom_up" => ("Bloom ↑", PassCategory::Post),
        "exposure" => ("Автоэкспозиция", PassCategory::Post),
        "lens_flares" => ("Lens flares", PassCategory::Post),
        "post_composite" => ("Композит", PassCategory::Post),
        "dlaa_edge" => ("DLAA edge", PassCategory::Post),
        "dlaa_fuse" => ("DLAA fuse", PassCategory::Post),
        "smaa_edge" => ("SMAA edge", PassCategory::Post),
        "smaa_weights" => ("SMAA weights", PassCategory::Post),
        "smaa_blend" => ("SMAA blend", PassCategory::Post),
        "cas_sharpen" => ("CAS", PassCategory::Post),
        "ui_overlay" => ("Игровой UI", PassCategory::Output),
        "blit_to_swapchain" => ("Вывод", PassCategory::Output),
        other => (other, PassCategory::Geometry),
    }
}

/// Топология кадра, собранная из [`crate::default_stages`] и таблицы рёбер.
/// Идентична между вызовами — считается один раз.
pub fn topology() -> &'static Topology {
    static TOPO: OnceLock<Topology> = OnceLock::new();
    TOPO.get_or_init(build_topology)
}

fn build_topology() -> Topology {
    let passes: Vec<PassNode> = crate::default_stages()
        .iter()
        .map(|s| {
            let (title, category) = stage_meta(s.name);
            PassNode {
                name: s.name,
                title,
                category,
            }
        })
        .collect();

    let resources: Vec<ResourceNode> = vec![
        ResourceNode {
            id: "shadow_atlas",
            title: "Атлас теней",
            format: "D32F",
            size_hint: "4096²",
            internal: false,
        },
        ResourceNode {
            id: "light_buffer",
            title: "LightBuffer (HDR)",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "aerial",
            title: "Воздушная перспектива",
            format: "2×RGBA16F",
            size_hint: "64×32×32",
            internal: true,
        },
        ResourceNode {
            id: "cloud_sun",
            title: "Пропускание облаков",
            format: "RGBA16F",
            size_hint: "1024²",
            internal: true,
        },
        ResourceNode {
            id: "cloud_history",
            title: "История облаков",
            format: "RGBA16F + R32F",
            size_hint: "кадр × 2",
            internal: true,
        },
        ResourceNode {
            id: "cloud_trace_scatter",
            title: "Облачное рассеяние",
            format: "RGBA16F",
            size_hint: "кадр",
            internal: true,
        },
        ResourceNode {
            id: "cloud_depth",
            title: "Глубина вклада облаков",
            format: "R32F",
            size_hint: "кадр",
            internal: true,
        },
        ResourceNode {
            id: "sky_bake",
            title: "Бейк неба (equirect)",
            format: "RGBA16F",
            size_hint: "2048×1024",
            internal: true,
        },
        ResourceNode {
            id: "planar_reflect",
            title: "Planar-отражение (зеркальный кадр)",
            format: "RGBA16F",
            size_hint: "960×540",
            internal: true,
        },
        ResourceNode {
            id: "planar_shadow_atlas",
            title: "Тени зеркала (мини-CSM)",
            format: "Depth32F",
            size_hint: "2048² (2×1024²)",
            internal: true,
        },
        ResourceNode {
            id: "env_spec",
            title: "IBL: префильтр кубмапы + BRDF LUT",
            format: "RGBA16F",
            size_hint: "128⁶×8 мип + 64²",
            internal: true,
        },
        ResourceNode {
            id: "probe_cubes",
            title: "Reflection-пробы (куб-кэш 16 слоёв)",
            format: "RGBA16F",
            size_hint: "128⁶×16×8 мип",
            internal: true,
        },
        ResourceNode {
            id: "blue_noise",
            title: "Blue-noise тайл (джиттер SSR/теней)",
            format: "R8",
            size_hint: "64²",
            internal: true,
        },
        ResourceNode {
            id: "gbuffer0",
            title: "GBuffer0: альбедо+AO",
            format: "RGBA8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "gbuffer1",
            title: "GBuffer1: нормали+шероховатость",
            format: "RGBA8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "gbuffer2",
            title: "GBuffer2: металл+f0",
            format: "RGBA8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "sss_profile",
            title: "SSS profile + custom diffuse",
            format: "RGBA32Uint",
            size_hint: "full",
            internal: true,
        },
        ResourceNode {
            id: "depth",
            title: "Глубина",
            format: "D32F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "glass_forward_depth",
            title: "Opt-in Sorted Glass Forward Depth (opaque copy)",
            format: "D32F",
            size_hint: "internal",
            internal: true,
        },
        ResourceNode {
            id: "glass_motion_depth",
            title: "Opt-in Sorted Glass Motion Replay Depth (opaque copy)",
            format: "D32F",
            size_hint: "internal",
            internal: true,
        },
        ResourceNode {
            id: "transparent_motion",
            title: "Transparent Motion + Coverage",
            format: "RGBA16F",
            size_hint: "internal",
            internal: true,
        },
        ResourceNode {
            id: "transparency_color",
            title: "Прозрачный HDR-слой",
            format: "HDR",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "hybrid_visibility",
            title: "Hybrid per-pixel counts + actual depth/primitive IDs",
            format: "U32 + K×RG32U",
            size_hint: "viewport (Hybrid only)",
            internal: true,
        },
        ResourceNode {
            id: "hybrid_commands",
            title: "GPU complementary Sorted / depth-rank commands",
            format: "indirect",
            size_hint: "draws × (K+1)",
            internal: true,
        },
        ResourceNode {
            id: "oit_accum",
            title: "OIT weighted accumulation",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "oit_reveal",
            title: "OIT revealage",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "oit_additive",
            title: "OIT additive accumulation",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "depth_transparent",
            title: "TransparentDepth (только стекло)",
            format: "D32F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "particle_depth_test",
            title: "Тест глубины частиц (копия opaque)",
            format: "D32F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "depth_merged",
            title: "Глубина (со стеклом)",
            format: "D32F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "depth_fade",
            title: "Глубина (mesh blend)",
            format: "D32F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "velocity",
            title: "Velocity",
            format: "RG16F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "mask",
            title: "Material Mask",
            format: "R32U",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "cull_list",
            title: "Списки видимого (кулл)",
            format: "storage",
            size_hint: "буфер",
            internal: false,
        },
        ResourceNode {
            id: "shadow_cull_buffer",
            title: "Списки кастеров теней (38c)",
            format: "storage+indirect",
            size_hint: "буфер",
            internal: false,
        },
        ResourceNode {
            id: "point_shadow_atlas",
            title: "Атлас точечных теней (38d)",
            format: "D32F",
            size_hint: "4096²",
            internal: false,
        },
        ResourceNode {
            id: "occlusion_hiz",
            title: "Occlusion MAX Hi-Z",
            format: "R32F",
            size_hint: "мипы",
            internal: true,
        },
        ResourceNode {
            id: "depth_pyramid",
            title: "Пирамида глубины",
            format: "R32F",
            size_hint: "мипы",
            internal: false,
        },
        ResourceNode {
            id: "ao_chain",
            title: "GTAO: интеграл+денойз",
            format: "R8",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "material_pre_light_targets",
            title: "Typed material pass targets",
            format: "declared",
            size_hint: "material",
            internal: true,
        },
        ResourceNode {
            id: "sg_chain",
            title: "SG15: стек compute-графов",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "ssao",
            title: "AO",
            format: "R8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "sao",
            title: "SAO (второй AO)",
            format: "RGBA8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "shadow_vis",
            title: "Поле теней (марш)",
            format: "R8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "shadow_hist",
            title: "Итоговая видимость солнца",
            format: "R8",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "shadow_moments",
            title: "VGSF: моменты, дисперсия и длина истории",
            format: "RGBA32F + RGBA32U",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "shadow_tiles",
            title: "VGSF: GPU tile iteration budgets",
            format: "R32U",
            size_hint: "8x8 tiles",
            internal: true,
        },
        ResourceNode {
            id: "contact_vgsf_hist",
            title: "VGSF: contact per-light moments and guides",
            format: "RGBA32F + RGBA32U",
            size_hint: "contact trace extent × 1..5",
            internal: true,
        },
        ResourceNode {
            id: "local_shadow_mask",
            title: "VGSF: local shadow atlas visibility",
            format: "RGBA32U",
            size_hint: "1/2 внутр",
            internal: false,
        },
        ResourceNode {
            id: "shadow_penumbra",
            title: "VGSF: blocker gap (m), penumbra (px)",
            format: "RG16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "shadow_filtered",
            title: "VGSF: фильтрация À-trous",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "csm_hist",
            title: "История CSM",
            format: "R8",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "contact_hist",
            title: "История контактных теней",
            format: "R8 + RGBA16U + RGBA32U",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "contact_sun",
            title: "Контактные тени солнца",
            format: "R8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "contact_local",
            title: "Локальные контактные тени",
            format: "RGBA16U",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "reflect",
            title: "SSR-отражения",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "ssr_acc",
            title: "Накопленный SSR",
            format: "light",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "ssr_delta",
            title: "История дельты SSR",
            format: "light",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "ssr_miss",
            title: "Маска SSR-промахов",
            format: "R8",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "scene_color",
            title: "Копия сцены (вход стекла)",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "gi",
            title: "GI-иррадианс",
            format: "RGBA16F",
            size_hint: "¼ / SH quality",
            internal: false,
        },
        ResourceNode {
            id: "gi_sh_0",
            title: "GI SH L00 (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_y",
            title: "GI SH L1 Y (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_z",
            title: "GI SH L1 Z (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_x",
            title: "GI SH L1 X (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_history_0",
            title: "GI SH history L00 (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_history_y",
            title: "GI SH history L1 Y (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_history_z",
            title: "GI SH history L1 Z (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_history_x",
            title: "GI SH history L1 X (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_geometry_history",
            title: "GI SH previous geometry (opt-in)",
            format: "RGBA32Uint",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_filtered_0",
            title: "GI SH filtered L00 (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_filtered_y",
            title: "GI SH filtered L1 Y (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_filtered_z",
            title: "GI SH filtered L1 Z (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_sh_filtered_x",
            title: "GI SH filtered L1 X (opt-in)",
            format: "RGBA16F",
            size_hint: "SH quality (⅛–1)",
            internal: true,
        },
        ResourceNode {
            id: "gi_applied",
            title: "Сцена + GI",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "fog_volume",
            title: "Froxel-объём тумана",
            format: "RGBA16F",
            size_hint: "3D",
            internal: true,
        },
        ResourceNode {
            id: "mesh_geometry",
            title: "Геометрия мешей (VB/IB)",
            format: "буферы",
            size_hint: "ассеты",
            internal: true,
        },
        ResourceNode {
            id: "tess_geometry",
            title: "Тесселированная геометрия",
            format: "буферы [f32;16]",
            size_hint: "ассеты",
            internal: true,
        },
        ResourceNode {
            id: "material_data_pools",
            title: "Физические пулы карт normal/MR/height",
            format: "BC / RGBA8 / RGBA16F",
            size_hint: "по дескрипторам",
            internal: true,
        },
        ResourceNode {
            id: "fogged",
            title: "Сцена с туманом",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "fog_mask",
            title: "Оптическая плотность тумана",
            format: "R8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "selection_mask",
            title: "Маска выделения",
            format: "R8",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "taa_out",
            title: "Выход TAA",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "taa_hist",
            title: "История TAA (ping-pong)",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "pt_display",
            title: "PT: накопитель",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "pt_pol",
            title: "PT: полировка (à-trous)",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "pt_depth_hist",
            title: "PT: глубина прошлого кадра",
            format: "D32F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "post_ping",
            title: "Пост-цепочка (ping-pong)",
            format: "RGBA16F",
            size_hint: "внутр",
            internal: true,
        },
        ResourceNode {
            id: "bloom_d",
            title: "Bloom: даунсемплы",
            format: "RGBA16F",
            size_hint: "½…1/32",
            internal: false,
        },
        ResourceNode {
            id: "bloom_u",
            title: "Bloom: апсемплы (up0)",
            format: "RGBA16F",
            size_hint: "½",
            internal: false,
        },
        ResourceNode {
            id: "flares",
            title: "Lens flares",
            format: "RGBA16F",
            size_hint: "¼ внутр",
            internal: false,
        },
        ResourceNode {
            id: "diagnostic_refraction_delta",
            title: "Debug: абсолютное изменение HDR слоями",
            format: "RGBA16F",
            size_hint: "По запросу",
            internal: true,
        },
        ResourceNode {
            id: "intermediate",
            title: "Композит (sRGB)",
            format: "sRGB8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "dlaa",
            title: "DLAA префильтр (цвет+край)",
            format: "RGBA8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "smaa_edges",
            title: "SMAA рёбра (luma)",
            format: "RGBA8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "smaa_weights",
            title: "SMAA веса бленда",
            format: "RGBA8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "smaa_output",
            title: "SMAA выход (сглаженный)",
            format: "sRGB8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "sharpened",
            title: "После CAS",
            format: "sRGB8",
            size_hint: "внутр",
            internal: false,
        },
        ResourceNode {
            id: "upscaled",
            title: "FSR EASU (полный)",
            format: "sRGB8",
            size_hint: "полный",
            internal: false,
        },
        // Игровой UI (спайк Этапа 0, docs/ui.md): пишет стадия ui_overlay,
        // читает блит вывода (ui_tex, binding 3 bgl_blit).
        ResourceNode {
            id: "ui overlay",
            title: "Игровой UI (оверлей)",
            format: "sRGB8",
            size_hint: "полный",
            internal: false,
        },
        ResourceNode {
            id: "swapchain",
            title: "Свопчейн",
            format: "sRGB8",
            size_hint: "полный",
            internal: false,
        },
    ];

    let mut topo = Topology {
        passes,
        resources,
        writes: Vec::new(),
        reads: Vec::new(),
    };

    // --- Геометрия -------------------------------------------------------
    // Кулл формирует списки видимого и indirect-аргументы (буфер) — их
    // читают все indirect-дро геометрии.
    w(&mut topo, "gpu_cull", "cull_list");
    r(&mut topo, "gpu_cull", "occlusion_hiz", EdgeKind::PrevFrame);
    // Кастер-списки (38c): shadow_cull пишет буфер — теневые пассы читают
    // (indirect-аргументы) и берут из него инстансы (динамический offset).
    w(&mut topo, "shadow_cull", "shadow_cull_buffer");
    r(
        &mut topo,
        "shadow_csm",
        "shadow_cull_buffer",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "shadow_csm", "shadow_atlas");
    w(&mut topo, "point_shadow", "point_shadow_atlas");
    w(&mut topo, "gbuffer", "light_buffer");
    for res in [
        "gbuffer0",
        "gbuffer1",
        "gbuffer2",
        "sss_profile",
        "depth",
        "velocity",
        "mask",
    ] {
        w(&mut topo, "gbuffer", res);
    }
    r(&mut topo, "gbuffer", "cull_list", EdgeKind::SameFrame);
    // Тесселяция: читает геометрию мешей и data-массив карт, пишет
    // тесселированные буферы (слот LOD0 читает gbuffer этого же кадра).
    r(
        &mut topo,
        "tessellate",
        "mesh_geometry",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "tessellate",
        "material_data_pools",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "tessellate", "tess_geometry");
    r(&mut topo, "gbuffer", "tess_geometry", EdgeKind::SameFrame);
    // Planar reflections (Этап 5): зеркальный рендер до gbuffer — вода
    // (opaque surface-граф) сэмплит таргет фрагментом gbuffer-пасса
    // (позже — отражение прошлого кадра). Списки куллинга главной камеры
    // (приближение v1 — см. passes/planar.rs), тесселированная геометрия.
    // gbuffer ниже читает таргет нодой «Планарное отражение».
    r(
        &mut topo,
        "planar_reflection",
        "cull_list",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "planar_reflection",
        "tess_geometry",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "planar_reflection",
        "env_spec",
        EdgeKind::PrevFrame,
    );
    w(&mut topo, "planar_reflection", "planar_reflect");
    r(&mut topo, "gbuffer", "planar_reflect", EdgeKind::SameFrame);
    // Sample Reflection Probe в surface-графе: rolling capture идёт после
    // gbuffer, поэтому opaque читает последний готовый cube-cache. Baked/
    // custom слоты залиты prepare'ем и уже актуальны. Захват использует
    // capture-safe dummy cube, поэтому обратной SameFrame-зависимости нет.
    r(&mut topo, "gbuffer", "probe_cubes", EdgeKind::PrevFrame);
    r(
        &mut topo,
        "planar_reflection",
        "probe_cubes",
        EdgeKind::PrevFrame,
    );
    // Тени солнца в зеркале (Э4): мини-CSM зеркальной камеры. Списки
    // инстансов — свои CPU (prepare, write_buffer), буферы куллера не
    // читает — входная зависимость только общая геометрия кадра; пишет
    // собственный атлас, который шейдинг зеркала маршит в planar_reflection
    // (флаг debug_extra.z зеркального uniform'а).
    w(&mut topo, "planar_shadow", "planar_shadow_atlas");
    r(
        &mut topo,
        "planar_reflection",
        "planar_shadow_atlas",
        EdgeKind::SameFrame,
    );
    // Мип-цепочка зеркала (Э5): даунсэмпл уровней 1.. (уровень 0 пишет
    // planar_reflection) — до gbuffer, где вода сэмплит таргет с LOD по
    // шероховатости. Чтение прежнего уровня — тот же ресурс planar_reflect.
    w(&mut topo, "planar_mips", "planar_reflect");
    // Z-prepass: те же входы, что у gbuffer (cull-списки + тесселированная
    // геометрия), пишет глубину; gbuffer ниже читает её (Load при активном
    // prepass) и перезаписывает равную величину. Второй `w(gbuffer, depth)`
    // не добавляем — уже есть выше (двойная запись раздвоила бы сокет
    // ресурса на панели).
    r(&mut topo, "depth_prepass", "cull_list", EdgeKind::SameFrame);
    r(
        &mut topo,
        "depth_prepass",
        "tess_geometry",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "depth_prepass", "depth");
    w(&mut topo, "depth_prepass", "occlusion_hiz");
    r(
        &mut topo,
        "gpu_cull_late",
        "occlusion_hiz",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "gpu_cull_late", "cull_list", EdgeKind::SameFrame);
    w(&mut topo, "gpu_cull_late", "cull_list");
    r(
        &mut topo,
        "depth_prepass_late",
        "cull_list",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "depth_prepass_late", "depth");
    // Mesh blend: копия prepass-глубины (без fade-инстансов) → depth_fade;
    // gbuffer сэмплирует её как scene-z для depth-fade (см. fade_depth_copy).
    r(&mut topo, "fade_depth_copy", "depth", EdgeKind::SameFrame);
    // MaterialPass pre-light: draw-листы материала читают ту же геометрию,
    // GBuffer/depth и могут писать любой объявленный target. Статический
    // граф фиксирует anchor-зависимости; точный набор — в layout прохода.
    r(
        &mut topo,
        "material_passes_pre_light",
        "gbuffer0",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "material_passes_pre_light",
        "depth",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "material_passes_pre_light",
        "cull_list",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "material_passes_pre_light", "gbuffer0");
    w(&mut topo, "material_passes_pre_light", "depth");
    // Conservative union for asset-defined attachments; only valid stored
    // producer views are bound. Free compute falls back to the graphics queue.
    w(
        &mut topo,
        "material_passes_pre_light",
        "material_pre_light_targets",
    );
    r(
        &mut topo,
        "ssao",
        "material_pre_light_targets",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "deferred_light",
        "material_pre_light_targets",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "fade_depth_copy", "depth_fade");
    r(&mut topo, "gbuffer", "depth_fade", EdgeKind::SameFrame);
    r(&mut topo, "gbuffer", "depth", EdgeKind::SameFrame);
    // Before transparency the OIT accumulator stores current decal coefficients.
    for res in [
        "oit_accum",
        "gbuffer0",
        "gbuffer1",
        "gbuffer2",
        "velocity",
        "mask",
    ] {
        w(&mut topo, "decals", res);
    }
    r(&mut topo, "decals", "depth", EdgeKind::SameFrame);
    r(&mut topo, "decals", "cull_list", EdgeKind::SameFrame);
    // Wireframe (34d): линии поверх тёмного LightBuffer, глубина read-only
    // (скрытые линии); same indirect-дро, что у gbuffer.
    w(&mut topo, "debug_wireframe", "light_buffer");
    r(&mut topo, "debug_wireframe", "depth", EdgeKind::SameFrame);
    r(
        &mut topo,
        "debug_wireframe",
        "cull_list",
        EdgeKind::SameFrame,
    );
    // Overdraw (34e): аддитивный счётчик слоёв в LightBuffer, без depth.
    w(&mut topo, "debug_overdraw", "light_buffer");
    r(
        &mut topo,
        "debug_overdraw",
        "cull_list",
        EdgeKind::SameFrame,
    );
    // Three physical depth targets: transparent raster is isolated from
    // opaque/GBuffer coverage; composite fragment-depth resolve samples
    // both depths and publishes min(opaque, transparent).
    r(&mut topo, "glass_depth", "cull_list", EdgeKind::SameFrame);
    w(&mut topo, "glass_depth", "depth_transparent");
    r(&mut topo, "composite_depth", "depth", EdgeKind::SameFrame);
    r(
        &mut topo,
        "composite_depth",
        "depth_transparent",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "composite_depth", "depth_merged");
    r(&mut topo, "depth_pyramid", "depth", EdgeKind::SameFrame);
    w(&mut topo, "depth_pyramid", "depth_pyramid");
    w(&mut topo, "depth_pyramid", "occlusion_hiz");

    // --- Экранное затенение ----------------------------------------------
    r(&mut topo, "ssao", "gbuffer1", EdgeKind::SameFrame);
    r(&mut topo, "ssao", "depth", EdgeKind::SameFrame);
    r(&mut topo, "ssao", "depth_pyramid", EdgeKind::SameFrame);
    w(&mut topo, "ssao", "ao_chain");
    w(&mut topo, "ssao", "ssao");
    w(&mut topo, "ssao", "sg_chain");
    // SAO (второй AO, порт GShade AO_SAO): расчёт по глубине; свет-пасс
    // биндит rt.sao всегда (гейт — frame.sao.x в light.wgsl).
    r(&mut topo, "sao", "depth", EdgeKind::SameFrame);
    w(&mut topo, "sao", "sao");

    // --- Тени --------------------------------------------------------------
    r(&mut topo, "shadow_taa", "depth", EdgeKind::SameFrame);
    r(&mut topo, "shadow_taa", "shadow_atlas", EdgeKind::SameFrame);
    r(&mut topo, "shadow_taa", "gbuffer1", EdgeKind::SameFrame);
    r(&mut topo, "shadow_taa", "mask", EdgeKind::SameFrame);
    r(&mut topo, "shadow_taa", "velocity", EdgeKind::SameFrame);
    r(&mut topo, "shadow_taa", "csm_hist", EdgeKind::PrevFrame);
    r(
        &mut topo,
        "shadow_taa",
        "shadow_moments",
        EdgeKind::PrevFrame,
    );
    w(&mut topo, "shadow_taa", "shadow_moments");
    w(&mut topo, "shadow_taa", "shadow_filtered");
    w(&mut topo, "shadow_taa", "shadow_penumbra");
    w(&mut topo, "shadow_taa", "shadow_tiles");
    w(&mut topo, "shadow_taa", "local_shadow_mask");
    r(
        &mut topo,
        "deferred_light",
        "local_shadow_mask",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "shadow_taa", "contact_hist", EdgeKind::PrevFrame);
    r(
        &mut topo,
        "shadow_taa",
        "contact_vgsf_hist",
        EdgeKind::PrevFrame,
    );
    w(&mut topo, "shadow_taa", "contact_vgsf_hist");
    w(&mut topo, "shadow_taa", "shadow_vis");
    w(&mut topo, "shadow_taa", "csm_hist");
    w(&mut topo, "shadow_taa", "contact_hist");
    w(&mut topo, "shadow_taa", "contact_local");
    w(&mut topo, "shadow_taa", "contact_sun");
    w(&mut topo, "shadow_taa", "shadow_hist");

    // --- Свет и непрямое ---------------------------------------------------
    // Sky graphs can sample depth/coverage and the previous TAA image, never
    // this frame's lighting. The environment and its consumers are same-frame.
    r(&mut topo, "sky_bake", "depth", EdgeKind::SameFrame);
    r(&mut topo, "sky_bake", "gbuffer0", EdgeKind::SameFrame);
    r(&mut topo, "sky_bake", "taa_hist", EdgeKind::PrevFrame);
    w(&mut topo, "sky_bake", "sky_bake");
    w(&mut topo, "sky_bake", "aerial");
    r(&mut topo, "volumetric_fog", "aerial", EdgeKind::SameFrame);
    r(
        &mut topo,
        "volumetric_fog",
        "particle_depth_test",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "cloud_shadow", "cloud_sun");
    for pass in [
        "volumetric_fog",
        "lens_flares",
        "planar_reflection",
        "deferred_light",
        "forward_opaque_base",
        "forward_transparent",
    ] {
        r(&mut topo, pass, "cloud_sun", EdgeKind::SameFrame);
    }
    r(&mut topo, "cloud_trace", "depth", EdgeKind::SameFrame);
    r(&mut topo, "cloud_trace", "sky_bake", EdgeKind::SameFrame);
    r(&mut topo, "cloud_trace", "aerial", EdgeKind::SameFrame);
    w(&mut topo, "cloud_trace", "cloud_trace_scatter");
    w(&mut topo, "cloud_trace", "cloud_depth");
    w(&mut topo, "cloud_trace", "cloud_history");
    r(
        &mut topo,
        "cloud_trace",
        "cloud_history",
        EdgeKind::PrevFrame,
    );
    r(
        &mut topo,
        "volumetric_fog",
        "cloud_trace_scatter",
        EdgeKind::SameFrame,
    );
    for consumer in [
        "env_spec",
        "probe_capture",
        "gi_trace",
        "forward_transparent",
        "forward_refraction",
        "path_trace",
    ] {
        r(&mut topo, consumer, "sky_bake", EdgeKind::SameFrame);
    }
    w(&mut topo, "env_spec", "env_spec");
    // Reflection-пробы (Этап 4 плана «аналог HDRP»): захват граней рисует
    // те же CPU-бакеты, что gbuffer/forward_lit (косвенное чтение
    // cull_list/tess_geometry — как у planar_reflection), шейдинг грани
    // сэмплит env-куб/LUT этого же кадра. Запись в куб-кэш — сам факт
    // наличия пасса (rolling-слот), чтение — gi_apply и ssr_fallback;
    // конволюция читает mip0 и пишет мипы 1.. того же ресурса
    // (непересекающиеся подресурсы).
    r(&mut topo, "probe_capture", "cull_list", EdgeKind::SameFrame);
    r(
        &mut topo,
        "probe_capture",
        "tess_geometry",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "probe_capture", "env_spec", EdgeKind::SameFrame);
    w(&mut topo, "probe_capture", "probe_cubes");
    r(
        &mut topo,
        "probe_prefilter",
        "probe_cubes",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "probe_prefilter", "probe_cubes");
    r(&mut topo, "deferred_light", "env_spec", EdgeKind::SameFrame);
    // deferred_light: Load аддитивного света поверх emissive — и запись, и чтение.
    w(&mut topo, "deferred_light", "light_buffer");
    r(
        &mut topo,
        "deferred_light",
        "light_buffer",
        EdgeKind::SameFrame,
    );
    for res in [
        "gbuffer0",
        "gbuffer1",
        "gbuffer2",
        "sss_profile",
        "mask",
        "depth",
        "ssao",
        "sao",
        "shadow_atlas",
        "shadow_hist",
        "contact_local",
    ] {
        r(&mut topo, "deferred_light", res, EdgeKind::SameFrame);
    }
    // indirect_apply (стадия 11) читает накопитель трассировщика, который
    // дописывается стадией 22 ПОЗЖЕ этого кадра — то есть результат
    // предыдущего кадра (feedback-петля, как история TAA).
    r(&mut topo, "indirect_apply", "pt_pol", EdgeKind::PrevFrame);
    r(
        &mut topo,
        "indirect_apply",
        "pt_display",
        EdgeKind::PrevFrame,
    );
    w(&mut topo, "indirect_apply", "light_buffer");
    r(&mut topo, "sky", "sky_bake", EdgeKind::SameFrame);
    r(&mut topo, "sky", "depth", EdgeKind::SameFrame);
    w(&mut topo, "sky", "light_buffer");

    // --- Отражения -----------------------------------------------------------
    // SSR (Этап 2 плана отражений): гейт rough ≤ 0.35 снят — луч джиттерится
    // внутри GGX-лобы (blue-noise, сдвиг по кадру, усредняет TAA); g0 — F0
    // металлов (окраска альбедо) и rough-декод в режимах 1/2. Фолбэк промахов
    // (Этап 3) шейдит оффскрин-попадания NEE и берёт небо из префильтра
    // env_spec — ребро чтения общее с узлом ssr.
    for res in [
        "gbuffer0",
        "gbuffer1",
        "gbuffer2",
        "depth",
        "light_buffer",
        "blue_noise",
        "env_spec",
        "ssao",
        "sao",
        "mask",
    ] {
        r(&mut topo, "ssr", res, EdgeKind::SameFrame);
    }
    // BVH-фолбэк (сабпасс стадии ssr) читает параметры проб (гейт небо-
    // фолбэка в объёме пробы — куб-кэш его касается косвенно).
    r(&mut topo, "ssr", "probe_cubes", EdgeKind::SameFrame);
    // Hi-Z мapч (Этап 1 плана «аналог HDRP»): читает max-пирамиду глубины
    // (сид — depth_merged, тот же ресурс, что читает компакция фолбэка).
    r(&mut topo, "ssr", "depth_pyramid", EdgeKind::SameFrame);
    w(&mut topo, "ssr", "reflect");
    w(&mut topo, "ssr", "ssr_miss");

    // Темпоральный накопитель SSR (Этап 3 плана «аналог HDRP»): читает
    // reflect (SSR + BVH-фолбэк выше), light_buffer (сцена до SSR — база
    // дельты), глубину и velocity (репроекция, идиома fs_taa), GBuffer0/1 и
    // material mask (5/9-tap edge-aware денойз + variance-clamp истории);
    // накапливает только ДЕЛЬТУ отражения (ping-pong ssr_delta, PrevFrame-петля) и
    // пишет композит scene + дельта в ssr_acc — потребители ниже читают
    // ssr_acc всегда. Reset отдаёт текущий кадр с пространственным фильтром;
    // temporal ограничен тремя сэмплами (alpha history = N), single-frame
    // историю не читает.
    r(&mut topo, "ssr_accumulate", "reflect", EdgeKind::SameFrame);
    r(
        &mut topo,
        "ssr_accumulate",
        "light_buffer",
        EdgeKind::SameFrame,
    );
    for res in ["gbuffer0", "gbuffer1", "gbuffer2", "mask", "depth", "velocity"] {
        r(&mut topo, "ssr_accumulate", res, EdgeKind::SameFrame);
    }
    r(
        &mut topo,
        "ssr_accumulate",
        "ssr_delta",
        EdgeKind::PrevFrame,
    );
    w(&mut topo, "ssr_accumulate", "ssr_delta");
    w(&mut topo, "ssr_accumulate", "ssr_acc");

    // --- GI -------------------------------------------------------------------
    // gi_trace читает НАКОПЛЕННЫЙ SSR (ssr_acc) — экранные попадания
    // трассировки берут радианс без стохастического шума.
    for res in ["gbuffer0", "gbuffer1", "depth", "ssr_acc", "light_buffer"] {
        r(&mut topo, "gi_trace", res, EdgeKind::SameFrame);
    }
    w(&mut topo, "gi_trace", "gi");
    // Optional outputs of the directional trace variant (no new stage).
    for res in ["gi_sh_0", "gi_sh_y", "gi_sh_z", "gi_sh_x"] {
        w(&mut topo, "gi_trace", res);
    }
    // Temporal is a subpass of gi_trace. Its history edges explicitly
    // span frames; current -> temporal scratch is internal to the stage.
    for res in [
        "gi_sh_history_0",
        "gi_sh_history_y",
        "gi_sh_history_z",
        "gi_sh_history_x",
        "gi_sh_geometry_history",
    ] {
        r(&mut topo, "gi_trace", res, EdgeKind::PrevFrame);
        w(&mut topo, "gi_trace", res);
    }
    // Spatial reads committed History within gi_trace, then writes Filtered.
    for res in [
        "gi_sh_filtered_0",
        "gi_sh_filtered_y",
        "gi_sh_filtered_z",
        "gi_sh_filtered_x",
    ] {
        w(&mut topo, "gi_trace", res);
    }
    r(&mut topo, "gi_trace", "velocity", EdgeKind::SameFrame);
    r(&mut topo, "gi_trace", "mask", EdgeKind::SameFrame);
    r(&mut topo, "gi_trace", "depth", EdgeKind::SameFrame);
    for res in ["gi", "gbuffer0", "depth", "ssao"] {
        r(&mut topo, "gi_apply", res, EdgeKind::SameFrame);
    }
    // gi_apply: база (b0) — накопленный SSR вместо голого reflect;
    // reflection-пробы (Этап 4 плана «аналог HDRP») — остаток веса после
    // SSR (маска промахов × сфера влияния) добавляется к выходу.
    r(&mut topo, "gi_apply", "ssr_acc", EdgeKind::SameFrame);
    // Probe and sky reflection are already in the SSR radiance.
    for res in [
        "gi_sh_filtered_0",
        "gi_sh_filtered_y",
        "gi_sh_filtered_z",
        "gi_sh_filtered_x",
        "gi_sh_geometry_history",
        "sao",
    ] {
        r(&mut topo, "gi_apply", res, EdgeKind::SameFrame);
    }
    r(&mut topo, "gi_apply", "depth", EdgeKind::SameFrame);
    w(&mut topo, "gi_apply", "gi_applied");

    // --- Поздний custom-lighting (SG-ноды Sample Screen GI / SSR) ---------
    // Читает готовые экранные данные кадра: gi (gi_trace), ssr_delta
    // (ssr_accumulate), главную глубину (Equal-redraw) и gi_applied (Load);
    // replace только location 0 — остальной GBuffer не трогается.
    // Both late layouts sample the same current-frame screen group.
    // gi_applied is preserved by Load, never sampled from its writable mip.
    for pass in ["custom_indirect", "forward_opaque_resolve"] {
        for res in [
            "gi",
            "ssr_delta",
            "depth",
            "gi_applied",
            "cull_list",
            "gi_sh_filtered_0",
            "gi_sh_filtered_y",
            "gi_sh_filtered_z",
            "gi_sh_filtered_x",
            "gi_sh_geometry_history",
            "gbuffer1",
            "mask",
            "contact_sun",
            "contact_local",
        ] {
            r(&mut topo, pass, res, EdgeKind::SameFrame);
        }
        w(&mut topo, pass, "gi_applied");
    }

    // --- Прозрачное и атмосфера ------------------------------------------------
    r(&mut topo, "particles", "depth", EdgeKind::SameFrame);
    r(&mut topo, "particles", "depth_fade", EdgeKind::SameFrame);
    r(
        &mut topo,
        "particles",
        "depth_transparent",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "particles", "velocity", EdgeKind::SameFrame);
    r(&mut topo, "particles", "mask", EdgeKind::SameFrame);
    r(&mut topo, "particles", "gi_applied", EdgeKind::SameFrame);
    w(&mut topo, "particles", "particle_depth_test");
    w(&mut topo, "particles", "depth_fade");
    w(&mut topo, "particles", "depth_transparent");
    for resource in ["depth", "depth_transparent"] {
        r(
            &mut topo,
            "composite_depth_late",
            resource,
            EdgeKind::SameFrame,
        );
    }
    w(&mut topo, "composite_depth_late", "depth_merged");
    w(&mut topo, "particles", "velocity");
    w(&mut topo, "particles", "mask");
    w(&mut topo, "particles", "gi_applied");
    // Мировой канвас (Этап 4.10): бейк → текстура → квад (паритет частиц:
    // пишет в gi_applied, читает depth).
    // Both froxel fog and Shader Graph Volume sample opaque depth, CSM and
    // point/spot shadow atlases; keep their read dependencies explicit.
    for resource in ["depth", "shadow_atlas", "point_shadow_atlas", "gi_applied"] {
        r(&mut topo, "volumetric_fog", resource, EdgeKind::SameFrame);
    }
    r(&mut topo, "volumetric_fog", "reflect", EdgeKind::SameFrame);
    w(&mut topo, "volumetric_fog", "fog_volume");
    r(
        &mut topo,
        "volumetric_fog",
        "fog_volume",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "volumetric_fog", "fogged");
    w(&mut topo, "volumetric_fog", "fog_mask");

    // Hot-air: grab fogged → scene_color, затем запись искажения в fogged.
    r(
        &mut topo,
        "particles_distortion",
        "fogged",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "particles_distortion",
        "depth",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "particles_distortion",
        "scene_color",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "particles_distortion", "scene_color");
    w(&mut topo, "particles_distortion", "fogged");
    // MaterialPass post-fog: overlay в fogged после частиц, до стекла.
    r(
        &mut topo,
        "material_passes_post_fog",
        "fogged",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "material_passes_post_fog",
        "depth",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "material_passes_post_fog",
        "cull_list",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "material_passes_post_fog", "fogged");
    w(&mut topo, "material_passes_post_fog", "depth");

    // --- Forward (непрозрачный) ------------------------------------------------
    // Читает gi_apply (gi_applied), пишет туда же (replace поверх deferred);
    // depth read-only; световой набор — shadow_vis/ssao/sao/point_atlas/probes
    // по паритету; списки — третий регион кулл-буфера.
    r(
        &mut topo,
        "forward_opaque_base",
        "light_buffer",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "forward_opaque_base",
        "cull_list",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "forward_opaque_base",
        "depth",
        EdgeKind::SameFrame,
    );
    for pass in ["forward_opaque_base", "forward_opaque_resolve"] {
        for resource in ["gbuffer0", "gbuffer1", "gbuffer2", "mask"] {
            r(&mut topo, pass, resource, EdgeKind::SameFrame);
        }
        r(&mut topo, pass, "env_spec", EdgeKind::SameFrame);
        for res in [
            "shadow_hist",
            "local_shadow_mask",
            "ssao",
            "probe_cubes",
            "depth_fade",
        ] {
            r(&mut topo, pass, res, EdgeKind::SameFrame);
        }
    }
    r(
        &mut topo,
        "forward_opaque_resolve",
        "oit_accum",
        EdgeKind::SameFrame,
    );
    for res in ["contact_sun", "contact_local"] {
        r(&mut topo, "forward_opaque_base", res, EdgeKind::SameFrame);
    }
    w(&mut topo, "forward_opaque_base", "light_buffer");
    // MaterialPass post-light: overlay поверх готового gi_applied.
    r(
        &mut topo,
        "material_passes_post_light",
        "gi_applied",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "material_passes_post_light",
        "depth",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "material_passes_post_light",
        "cull_list",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "material_passes_post_light", "gi_applied");
    w(&mut topo, "material_passes_post_light", "depth");

    // --- Стекло -------------------------------------------------------------
    // HDR grab and mip updates happen before transparent color. The pyramid
    // writes scene_color and the non-base mip levels of gi_applied, never the
    // texture currently bound as a transparent color attachment.
    r(
        &mut topo,
        "forward_scene_color_pyramid",
        "fogged",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "forward_scene_color_pyramid",
        "gi_applied",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "forward_scene_color_pyramid", "scene_color");
    w(&mut topo, "forward_scene_color_pyramid", "gi_applied");
    for stage in ["forward_transparent", "forward_refraction"] {
        r(&mut topo, stage, "cull_list", EdgeKind::SameFrame);
        r(&mut topo, stage, "scene_color", EdgeKind::SameFrame);
        r(&mut topo, stage, "gi_applied", EdgeKind::SameFrame);
        r(&mut topo, stage, "depth", EdgeKind::SameFrame);
        w(&mut topo, stage, "transparency_color");
    }
    // Sorted layered refraction snapshots the previous transparency_color
    // into scene_color (mip 0), then rebuilds its mip chain before the next
    // refractive draw. Commands are sequential inside forward_refraction:
    // copying and sampling never overlap with a writable color attachment.
    w(&mut topo, "forward_refraction", "scene_color");
    w(&mut topo, "forward_refraction", "glass_forward_depth");
    w(&mut topo, "forward_refraction", "glass_motion_depth");
    // Capture → sort → argument gating → material replay are explicitly ordered
    // inside one graphics encoder. Debug path reads the same GPU decision, not a delayed statistic.
    w(&mut topo, "forward_refraction", "hybrid_visibility");
    w(&mut topo, "forward_refraction", "hybrid_commands");
    r(
        &mut topo,
        "forward_transparency_resolve",
        "hybrid_commands",
        EdgeKind::SameFrame,
    );
    // Transparent velocity is cleared during forward_transparent and updated
    // immediately after each sorted HDR batch. The terminal resolve samples
    // it and composites over opaque velocity before TAA.
    for stage in ["forward_transparent", "forward_refraction"] {
        w(&mut topo, stage, "transparent_motion");
    }
    r(
        &mut topo,
        "forward_transparency_resolve",
        "transparent_motion",
        EdgeKind::SameFrame,
    );
    // forward_transparent owns both mutually exclusive implementations:
    // sorted HDR writes transparency_color, weighted OIT writes these three
    // accumulators. Neutral clears make the terminal resolve mode-agnostic.
    for resource in ["oit_accum", "oit_reveal", "oit_additive"] {
        w(&mut topo, "forward_transparent", resource);
        r(
            &mut topo,
            "forward_transparency_resolve",
            resource,
            EdgeKind::SameFrame,
        );
    }
    r(
        &mut topo,
        "forward_transparency_resolve",
        "transparency_color",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "forward_transparency_resolve", "fogged");
    w(&mut topo, "forward_transparency_resolve", "velocity");

    // --- Оверлеи редактора ------------------------------------------------------
    r(&mut topo, "surface_flash", "depth", EdgeKind::SameFrame);
    r(&mut topo, "surface_flash", "fogged", EdgeKind::SameFrame);
    w(&mut topo, "surface_flash", "fogged");
    r(&mut topo, "editor_grid", "depth", EdgeKind::SameFrame);
    r(&mut topo, "editor_grid", "fogged", EdgeKind::SameFrame);
    w(&mut topo, "editor_grid", "fogged");
    // Контур выделения (Unity-стиль): маска по глубине → край в fogged.
    r(&mut topo, "editor_outline", "depth", EdgeKind::SameFrame);
    w(&mut topo, "editor_outline", "selection_mask");
    r(
        &mut topo,
        "editor_outline",
        "selection_mask",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "editor_outline", "fogged", EdgeKind::SameFrame);
    w(&mut topo, "editor_outline", "fogged");

    // --- TAA -----------------------------------------------------------------
    r(&mut topo, "taa", "fogged", EdgeKind::SameFrame);
    r(&mut topo, "taa", "fog_mask", EdgeKind::SameFrame);
    r(&mut topo, "taa", "velocity", EdgeKind::SameFrame);
    // TAA samples transparent coverage on sky pixels.
    r(&mut topo, "taa", "transparent_motion", EdgeKind::SameFrame);
    r(&mut topo, "taa", "taa_hist", EdgeKind::PrevFrame);
    w(&mut topo, "taa", "taa_hist");
    w(&mut topo, "taa", "taa_out");
    // Authored Before TAA subpasses may ping-pong through the existing HDR
    // scratch. Their final A is consumed by resolve and strict raw-history
    // capture before the later HDR chain may overwrite it.
    w(&mut topo, "taa", "post_ping");
    r(&mut topo, "taa", "post_ping", EdgeKind::SameFrame);

    // --- Path tracer --------------------------------------------------------------
    for res in [
        "gbuffer0",
        "gbuffer1",
        "gbuffer2",
        "depth_merged",
        "light_buffer",
    ] {
        r(&mut topo, "path_trace", res, EdgeKind::SameFrame);
    }
    w(&mut topo, "path_trace", "pt_display");
    w(&mut topo, "path_trace", "pt_pol");
    w(&mut topo, "path_trace", "pt_depth_hist");
    r(
        &mut topo,
        "path_trace",
        "pt_depth_hist",
        EdgeKind::PrevFrame,
    );

    // --- Пост-обработка ---------------------------------------------------------
    for input in [
        "taa_out",
        "velocity",
        "transparent_motion",
        "depth",
        "depth_merged",
    ] {
        r(&mut topo, "motion_blur", input, EdgeKind::SameFrame);
    }
    w(&mut topo, "motion_blur", "post_ping");
    for input in ["taa_out", "post_ping"] {
        r(&mut topo, "local_exposure", input, EdgeKind::SameFrame);
    }
    w(&mut topo, "local_exposure", "post_ping");
    r(&mut topo, "shader_post", "taa_out", EdgeKind::SameFrame);
    w(&mut topo, "shader_post", "post_ping");
    r(&mut topo, "shader_post", "post_ping", EdgeKind::SameFrame);
    r(&mut topo, "dof", "taa_out", EdgeKind::SameFrame);
    r(&mut topo, "dof", "post_ping", EdgeKind::SameFrame);
    r(&mut topo, "dof", "depth_merged", EdgeKind::SameFrame);
    w(&mut topo, "dof", "post_ping");
    r(&mut topo, "bloom_down", "taa_out", EdgeKind::SameFrame);
    r(&mut topo, "bloom_down", "post_ping", EdgeKind::SameFrame);
    w(&mut topo, "bloom_down", "bloom_d");
    r(&mut topo, "bloom_up", "bloom_d", EdgeKind::SameFrame);
    // A selected immutable dirt mask is consumed inside the last upsample;
    // no second fullscreen pass or mutable cross-stage mask dependency.
    w(&mut topo, "bloom_up", "bloom_u");
    r(&mut topo, "exposure", "taa_out", EdgeKind::SameFrame);
    r(&mut topo, "exposure", "post_ping", EdgeKind::SameFrame);
    r(&mut topo, "lens_flares", "taa_out", EdgeKind::SameFrame);
    r(&mut topo, "lens_flares", "post_ping", EdgeKind::SameFrame);
    r(
        &mut topo,
        "lens_flares",
        "depth_merged",
        EdgeKind::SameFrame,
    );
    // Optional directional pyramid is private to this stage. Its final add loads
    // the sun-only result (when present) and publishes the same flares attachment.
    w(&mut topo, "lens_flares", "flares");
    r(&mut topo, "post_composite", "taa_out", EdgeKind::SameFrame);
    r(
        &mut topo,
        "post_composite",
        "post_ping",
        EdgeKind::SameFrame,
    );
    // Дебаг-вью 48 (Ssr) вычитает light_raw из НАКОПЛЕННОГО SSR (b13).
    r(&mut topo, "post_composite", "ssr_acc", EdgeKind::SameFrame);
    r(&mut topo, "post_composite", "bloom_u", EdgeKind::SameFrame);
    r(&mut topo, "post_composite", "flares", EdgeKind::SameFrame);
    r(&mut topo, "post_composite", "mask", EdgeKind::SameFrame);
    r(&mut topo, "post_composite", "ssao", EdgeKind::SameFrame);
    r(
        &mut topo,
        "post_composite",
        "light_buffer",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "post_composite", "gbuffer0", EdgeKind::SameFrame);
    r(&mut topo, "post_composite", "gi", EdgeKind::SameFrame);
    r(
        &mut topo,
        "post_composite",
        "shadow_vis",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "post_composite",
        "pt_display",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "post_composite",
        "depth_pyramid",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "post_composite",
        "contact_sun",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "post_composite",
        "contact_local",
        EdgeKind::SameFrame,
    );
    // Conditional producer-time inspection; no texture or commands on the normal path.
    for pass in [
        "glass_depth",
        "forward_scene_color_pyramid",
        "forward_transparency_resolve",
    ] {
        w(&mut topo, pass, "intermediate");
    }
    r(&mut topo, "glass_depth", "depth", EdgeKind::SameFrame);
    w(
        &mut topo,
        "forward_transparent",
        "diagnostic_refraction_delta",
    );
    w(
        &mut topo,
        "forward_refraction",
        "diagnostic_refraction_delta",
    );
    r(
        &mut topo,
        "forward_transparency_resolve",
        "diagnostic_refraction_delta",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "post_composite", "intermediate");
    // Optional display-referred subpasses reuse the later CAS target as
    // scratch; the chain always ends in intermediate before AA or CAS.
    w(&mut topo, "post_composite", "sharpened");
    r(
        &mut topo,
        "post_composite",
        "sharpened",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "post_composite",
        "intermediate",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "dlaa_edge", "intermediate", EdgeKind::SameFrame);
    w(&mut topo, "dlaa_edge", "dlaa");
    r(&mut topo, "dlaa_fuse", "dlaa", EdgeKind::SameFrame);
    w(&mut topo, "dlaa_fuse", "intermediate");
    r(&mut topo, "smaa_edge", "intermediate", EdgeKind::SameFrame);
    w(&mut topo, "smaa_edge", "smaa_edges");
    r(&mut topo, "smaa_weights", "smaa_edges", EdgeKind::SameFrame);
    w(&mut topo, "smaa_weights", "smaa_weights");
    r(&mut topo, "smaa_blend", "intermediate", EdgeKind::SameFrame);
    r(&mut topo, "smaa_blend", "smaa_weights", EdgeKind::SameFrame);
    w(&mut topo, "smaa_blend", "smaa_output");
    r(
        &mut topo,
        "cas_sharpen",
        "intermediate",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "cas_sharpen", "smaa_output", EdgeKind::SameFrame);
    w(&mut topo, "cas_sharpen", "sharpened");
    r(&mut topo, "ui_overlay", "sharpened", EdgeKind::SameFrame);
    w(&mut topo, "ui_overlay", "ui overlay");
    r(
        &mut topo,
        "blit_to_swapchain",
        "ui overlay",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "blit_to_swapchain",
        "sharpened",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "blit_to_swapchain",
        "intermediate",
        EdgeKind::SameFrame,
    ); // CAS bypass
    w(&mut topo, "blit_to_swapchain", "upscaled");
    r(
        &mut topo,
        "blit_to_swapchain",
        "upscaled",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "blit_to_swapchain", "swapchain");

    topo
}

/// Ребро «пасс пишет ресурс» (дедуп в таблице).
fn w(topo: &mut Topology, pass: &str, res: &str) {
    let e = (topo.pass(pass), topo.resource(res));
    if !topo.writes.contains(&e) {
        topo.writes.push(e);
    }
}

/// Ребро «пасс читает ресурс» (дедуп в таблице).
fn r(topo: &mut Topology, pass: &str, res: &str, kind: EdgeKind) {
    let e = (topo.pass(pass), topo.resource(res), kind);
    if !topo.reads.contains(&e) {
        topo.reads.push(e);
    }
}

// ---------------------------------------------------------------------------
// Отчёт исполнения кадра
// ---------------------------------------------------------------------------

/// Итоги одной стадии кадра (параллельно [`crate::default_stages`]).
#[derive(Default, Clone)]
pub struct StageReport {
    /// Стадия записывала GPU-работу.
    pub ran: bool,
    /// Ранний выход и причина (дебаг-гейт, выключенный эффект, пустой вход).
    pub skip: Option<&'static str>,
    /// GPU-пассы стадии в порядке записи (`note_pass`), с повторами
    /// («shadow cascade» ×4, «bloom down 0..4»).
    pub sub_passes: Vec<String>,
    /// Пара query-слотов GPU-таймера параллельно `sub_passes`: явная привязка
    /// GPU-пасса к паре (begin/end) своего пасса, а не позиция в общем списке.
    /// None — пасс без таймстампа: copy/uninstrumented метка, тайминги
    /// выключены или слоты кадра кончились.
    pub sub_pass_pairs: Vec<Option<u32>>,
    /// CPU-время стадии (замер в `encode_stages`).
    pub cpu_ms: f32,
    /// GPU-время стадии, мс (сумма по парам своих пассов; таймстампы
    /// прошлого кадра; 0 — тайминги выключены/нет).
    pub gpu_ms: f32,
    /// GPU-мс по пассам (параллельно `sub_passes`): детализация клика
    /// в панели «Профайлер».
    pub pass_gpu_ms: Vec<f32>,
}

/// Логическая идентичность GPU-пасса кадра (этап 4). Пары query-слотов
/// выдаёт атомарный курсор и они меняются от кадра к кадру (параллельный
/// энкод раздаёт их вне канонического порядка), поэтому мс читаются из
/// readback ПРОШЛОГО кадра и подбираются по этой идентичности, а не по
/// текущему номеру пары.
#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
pub struct PassKey {
    /// Индекс стадии в каноническом списке.
    pub stage: usize,
    /// Метка пасса (`sub_passes`).
    pub label: String,
    /// Вхождение метки внутри стадии (кэскады теней, мипы bloom).
    pub occurrence: u32,
}

/// Ключи пассов отчёта с их парами query-слотов: `(пара, ключ)`. Пары —
/// запись текущего кадра; чтение прошлого кадра идёт по ключу.
pub type PassPairKeys = Vec<(u32, PassKey)>;

/// Плотный вектор ключей по номеру пары (индекс = `pair`), с заглушками в
/// незанятых слотах. Пары кадра выдаются из 0 шагом 2, дыр не бывает.
pub fn keys_by_pair(pairs: PassPairKeys) -> Vec<PassKey> {
    let len = pairs
        .iter()
        .map(|(pair, _)| *pair as usize + 1)
        .max()
        .unwrap_or(0);
    let mut out = vec![PassKey::default(); len];
    for (pair, key) in pairs {
        if let Some(slot) = out.get_mut(pair as usize) {
            *slot = key;
        }
    }
    out
}

/// Отчёт исполнения кадра: собирается в [`crate::stage::encode_stages`]
/// пассами через [`crate::FrameContext::note_pass`]/`note_skip` (пары
/// таймстампов пишет `gpu_stamp`); кадровые CPU-тайминги дозаписывает
/// рендер-поток после present ([`FrameReport::set_frame_timing`]).
/// Stable GPU categories for the opt-in detailed substep capture.
pub const CLOTH_GPU_PHASES: [&str; 8] = [
    "predict_finish",
    "broadphase",
    "elastic",
    "contact",
    "neural",
    "dat",
    "damage",
    "hooks",
];

/// Keep in the same order as graphon_deform::solver::gpu_schedule::profile_kernel.
pub const CLOTH_GPU_KERNELS: [&str; 20] = [
    "NedoReduce",
    "NedoEncode",
    "NedoRestrict",
    "NedoCoarse1",
    "SuperClear",
    "SuperRestrict",
    "SuperHop1",
    "SuperHop2",
    "SuperProlong",
    "NedoCoarse2",
    "NedoProlong",
    "NedoUpdate",
    "NedoFinish",
    "HashClear",
    "HashInsert",
    "HashQuery",
    "HashClearEE",
    "HashInsertEE",
    "HashQueryEE",
    "BuildIndirect",
];

pub const CLOTH_GPU_PEER_KERNELS: [&str; 6] = [
    "PeerExpand",
    "PeerRefitVT",
    "PeerRefitEE",
    "PeerQueryCombined",
    "PeerQueryVT",
    "PeerQueryEE",
];

#[derive(Clone, Copy, Debug, Default)]
pub struct ClothProfile {
    pub fixed_step_budget: u32,
    pub max_sampled_motion: f32,
    pub broadphase_reuse_objects: u32,
    pub broadphase_refresh_objects: u32,
    pub damage_readback_requests: u32,
    pub damage_probe_requests: u32,
    pub damage_probes: u32,
    pub damage_probe_pending_objects: u32,
    pub damage_structural_events: u64,
    pub contact_readback_requests: u32,
    pub damage_pending_objects: u32,
    pub contact_pending_objects: u32,
    pub simulation_deferred_objects: u32,
    pub gpu_backpressure_frames: u32,
    /// Maximum discarded simulation time among instances, not their sum.
    pub dropped_simulation_ms: f32,
    // All cloth instances, current frame; internal solver dispatches only.
    pub direct_dispatches: u64,
    pub indirect_dispatches: u64,
    pub direct_workgroups: u64,
    pub iterations: u64,
    pub hook_calls: u64,
    pub solver_submissions: u64,
    pub kernel_dispatches: [u64; 20],
    pub kernel_workgroups: [u64; 20],
    // First invocation per named kernel in the sampled GPU substep.
    pub gpu_kernel_pairs: u32,
    pub gpu_kernel_expected: u32,
    pub gpu_kernel_ms: [Option<f32>; 20],
    pub sequence: u64,
    pub objects: u32,
    pub completed_objects: u32,
    pub failed: bool,
    pub sim_vertices: u64,
    pub render_vertices: u64,
    pub fixed_steps: u32,
    pub substeps: u32,
    pub backlog_ms: f32,
    pub total_backlog_ms: f32,
    pub backlog_object: u64,
    pub rebuilds: u32,
    pub topology_changes: u32,
    pub contact_growths: u32,
    pub contact_probes: u32,
    pub sampled_vt_pairs: u64,
    pub sampled_ee_pairs: u64,
    pub contact_overflow_bits: u32,
    pub damage_readbacks: u32,
    pub vt_capacity: u64,
    pub ee_capacity: u64,
    pub worst_object: u64,
    pub worst_object_ms: f32,
    pub broadphase_ms: f32,
    pub total_ms: f32,
    pub setup_ms: f32,
    pub solver_ms: f32,
    /// Final frame-batch flush outside per-object solver wall times.
    pub batch_finalize_ms: f32,
    /// Inclusive shared-batch overhead, not additive to solver wall time.
    pub batch_encode_ms: f32,
    pub batch_submit_ms: f32,
    pub batch_map_ms: f32,
    pub batch_maps: u64,
    pub peer_batch_dispatches: u64,
    pub peer_legacy_dispatches: u64,
    pub peer_refits: u64,
    pub peer_reused_substeps: u64,
    pub peer_query_dispatches: u64,
    pub spread_deferred_objects: u32,
    pub quiet_objects: u32,
    pub gpu_peer_pairs: u32,
    pub gpu_peer_expected: u32,
    pub gpu_peer_ms: [Option<f32>; 6],
    pub collider_ms: f32,
    pub encode_ms: f32,
    pub submit_ms: f32,
    pub hooks_ms: f32,
    pub contact_readback_ms: f32,
    pub reconstruction_ms: f32,
    pub damage_readback_ms: f32,
    pub topology_ms: f32,
    pub publish_ms: f32,
    // Asynchronous GPU sample, explicitly tagged with its original sequence.
    pub gpu_sequence: u64,
    pub gpu_solver_ms: Option<f32>,
    pub gpu_reconstruction_ms: Option<f32>,
    pub gpu_pairs: u32,
    pub gpu_expected_pairs: u32,
    pub gpu_detail_supported: bool,
    pub gpu_detail_object: u64,
    pub gpu_detail_pairs: u32,
    pub gpu_detail_expected: u32,
    pub gpu_detail_ms: [Option<f32>; 8],
}

/// CPU-observed graphics queue progress around swapchain acquire.
/// A completion callback can be delivered late by polling: latency is not
/// pure GPU execution time, and pending counts are not GPU timestamps.
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuQueueObservation {
    pub pending_before: u32,
    pub pending_after: u32,
    pub oldest_pending_ms: f32,
    pub completed_frame: u64,
    pub completion_latency_ms: Option<f32>,
    pub poll_ms: f32,
    pub saturated: bool,
}

/// Per-frame CPU scheduling and live nominal planar resource bytes (not driver residency).
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanarFrameStats {
    pub scheduled: usize,
    pub resident: usize,
    pub reused_clean: usize,
    pub dirty_deferred: usize,
    pub invalid_no_published: usize,
    pub budget: usize,
    pub capture_bytes: u64,
    pub publication_bytes: u64,
    pub atlas_bytes: u64,
    pub buffer_bytes: u64,
    pub dummy_bytes: u64,
}

impl PlanarFrameStats {
    pub fn total_bytes(self) -> u64 {
        self.capture_bytes + self.publication_bytes + self.atlas_bytes + self.buffer_bytes + self.dummy_bytes
    }
}

/// A scene-stage command segment, not a GPU timestamp interval. A split
/// encoded with a single hardware queue remains Graphics here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExecutionQueue {
    Graphics,
    Compute,
}

/// One invocation inside a physical encoder. A single logical stage (native
/// TAA) can be visited in multiple encoders; the range addresses its final
/// StageReport so labels, repeated occurrences and timestamp identities agree.
#[derive(Clone, Debug)]
pub struct StageVisit {
    pub stage: usize,
    pub name: &'static str,
    pub sub_passes: std::ops::Range<usize>,
    pub skipped: Option<&'static str>,
    pub cpu_ms: f32,
}

#[derive(Clone, Debug)]
pub struct ExecutionSegment {
    pub index: usize,
    pub queue: ExecutionQueue,
    pub label: &'static str,
    pub visits: Vec<StageVisit>,
}

/// The observed command stream. Segments are in engine command-buffer
/// assembly order. Independent graphics/compute segments may overlap on GPU;
/// adjacency across queues is not a GPU dependency or a measured interval.
#[derive(Clone, Debug, Default)]
pub struct FrameExecution {
    pub scene_serial: u64,
    pub pre_scene: Vec<&'static str>,
    pub segments: Vec<ExecutionSegment>,
    pub separate_timer_resolve: bool,
}

#[derive(Default, Clone)]
pub struct FrameReport {
    pub execution: FrameExecution,
    // Range-local scratch: moved into the published segment after worker join.
    visit_order: Vec<StageVisit>,
    /// Effective scene order; stage IDs in reports and the resource inventory stay stable.
    pub post_effect_order: crate::snapshot::PostEffectOrder,
    /// A named GPU sample (possibly from an earlier frame); never used to route rendering.
    pub transparency_status: Option<String>,
    pub planar: Option<PlanarFrameStats>,
    /// Opaque main-thread editor build ID for this submitted frame, if any.
    pub editor_build_id: Option<u64>,
    pub profiler_stream_id: u64,
    pub webray_context: Option<crate::profiler_export::WebRayContext>,
    pub resolved_profiler_gpu: Option<crate::profiler_export::ResolvedProfilerGpu>,
    pub resolved_profiler_audit: Option<crate::profiler_audit::ResolvedProfilerAudit>,
    pub cloth: ClothProfile,
    pub queue_observation: Option<GpuQueueObservation>,
    /// CPU-observed interval between completed present calls, not scanout timing.
    pub render_present_interval_ms: Option<f32>,
    pub frame_index: u64,
    pub render_scale: f32,
    /// `play_update` + `World::update` на главном потоке, мс.
    pub update_ms: f32,
    /// `World::extract` на главном потоке, мс.
    pub extract_ms: f32,
    /// Полное кодирование кадра (`Renderer::render`), мс.
    pub encode_ms: f32,
    /// Acquire свопчейна, включая retries/reconfigure, мс.
    pub acquire_ms: f32,
    /// CPU-замеры захвата поверхности, независимые от GPU timestamps.
    pub acquire_profile: Option<graphon_gfx::AcquireProfile>,
    /// CPU-подготовка до стадий внутри encode (CSM + uniforms/write_buffer),
    /// мс. Заполняет рендерер при `take_frame_report`.
    pub prep_ms: f32,
    /// Детализация prepare и внешних интервалов encode последнего кадра.
    /// Тот же источник, что использует scatter_perf_smoke.
    pub prep_parts: crate::stage::PrepBreakdown,
    pub encode_parts: crate::stage::EncodeBreakdown,
    /// GPU gap from end of D1 to start of D2, including semaphore dependency,
    /// queue scheduling and barriers. Previous readback; None when unavailable.
    /// Not an isolated semaphore duration and not included in pass totals.
    pub async_graphics_join_gap_ms: Option<f32>,
    /// Записи renderer_prepare, отправленные через StagingBelt.
    pub upload_belt_writes: u32,
    pub upload_belt_bytes: u64,
    /// Записи renderer_prepare, оставленные на прямом queue.write_buffer пути.
    /// Записи самих стадий в эти счётчики не входят.
    pub upload_direct_writes: u32,
    pub upload_direct_bytes: u64,
    /// Прямые записи renderer_prepare крупнее 64 КиБ: при включённом belt
    /// допустимы только для невыровненных данных.
    pub upload_direct_large_writes: u32,
    /// Пауза конвейера между кадрами: от прошлого present до конца ожидания
    /// пейсера (предпросмотры/подготовка + сон пейсера + ожидание кадра от
    /// главного потока), мс.
    pub present_wait_ms: f32,
    /// Poll/collect и запуск previews после present до пейсера, мс.
    /// `present_wait_ms - post_present_ms` — преимущественно сон пейсера.
    pub post_present_ms: f32,
    /// Синхронные preview/readback-пути (ожидание map + связанный copy/decode),
    /// мс. Неблокирующие timer/occlusion сюда не входят.
    pub readback_wait_ms: f32,
    /// `Queue::present` и фиксация момента present, мс.
    pub present_ms: f32,
    /// Постановка command buffer сцены в очередь, мс.
    pub submit_ms: f32,
    /// Параллельно стадиям конвейера.
    pub stages: Vec<StageReport>,
    /// Индекс стадии, заполняемой прямо сейчас.
    cursor: usize,
}

impl FrameReport {
    pub fn new(frame_index: u64, render_scale: f32, stage_count: usize) -> Self {
        FrameReport {
            execution: Default::default(),
            visit_order: Vec::new(),
            post_effect_order: Default::default(),
            transparency_status: None,
            planar: None,
            editor_build_id: None,
            profiler_stream_id: 0,
            webray_context: None,
            resolved_profiler_gpu: None,
            resolved_profiler_audit: None,
            cloth: ClothProfile::default(),
            queue_observation: None,
            render_present_interval_ms: None,
            frame_index,
            render_scale,
            update_ms: 0.0,
            extract_ms: 0.0,
            encode_ms: 0.0,
            acquire_ms: 0.0,
            acquire_profile: None,
            prep_ms: 0.0,
            prep_parts: crate::stage::PrepBreakdown::default(),
            encode_parts: crate::stage::EncodeBreakdown::default(),
            async_graphics_join_gap_ms: None,
            upload_belt_writes: 0,
            upload_belt_bytes: 0,
            upload_direct_writes: 0,
            upload_direct_bytes: 0,
            upload_direct_large_writes: 0,
            present_wait_ms: 0.0,
            post_present_ms: 0.0,
            readback_wait_ms: 0.0,
            present_ms: 0.0,
            submit_ms: 0.0,
            stages: vec![StageReport::default(); stage_count],
            cursor: 0,
        }
    }

    /// Пустой отчёт (тесты/сброс). В кадре диапазоны берут `mem::take`.
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        FrameReport::default()
    }

    /// Переключает курсор на стадию `index` и сбрасывает её запись.
    pub fn begin_stage(&mut self, index: usize) {
        self.cursor = index;
        if let Some(stage) = self.stages.get_mut(index) {
            *stage = StageReport::default();
        }
    }

    /// Called only at an actual entry into an encoder's graphics/compute loop.
    pub(crate) fn begin_execution_stage(&mut self, stage: usize, name: &'static str, capture: bool) {
        self.begin_stage(stage);
        if !capture {
            return;
        }
        self.visit_order.push(StageVisit {
            stage, name, sub_passes: 0..0, skipped: None, cpu_ms: 0.0,
        });
    }

    pub(crate) fn take_execution_segment(
        &mut self,
        index: usize,
        queue: ExecutionQueue,
        label: &'static str,
        split_offsets: &mut [usize],
    ) -> ExecutionSegment {
        let mut visits = std::mem::take(&mut self.visit_order);
        for visit in &mut visits {
            let local = &self.stages[visit.stage];
            // Empty offsets for the common path: all stage IDs are unique.
            // If a stage spans queues, offsets address its concatenated report.
            let offset = split_offsets.get_mut(visit.stage);
            let start = offset.as_deref().copied().unwrap_or(0);
            visit.sub_passes = start..start + local.sub_passes.len();
            visit.skipped = local.skip;
            visit.cpu_ms = local.cpu_ms;
            if let Some(offset) = offset {
                *offset = visit.sub_passes.end;
            }
        }
        ExecutionSegment { index, queue, label, visits }
    }

    /// Ранний выход стадии (до любых `note_pass`): причина — в панель.
    pub fn note_skip(&mut self, reason: &'static str) {
        if let Some(stage) = self.stages.get_mut(self.cursor) {
            stage.ran = false;
            stage.skip = Some(reason);
        }
    }

    /// GPU-пасс стадии без пары таймстампов (copy/uninstrumented метка).
    pub fn note_pass(&mut self, label: impl Into<String>) {
        self.note_pass_gpu(label, None);
    }

    /// GPU-пасс стадии с парой query-слотов GPU-таймера: `pair` — индекс пары
    /// в `GpuTimer::last_pass_ms` (None — без тайминга). Пары шлёт
    /// [`crate::FrameContext::gpu_stamp`]/`gpu_stamp_compute`; отчёт
    /// привязывает время к пассу по ней, а не по порядку записи.
    pub(crate) fn note_pass_gpu(&mut self, label: impl Into<String>, pair: Option<u32>) {
        let Some(stage) = self.stages.get_mut(self.cursor) else {
            return;
        };
        stage.ran = true;
        stage.sub_passes.push(label.into());
        stage.sub_pass_pairs.push(pair);
    }

    /// Фиксирует CPU-время стадии после `run`.
    pub fn end_stage(&mut self, cpu_ms: f32) {
        if let Some(stage) = self.stages.get_mut(self.cursor) {
            stage.cpu_ms = cpu_ms;
            if stage.skip.is_none() {
                stage.ran = true;
            }
        }
    }

    /// Слияние отчёта диапазона стадий (этап 4: параллельный энкод).
    /// Диапазонный отчёт индексируется абсолютными номерами стадий —
    /// переносятся записи `range`, остальные остаются как есть. Канонический
    /// порядок задаёт вызывающий (последовательные вызовы по возрастанию).
    pub fn merge_range(&mut self, other: &FrameReport, range: std::ops::Range<usize>) {
        let end = range.end.min(self.stages.len()).min(other.stages.len());
        let start = range.start.min(end);
        self.merge_stages(other, start..end);
    }

    /// The physical HDR stage order may differ from the stable profiler IDs.
    pub(crate) fn merge_stages(&mut self, other: &FrameReport, ids: impl Iterator<Item = usize>) {
        if let Some(context) = other.webray_context {
            self.webray_context = Some(context);
        }
        for i in ids {
            self.stages[i] = other.stages[i].clone();
        }
    }

    /// Отчёт стадии (None — индекс вне таблицы).
    pub fn stage(&self, index: usize) -> Option<&StageReport> {
        self.stages.get(index)
    }

    /// Распределение GPU-мс по пассам стадий: каждый пасс берёт время своей
    /// пары query-слотов (`sub_pass_pairs`), а не позицию в общем списке —
    /// copy/uninstrumented пассы не сдвигают чужие замеры. Пасс без пары или
    /// пара вне прочитанного readback'а — 0, без паники.
    ///
    /// ВНИМАНИЕ: пары — запись ТЕКУЩЕГО кадра, а readback — прошлого; для
    /// живого кадра используйте [`Self::assign_gpu_ms_by_key`]. Метод
    /// оставлен для тестов/ручных отчётов, где пары заведомо согласованы.
    pub fn assign_gpu_ms(&mut self, last_pass_ms: &[f32]) {
        for stage in self.stages.iter_mut() {
            stage.pass_gpu_ms.clear();
            stage
                .pass_gpu_ms
                .extend(stage.sub_pass_pairs.iter().map(|pair| {
                    pair.and_then(|p| last_pass_ms.get(p as usize))
                        .copied()
                        .unwrap_or(0.0)
                }));
            // Пассы с note_pass (без пары) получают нули: длина pass_gpu_ms
            // остаётся параллельной sub_passes.
            stage.pass_gpu_ms.resize(stage.sub_passes.len(), 0.0);
            stage.gpu_ms = stage.pass_gpu_ms.iter().sum();
        }
    }

    /// Логические ключи пассов отчёта с текущими парами query-слотов.
    /// Сохраняются вместе с resolve кадра: следующий кадр подберёт мс по
    /// [`PassKey`], а не по номеру пары.
    pub fn pair_keys(&self) -> PassPairKeys {
        let mut out = Vec::new();
        for (stage_idx, stage) in self.stages.iter().enumerate() {
            let mut seen: HashMap<&str, u32> = HashMap::new();
            for (label, pair) in stage.sub_passes.iter().zip(stage.sub_pass_pairs.iter()) {
                let occurrence = seen.entry(label.as_str()).or_insert(0);
                let key = PassKey {
                    stage: stage_idx,
                    label: label.clone(),
                    occurrence: *occurrence,
                };
                *occurrence += 1;
                if let Some(pair) = pair {
                    out.push((*pair, key));
                }
            }
        }
        out
    }

    /// Native dither records one logical stage in three physical encoders.
    /// Per-range keys must continue occurrences from previous ranges, including
    /// untimed labels. Other stages are complete within their owning range.
    pub(crate) fn pair_keys_continuing_stage(
        &self,
        split_stage: usize,
        prior: &mut HashMap<String, u32>,
    ) -> PassPairKeys {
        let mut pairs = self.pair_keys();
        let Some(stage) = self.stages.get(split_stage) else { return pairs };
        for (_, key) in &mut pairs {
            if key.stage == split_stage {
                key.occurrence += prior.get(&key.label).copied().unwrap_or(0);
            }
        }
        for label in &stage.sub_passes {
            if let Some(count) = prior.get_mut(label.as_str()) {
                *count += 1;
            } else {
                prior.insert(label.clone(), 1);
            }
        }
        pairs
    }

    /// Заполнение GPU-мс по логическому совпадению с предыдущим кадром:
    /// `last_pass_ms[i]` — время пары `i` прошлого кадра, `last_keys[i]` —
    /// ключ этой пары. Гейты/порядок раздачи пар между кадрами могут
    /// меняться (стадия пропущена, параллельный энкод выдал пары иначе) —
    /// совпадение ищется по `(стадия, метка, вхождение)`. Пасс без пары в
    /// прошлом кадре — 0 мс, без сдвига чужих замеров.
    pub fn assign_gpu_ms_by_key(&mut self, last_pass_ms: &[f32], last_keys: &[PassKey]) {
        let mut prev: HashMap<&PassKey, f32> = HashMap::with_capacity(last_pass_ms.len());
        for (i, ms) in last_pass_ms.iter().enumerate() {
            if let Some(key) = last_keys.get(i) {
                prev.insert(key, *ms);
            }
        }
        for (stage_idx, stage) in self.stages.iter_mut().enumerate() {
            let mut seen: HashMap<&str, u32> = HashMap::new();
            let mut times = Vec::with_capacity(stage.sub_passes.len());
            for label in &stage.sub_passes {
                let occurrence = seen.entry(label.as_str()).or_insert(0);
                let key = PassKey {
                    stage: stage_idx,
                    label: label.clone(),
                    occurrence: *occurrence,
                };
                *occurrence += 1;
                times.push(prev.get(&key).copied().unwrap_or(0.0));
            }
            stage.pass_gpu_ms = times;
            stage.gpu_ms = stage.pass_gpu_ms.iter().sum();
        }
    }

    /// Дозапись кадровых CPU-таймингов рендер-потоком (после present):
    /// [`Self::encode_ms`]/[`Self::present_wait_ms`]/[`Self::submit_ms`].
    pub fn set_frame_timing(&mut self, encode_ms: f32, present_wait_ms: f32, submit_ms: f32) {
        self.encode_ms = encode_ms;
        self.present_wait_ms = present_wait_ms;
        self.submit_ms = submit_ms;
    }

    pub fn set_main_timing(&mut self, update_ms: f32, extract_ms: f32) {
        self.update_ms = update_ms;
        self.extract_ms = extract_ms;
    }

    pub fn set_tail_timing(
        &mut self,
        readback_wait_ms: f32,
        present_ms: f32,
        acquire_ms: f32,
        post_present_ms: f32,
    ) {
        self.readback_wait_ms = readback_wait_ms;
        self.present_ms = present_ms;
        self.acquire_ms = acquire_ms;
        self.post_present_ms = post_present_ms;
    }
}

/// Общая ячейка «отчёт последнего кадра»: рендер-поток пишет,
/// UI-поток читает. Создаётся на main до спавна рендер-потока.
pub type ReportSlot = Arc<Mutex<Option<FrameReport>>>;

/// Новая пустая ячейка отчёта.
pub fn report_slot() -> ReportSlot {
    Arc::new(Mutex::new(None))
}

/// Результат окклюзионного куллинга одного кадра: пары (object_id, флаг)
/// по позиции — зеркало списка инстансов рендерера того кадра. Флаг 1 =
/// окклюзирован (extract его фильтрует). Readback идёт с лагом в кадр-два;
/// гистерезис на GPU не даёт флагу мигать.
#[derive(Clone)]
pub struct OcclusionFlags {
    /// object_id инстансов кадра (параллельно flags).
    pub ids: Vec<u64>,
    /// Флаг видимости: 0 = видим, 1 = окклюзирован.
    pub flags: Vec<u32>,
}

/// Ячейка «флаги окклюзии последнего готового readback'а».
pub type OcclusionSlot = Arc<Mutex<Option<Arc<OcclusionFlags>>>>;

/// Новая пустая ячейка флагов окклюзии.
pub fn occlusion_slot() -> OcclusionSlot {
    Arc::new(Mutex::new(None))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Топология построена ровно из стадий `default_stages`, в том же порядке.
    #[test]
    fn split_stage_keys_continue_across_untimed_labels_and_physical_queues() {
        let mut prior = HashMap::new();
        let mut prefix = FrameReport::new(1, 1.0, 3);
        prefix.begin_stage(0);
        prefix.note_pass_gpu("repeat", Some(7));
        prefix.note_pass("repeat");
        let mut middle = FrameReport::new(1, 1.0, 3);
        middle.begin_stage(0);
        middle.note_pass_gpu("repeat", Some(2));
        let mut tail = FrameReport::new(1, 1.0, 3);
        tail.begin_stage(0);
        tail.note_pass_gpu("repeat", Some(0));
        tail.begin_stage(2);
        tail.note_pass_gpu("repeat", Some(4));
        let keys: Vec<_> = [&prefix, &middle, &tail]
            .into_iter()
            .flat_map(|part| part.pair_keys_continuing_stage(0, &mut prior))
            .map(|(pair, key)| (pair, key.stage, key.occurrence))
            .collect();
        assert_eq!(keys, [(7, 0, 0), (2, 0, 2), (0, 0, 3), (4, 2, 0)]);
    }

    #[test]
    fn closed_frame_capture_keeps_profiler_but_allocates_no_visits() {
        let mut part = FrameReport::new(1, 1.0, 1);
        part.begin_execution_stage(0, "draw", false);
        part.note_pass("draw");
        part.end_stage(1.0);
        assert!(part.stages[0].ran);
        assert!(part.visit_order.capacity() == 0 && part.execution.segments.capacity() == 0);
    }

    #[test]
    fn execution_keeps_observed_order_slices_and_physical_queue() {
        let mut offsets = vec![0; 3];
        let mut graphics = FrameReport::new(1, 1.0, 3);
        graphics.begin_execution_stage(2, "post", true);
        graphics.note_pass("working HDR");
        graphics.end_stage(1.0);
        graphics.begin_execution_stage(0, "taa", true);
        graphics.note_pass("repeat");
        graphics.end_stage(2.0);
        let mut compute = FrameReport::new(1, 1.0, 3);
        compute.begin_execution_stage(0, "taa", true);
        compute.note_pass("repeat");
        compute.end_stage(3.0);
        let mut tail = FrameReport::new(1, 1.0, 3);
        tail.begin_execution_stage(0, "taa", true);
        tail.note_pass("history");
        tail.end_stage(4.0);
        tail.begin_execution_stage(1, "idle", true);
        tail.note_skip("gate");

        let mut observed = FrameExecution::default();
        for (mut part, queue) in [
            (graphics, ExecutionQueue::Graphics),
            (compute, ExecutionQueue::Compute),
            (tail, ExecutionQueue::Graphics),
        ] {
            observed.segments.push(part.take_execution_segment(
                observed.segments.len(), queue, "segment", &mut offsets,
            ));
        }
        let visits: Vec<_> = observed.segments.iter().flat_map(|s| &s.visits).collect();
        assert_eq!(visits.iter().map(|v| v.stage).collect::<Vec<_>>(), [2, 0, 0, 0, 1]);
        assert_eq!(observed.segments[1].queue, ExecutionQueue::Compute);
        assert_eq!(visits[1].sub_passes, 0..1);
        assert_eq!(visits[2].sub_passes, 1..2);
        assert_eq!(visits[3].sub_passes, 2..3);
        assert_eq!(visits[2].cpu_ms, 3.0);
        assert_eq!(visits[4].sub_passes, 0..0);
        assert_eq!(visits[4].skipped, Some("gate"));
    }

    #[test]
    fn topology_matches_stages() {
        let topo = topology();
        let stage_names: Vec<&str> = crate::default_stages().iter().map(|s| s.name).collect();
        let topo_names: Vec<&str> = topo.passes.iter().map(|p| p.name).collect();
        assert_eq!(stage_names, topo_names);
    }

    #[test]
    fn ibl_bakes_current_sky_before_lighting() {
        let t = topology();
        let planar = t.pass("planar_reflection");
        assert!(planar < t.pass("sky_bake"));
        assert!(t
            .reads
            .contains(&(planar, t.resource("env_spec"), EdgeKind::PrevFrame)));
        assert!(!t
            .reads
            .contains(&(planar, t.resource("env_spec"), EdgeKind::SameFrame)));
        for (writer, texture, reader) in [
            ("sky_bake", "sky_bake", "env_spec"),
            ("env_spec", "env_spec", "probe_capture"),
            ("env_spec", "env_spec", "deferred_light"),
            ("env_spec", "env_spec", "forward_opaque_base"),
            ("env_spec", "env_spec", "ssr"),
        ] {
            let (w, id, r) = (t.pass(writer), t.resource(texture), t.pass(reader));
            assert!(w < r, "{writer} must run before {reader}");
            assert!(t.writes.contains(&(w, id)));
            assert!(t.reads.contains(&(r, id, EdgeKind::SameFrame)));
            assert!(!t.reads.contains(&(r, id, EdgeKind::PrevFrame)));
            assert!(t
                .concurrent_hazards(w..w + 1, r..r + 1)
                .contains(&ConcurrentHazard {
                    resource: id,
                    kind: ConcurrentHazardKind::ReadAfterWrite
                }));
        }
    }

    #[test]
    fn concurrent_queue_hazards_classify_raw_war_waw() {
        let topo = topology();
        let alone = |name| {
            let pass = topo.pass(name);
            pass..pass + 1
        };
        let resource = topo.resource("ssao");
        let raw = topo.concurrent_hazards(alone("ssao"), alone("deferred_light"));
        assert!(raw.contains(&ConcurrentHazard {
            resource,
            kind: ConcurrentHazardKind::ReadAfterWrite,
        }));

        let buffer = topo.resource("light_buffer");
        let war = topo.concurrent_hazards(alone("ssr"), alone("forward_opaque_resolve"));
        // A later resource writer cannot race with an earlier reader; the
        // merged-HDR Late Resolve path does not write light_buffer.
        assert!(!war.contains(&ConcurrentHazard {
            resource: buffer,
            kind: ConcurrentHazardKind::WriteAfterRead,
        }));

        let war = topo.concurrent_hazards(alone("ssr"), alone("post_composite"));
        assert!(!war.iter().any(|hazard| hazard.resource == buffer
            && hazard.kind == ConcurrentHazardKind::WriteAfterRead));

        let waw = topo.concurrent_hazards(alone("sky"), alone("forward_opaque_base"));
        assert!(waw.contains(&ConcurrentHazard {
            resource: buffer,
            kind: ConcurrentHazardKind::WriteAfterWrite,
        }));
    }

    /// Forward must publish same-frame radiance before SSR/GI consume it.
    /// A PrevFrame history edge is intentional only for the SSR delta feedback.
    #[test]
    fn forward_screen_space_resources_follow_producers() {
        let topo = topology();
        let chain = [
            ("fade_depth_copy", "depth_fade", "forward_opaque_base"),
            ("fade_depth_copy", "depth_fade", "forward_opaque_resolve"),
            ("shadow_taa", "shadow_hist", "forward_opaque_resolve"),
            ("shadow_taa", "contact_sun", "forward_opaque_resolve"),
            ("ssr_accumulate", "ssr_delta", "forward_opaque_resolve"),
            ("gi_trace", "gi", "forward_opaque_resolve"),
            ("forward_opaque_base", "light_buffer", "ssr"),
            ("forward_opaque_base", "light_buffer", "ssr_accumulate"),
            ("indirect_apply", "light_buffer", "gi_trace"),
            ("ssr_accumulate", "ssr_acc", "gi_trace"),
            ("ssr_accumulate", "ssr_acc", "gi_apply"),
            ("gi_trace", "gi", "gi_apply"),
            ("gi_apply", "gi_applied", "forward_opaque_resolve"),
        ];
        for (producer, resource, consumer) in chain {
            let writer = topo.pass(producer);
            let reader = topo.pass(consumer);
            let target = topo.resource(resource);
            assert!(writer < reader, "{producer} must precede {consumer}");
            assert!(
                topo.writes.contains(&(writer, target)),
                "{producer} must write {resource}"
            );
            assert!(
                topo.reads.contains(&(reader, target, EdgeKind::SameFrame)),
                "{consumer} must read current-frame {resource}"
            );
        }
        let accumulator = topo.pass("ssr_accumulate");
        let delta = topo.resource("ssr_delta");
        assert!(topo.writes.contains(&(accumulator, delta)));
        assert!(topo
            .reads
            .contains(&(accumulator, delta, EdgeKind::PrevFrame)));
        assert!(!topo
            .reads
            .contains(&(accumulator, delta, EdgeKind::SameFrame)));
    }

    /// The scene-color grab must be a separate producer, ordered after fog
    /// and post-fog passes but before transparent draws and temporal resolve.
    #[test]
    fn forward_transparency_reads_completed_scene_pyramid() {
        let topo = topology();
        let passes = crate::default_stages();
        let index = |name| passes.iter().position(|stage| stage.name == name).unwrap();
        assert!(index("volumetric_fog") < index("forward_scene_color_pyramid"));
        assert!(index("particles_distortion") < index("forward_scene_color_pyramid"));
        assert!(index("material_passes_post_fog") < index("forward_scene_color_pyramid"));
        assert!(index("forward_scene_color_pyramid") < index("forward_transparent"));
        assert!(index("forward_transparent") < index("forward_refraction"));
        assert!(index("forward_refraction") < index("forward_transparency_resolve"));
        assert!(index("forward_transparency_resolve") < index("taa"));

        let pyramid = topo.pass("forward_scene_color_pyramid");
        let glass = topo.pass("forward_transparent");
        let scene = topo.resource("scene_color");
        let fogged = topo.resource("fogged");
        let gi = topo.resource("gi_applied");
        assert!(topo.reads.contains(&(pyramid, fogged, EdgeKind::SameFrame)));
        assert!(topo.reads.contains(&(pyramid, gi, EdgeKind::SameFrame)));
        assert!(topo.writes.contains(&(pyramid, scene)));
        assert!(topo.reads.contains(&(glass, scene, EdgeKind::SameFrame)));
        assert!(!topo.writes.contains(&(glass, scene)));
        let trans = topo.resource("transparency_color");
        let refraction = topo.pass("forward_refraction");
        assert!(
            topo.writes.contains(&(refraction, scene)),
            "each refractive layer refreshes its screen-color source"
        );
        let resolve = topo.pass("forward_transparency_resolve");
        assert!(topo.writes.contains(&(glass, trans)));
        assert!(topo
            .reads
            .contains(&(refraction, scene, EdgeKind::SameFrame)));
        assert!(topo.writes.contains(&(refraction, trans)));
        assert!(topo.reads.contains(&(resolve, trans, EdgeKind::SameFrame)));
        for resource in ["oit_accum", "oit_reveal", "oit_additive"] {
            let resource = topo.resource(resource);
            assert!(topo.writes.contains(&(glass, resource)));
            assert!(topo
                .reads
                .contains(&(resolve, resource, EdgeKind::SameFrame)));
        }
        assert!(topo.writes.contains(&(resolve, fogged)));
        assert!(!topo.writes.contains(&(glass, fogged)));
        assert!(!topo.writes.contains(&(refraction, fogged)));
    }

    /// Every stage boundary of the transparent HDR and depth paths has a
    /// producer/consumer hazard that must be ordered or explicitly fenced.
    /// This also catches accidentally dropping the SameFrame ownership
    /// contract when new Shader Graph or particle passes are introduced.
    #[test]
    fn transparent_p0_hazards_and_stage_ownership() {
        let topo = topology();
        let alone = |name| {
            let at = topo.pass(name);
            at..at + 1
        };
        let contains = |from, to, resource, kind| {
            topo.concurrent_hazards(alone(from), alone(to))
                .contains(&ConcurrentHazard {
                    resource: topo.resource(resource),
                    kind,
                })
        };
        assert!(contains(
            "glass_depth",
            "composite_depth",
            "depth_transparent",
            ConcurrentHazardKind::ReadAfterWrite,
        ));
        assert!(contains(
            "particles",
            "composite_depth_late",
            "depth_transparent",
            ConcurrentHazardKind::ReadAfterWrite,
        ));
        assert!(contains(
            "composite_depth",
            "composite_depth_late",
            "depth_merged",
            ConcurrentHazardKind::WriteAfterWrite,
        ));
        assert!(contains(
            "forward_scene_color_pyramid",
            "forward_transparent",
            "scene_color",
            ConcurrentHazardKind::ReadAfterWrite,
        ));
        assert!(contains(
            "forward_transparent",
            "forward_refraction",
            "transparency_color",
            ConcurrentHazardKind::WriteAfterWrite,
        ));
        assert!(contains(
            "forward_refraction",
            "forward_transparency_resolve",
            "transparency_color",
            ConcurrentHazardKind::ReadAfterWrite,
        ));
        for resource in ["oit_accum", "oit_reveal", "oit_additive"] {
            assert!(contains(
                "forward_transparent",
                "forward_transparency_resolve",
                resource,
                ConcurrentHazardKind::ReadAfterWrite,
            ));
        }
        // The transparency stages are graphics command ranges; they must
        // never be hoisted onto a queue that overlaps their own producers.
        let deps = topo.same_frame_deps();
        for (producer, consumer) in [
            ("glass_depth", "composite_depth"),
            ("particles", "composite_depth_late"),
            ("forward_scene_color_pyramid", "forward_transparent"),
            ("forward_transparent", "forward_transparency_resolve"),
            ("forward_refraction", "forward_transparency_resolve"),
        ] {
            assert!(
                deps.contains(&(topo.pass(producer), topo.pass(consumer))),
                "missing SameFrame dependency {producer} -> {consumer}"
            );
        }
        let opaque = topo.resource("depth");
        for name in [
            "glass_depth",
            "composite_depth",
            "particles",
            "composite_depth_late",
            "forward_transparent",
            "forward_refraction",
            "forward_transparency_resolve",
        ] {
            assert!(
                !topo.writes.contains(&(topo.pass(name), opaque)),
                "{name} must not mutate OpaqueDepth",
            );
        }
    }

    /// Screen-space opaque shading must trace the surface described by GBuffer.
    /// Glass-composited depth is reserved for its own transparent consumers.
    #[test]
    fn opaque_screen_space_stages_read_opaque_depth() {
        let topo = topology();
        let depth = topo.resource("depth");
        let merged = topo.resource("depth_merged");
        for stage in [
            "depth_pyramid",
            "ssao",
            "sao",
            "ssr",
            "gi_trace",
            "gi_apply",
        ] {
            let pass = topo.pass(stage);
            assert!(
                topo.reads.contains(&(pass, depth, EdgeKind::SameFrame)),
                "{stage} must use opaque depth to match its GBuffer inputs"
            );
            assert!(
                !topo.reads.contains(&(pass, merged, EdgeKind::SameFrame)),
                "{stage} must not combine transparent depth and opaque GBuffer"
            );
        }
        let transparent = topo.resource("depth_transparent");
        assert_ne!(transparent, depth);
        assert_ne!(transparent, merged);
        assert!(topo
            .writes
            .contains(&(topo.pass("glass_depth"), transparent)));
        assert!(topo
            .reads
            .contains(&(topo.pass("composite_depth"), depth, EdgeKind::SameFrame,)));
        assert!(topo.reads.contains(&(
            topo.pass("composite_depth"),
            transparent,
            EdgeKind::SameFrame,
        )));
        assert!(topo
            .writes
            .contains(&(topo.pass("composite_depth"), merged)));
        assert!(!topo.writes.contains(&(topo.pass("glass_depth"), merged)));
        let particles = topo.pass("particles");
        let late = topo.pass("composite_depth_late");
        assert!(topo
            .reads
            .contains(&(late, transparent, EdgeKind::SameFrame,)));
        assert!(topo.writes.contains(&(particles, transparent)));
        assert!(topo.writes.contains(&(late, merged)));
        assert!(!topo.writes.contains(&(particles, depth)));

        let groups = include_str!("resources/groups.rs");
        let opaque_start = groups.find("let depth_pyramid_seed =").unwrap();
        let opaque_end = groups.find("let composite_groups =").unwrap();
        assert!(!groups[opaque_start..opaque_end].contains("tex(&rt.depth_merged)"));
        let ssr_fallback = groups.find("let ssr_fallback").unwrap();
        assert!(!groups[ssr_fallback..].contains("tex(&rt.depth_merged)"));
        assert!(groups.contains("resource: tex(&rt.depth_merged)"));
    }

    /// У каждого пасса есть хотя бы одно ребро; свопчейн — терминальный.
    #[test]
    fn every_pass_is_connected() {
        let topo = topology();
        for (i, pass) in topo.passes.iter().enumerate() {
            let connected = !topo.writes_of(i).is_empty() || !topo.reads_of(i).is_empty();
            assert!(connected, "пасс {} вне графа", pass.name);
        }
        let swap = topo.resource("swapchain");
        assert!(
            !topo.reads.iter().any(|(_, r, _)| *r == swap),
            "свопчейн никто не читает"
        );
    }

    /// Подграф текущего кадра ациклен (по нему считается раскладка панели);
    /// циклы обязаны жить только в рёбрах PrevFrame.
    #[test]
    fn same_frame_subgraph_is_acyclic() {
        let topo = topology();
        let deps = topo.same_frame_deps();
        let n = topo.passes.len();
        let mut indegree = vec![0usize; n];
        let mut adj = vec![Vec::new(); n];
        for (from, to) in &deps {
            adj[*from].push(*to);
            indegree[*to] += 1;
        }
        let mut queue: Vec<usize> = (0..n).filter(|i| indegree[*i] == 0).collect();
        let mut visited = 0;
        while let Some(i) = queue.pop() {
            visited += 1;
            for &j in &adj[i] {
                indegree[j] -= 1;
                if indegree[j] == 0 {
                    queue.push(j);
                }
            }
        }
        assert_eq!(visited, n, "цикл в SameFrame-рёбрах — раскладка невозможна");
    }

    /// Рёбра ссылаются только на существующие пассы и ресурсы (lookup
    /// паникует на опечатке — тест фиксирует это на всех таблицах).
    #[test]
    fn edges_resolve() {
        let topo = topology();
        assert!(!topo.writes.is_empty());
        assert!(!topo.reads.is_empty());
        // Ровно одно ребро в свопчейн — запись вывода.
        assert_eq!(
            topo.writes
                .iter()
                .filter(|(_, r)| topo.resources[*r].id == "swapchain")
                .count(),
            1
        );
    }

    /// Ранний выход не перечёркивает под-пассы, end_stage не будит пропущенную.
    #[test]
    fn report_skip_and_pass_order() {
        let mut report = FrameReport::new(7, 1.0, 3);
        report.begin_stage(1);
        report.note_skip("нет солнца");
        assert!(!report.stage(1).unwrap().ran);
        assert_eq!(report.stage(1).unwrap().skip, Some("нет солнца"));

        report.begin_stage(2);
        report.note_pass("taa");
        report.note_pass("taa readback");
        report.end_stage(0.42);
        let stage = report.stage(2).unwrap();
        assert!(stage.ran);
        assert_eq!(stage.sub_passes, vec!["taa", "taa readback"]);
        assert!((stage.cpu_ms - 0.42).abs() < 1e-6);
        assert_eq!(report.frame_index, 7);
    }

    /// Агрегация GPU-мс по стадиям: пасс берёт время своей пары слотов;
    /// стадия без пассов — пропуск; пары соседних стадий не сдвигаются.
    #[test]
    fn assign_gpu_ms_pairs_by_pass_order() {
        let mut report = FrameReport::new(1, 1.0, 4);
        // Стадия 0: 2 пасса (пары 0,1), стадия 1: 1 (пара 2), стадия 2: 0
        // (skip), стадия 3: 3 (пары 3,4,5).
        for (i, pairs) in [(0usize, vec![0u32, 1]), (1, vec![2]), (3, vec![3, 4, 5])] {
            report.begin_stage(i);
            for (k, pair) in pairs.into_iter().enumerate() {
                report.note_pass_gpu(format!("p{i}_{k}"), Some(pair));
            }
            report.end_stage(0.1);
        }
        // Ровно 6 слотов: суммы 1+2, 4, 8+16+32; per-pass детализация.
        let ms: Vec<f32> = vec![1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
        report.assign_gpu_ms(&ms);
        assert!((report.stage(0).unwrap().gpu_ms - 3.0).abs() < 1e-6);
        assert_eq!(report.stage(0).unwrap().pass_gpu_ms, vec![1.0, 2.0]);
        assert!((report.stage(1).unwrap().gpu_ms - 4.0).abs() < 1e-6);
        assert_eq!(report.stage(1).unwrap().pass_gpu_ms, vec![4.0]);
        assert_eq!(report.stage(2).unwrap().gpu_ms, 0.0);
        assert!(report.stage(2).unwrap().pass_gpu_ms.is_empty());
        assert!((report.stage(3).unwrap().gpu_ms - 56.0).abs() < 1e-6);
        assert_eq!(report.stage(3).unwrap().pass_gpu_ms, vec![8.0, 16.0, 32.0]);
        // Обрезанный readback (3 слота на 6 пассов): хвост нулевой, паники нет.
        let mut cut = FrameReport::new(2, 1.0, 1);
        cut.begin_stage(0);
        for pair in 0..6 {
            cut.note_pass_gpu("p", Some(pair));
        }
        cut.end_stage(0.1);
        cut.assign_gpu_ms(&[1.0, 2.0, 4.0]);
        assert!((cut.stage(0).unwrap().gpu_ms - 7.0).abs() < 1e-6);
        assert_eq!(
            cut.stage(0).unwrap().pass_gpu_ms,
            vec![1.0, 2.0, 4.0, 0.0, 0.0, 0.0]
        );
        // Пустой разбор: все нули, без паники.
        cut.assign_gpu_ms(&[]);
        assert_eq!(cut.stage(0).unwrap().gpu_ms, 0.0);
    }

    /// Явная привязка пар: пассы без таймстампа (copy/uninstrumented и
    /// переполнение слотов) не сдвигают чужие замеры; пары вне capacity
    /// readback'а дают 0; время пары не обязано расти по порядку записи.
    #[test]
    fn assign_gpu_ms_uses_explicit_pairs() {
        let mut report = FrameReport::new(4, 1.0, 3);
        // Стадия 0: copy-пасс без пары, затем instrumented пасс с парой 1
        // (порядок пар не совпадает с порядком записи).
        report.begin_stage(0);
        report.note_pass("scene color copy");
        report.note_pass_gpu("glass forward", Some(1));
        report.end_stage(0.2);
        // Стадия 1: пасс вне capacity readback'а (пара 7 из 4 слотов).
        report.begin_stage(1);
        report.note_pass_gpu("ssr", Some(7));
        report.end_stage(0.1);
        // Стадия 2: три пасса, у среднего слоты кончились (None).
        report.begin_stage(2);
        report.note_pass_gpu("planar shadow cascade 0", Some(0));
        report.note_pass_gpu("planar shadow cascade 1", None);
        report.note_pass_gpu("planar shadow cascade 2", Some(2));
        report.end_stage(0.3);
        // Читаются только слоты 0..4 кадра: пары 0,1,2,3.
        let ms = [0.5f32, 1.5, 2.5, 3.5];
        report.assign_gpu_ms(&ms);
        let s0 = report.stage(0).unwrap();
        assert_eq!(s0.sub_pass_pairs, vec![None, Some(1)]);
        assert_eq!(s0.pass_gpu_ms, vec![0.0, 1.5]);
        assert!((s0.gpu_ms - 1.5).abs() < 1e-6);
        let s1 = report.stage(1).unwrap();
        assert_eq!(s1.pass_gpu_ms, vec![0.0]);
        assert_eq!(s1.gpu_ms, 0.0);
        let s2 = report.stage(2).unwrap();
        assert_eq!(s2.pass_gpu_ms, vec![0.5, 0.0, 2.5]);
        assert!((s2.gpu_ms - 3.0).abs() < 1e-6);
        // Имена пассов для perf-smoke не изменились.
        assert_eq!(s1.sub_passes, vec!["ssr"]);
        assert_eq!(s2.sub_passes[0], "planar shadow cascade 0");
    }

    /// Ячейка отчёта пересекает границу потоков (рендер пишет, UI читает).
    #[test]
    fn report_slot_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ReportSlot>();
    }

    /// Readback прошлого кадра индексируется его парами, а текущий кадр мог
    /// получить пары в другом порядке (атомарный курсор/параллельный энкод):
    /// мс подбираются по логическому пассу, а не по номеру пары.
    #[test]
    fn gpu_ms_follow_logical_pass_not_current_pair() {
        let mut prev = FrameReport::new(0, 1.0, 4);
        prev.begin_stage(2);
        prev.note_pass_gpu("ssr", Some(0));
        prev.end_stage(0.0);
        prev.begin_stage(3);
        prev.note_pass_gpu("bloom down 0", Some(1));
        prev.end_stage(0.0);
        let ms = [2.0f32, 5.0];
        let keys = keys_by_pair(prev.pair_keys());
        assert_eq!(
            keys,
            vec![
                PassKey {
                    stage: 2,
                    label: "ssr".into(),
                    occurrence: 0
                },
                PassKey {
                    stage: 3,
                    label: "bloom down 0".into(),
                    occurrence: 0
                },
            ]
        );

        // Текущий кадр: ssr получил пару 1, bloom — пару 0 (курсор раздал
        // иначе), taa включился и пары не получил (слоты исчерпаны).
        let mut cur = FrameReport::new(1, 1.0, 4);
        cur.begin_stage(3);
        cur.note_pass_gpu("bloom down 0", Some(0));
        cur.end_stage(0.0);
        cur.begin_stage(2);
        cur.note_pass_gpu("ssr", Some(1));
        cur.end_stage(0.0);
        cur.begin_stage(0);
        cur.note_pass_gpu("taa", None);
        cur.end_stage(0.0);

        cur.assign_gpu_ms_by_key(&ms, &keys);
        assert!((cur.stage(0).unwrap().gpu_ms - 0.0).abs() < 1e-6);
        assert!((cur.stage(2).unwrap().gpu_ms - 2.0).abs() < 1e-6);
        assert!((cur.stage(3).unwrap().gpu_ms - 5.0).abs() < 1e-6);
        // Пара 1 текущего кадра — не ssr в прошлом кадре: старая привязка
        // по паре дала бы ssr 5.0 мс (чужой bloom).
        assert!((cur.stage(2).unwrap().gpu_ms - 5.0).abs() > 1e-6);
    }

    /// Смена гейтов между кадрами: стадия, пропущенная в прошлом кадре, не
    /// забирает чужие мс, а вернувшись — получает свои по вхождению метки.
    #[test]
    fn gpu_ms_survive_gate_changes_and_occurrence() {
        // Прошлый кадр: ssao пропущен (skip, пассов нет), bloom_down дал две
        // метки-мипа с парами 0 и 1.
        let mut prev = FrameReport::new(0, 1.0, 3);
        prev.begin_stage(1);
        prev.note_skip("ssao выключен");
        prev.begin_stage(2);
        prev.note_pass_gpu("bloom down 0", Some(0));
        prev.note_pass_gpu("bloom down 1", Some(1));
        prev.end_stage(0.0);
        let ms = [4.0f32, 6.0];
        let keys = keys_by_pair(prev.pair_keys());

        // Текущий кадр: ssao включился и занял пару 0, мипы bloom получили
        // пары 1 и 2 (сдвиг из-за включённой стадии).
        let mut cur = FrameReport::new(1, 1.0, 3);
        cur.begin_stage(1);
        cur.note_pass_gpu("ssao", Some(0));
        cur.end_stage(0.0);
        cur.begin_stage(2);
        cur.note_pass_gpu("bloom down 0", Some(1));
        cur.note_pass_gpu("bloom down 1", Some(2));
        cur.end_stage(0.0);
        cur.assign_gpu_ms_by_key(&ms, &keys);
        assert_eq!(cur.stage(1).unwrap().gpu_ms, 0.0, "новый пасс без истории");
        assert_eq!(
            cur.stage(2).unwrap().pass_gpu_ms,
            vec![4.0, 6.0],
            "мипы сопоставлены по вхождению, а не по номеру пары"
        );
        assert!((cur.stage(2).unwrap().gpu_ms - 10.0).abs() < 1e-6);
    }

    /// Слияние отчётов диапазонов (этап 4): стадии переносятся по индексу,
    /// пропуски/пассы/CPU-мс сохраняются, кадровые поля диапазона не важны.
    #[test]
    fn merge_range_keeps_stage_index_layout() {
        let mut full = FrameReport::new(9, 1.0, 5);
        // Диапазон 0: стадии 0..2.
        let mut r0 = FrameReport::new(9, 1.0, 5);
        r0.begin_stage(0);
        r0.note_pass_gpu("gpu_cull", Some(0));
        r0.end_stage(0.5);
        r0.begin_stage(1);
        r0.note_skip("нет солнца");
        // Диапазон 1: стадии 3..5 (стадия 2 не кодировалась этим диапазоном).
        let mut r1 = FrameReport::new(9, 1.0, 5);
        r1.begin_stage(3);
        r1.note_pass_gpu("taa", Some(1));
        r1.end_stage(0.25);
        for (rep, range) in [(&r0, 0..2usize), (&r1, 3..5)] {
            full.merge_range(rep, range);
        }
        assert!(full.stage(0).unwrap().ran);
        assert_eq!(full.stage(0).unwrap().sub_pass_pairs, vec![Some(0)]);
        assert_eq!(full.stage(1).unwrap().skip, Some("нет солнца"));
        assert!(!full.stage(1).unwrap().ran);
        // Стадия 2 вне диапазонов — осталась пустой, не затёрта.
        assert!(!full.stage(2).unwrap().ran);
        assert!(full.stage(2).unwrap().sub_passes.is_empty());
        assert!((full.stage(3).unwrap().cpu_ms - 0.25).abs() < 1e-6);
        assert_eq!(full.stage(3).unwrap().sub_passes, vec!["taa"]);
        // Слияние вне границ не паникует.
        full.merge_range(&r1, 4..999);
        assert_eq!(full.frame_index, 9);
    }

    /// Кадровые тайминги (профайлер): дозапись рендер-потоком переживает    /// клон в историю UI; пустой отчёт — нулевые тайминги без паники.
    #[test]
    fn frame_timing_roundtrip_and_empty() {
        let mut report = FrameReport::new(3, 1.0, 2);
        report.begin_stage(0);
        report.note_pass("gbuffer");
        report.end_stage(1.25);
        report.set_frame_timing(6.5, 8.25, 0.75);
        let cloned = report.clone();
        assert_eq!(cloned.frame_index, 3);
        assert!((cloned.encode_ms - 6.5).abs() < 1e-6);
        assert!((cloned.present_wait_ms - 8.25).abs() < 1e-6);
        assert!((cloned.submit_ms - 0.75).abs() < 1e-6);
        assert!((cloned.stage(0).unwrap().cpu_ms - 1.25).abs() < 1e-6);
        // История стартует с пустого отчёта: тайминги нулевые, стадий нет.
        let empty = FrameReport::empty();
        assert_eq!(empty.frame_index, 0);
        assert_eq!(empty.encode_ms, 0.0);
        assert_eq!(empty.present_wait_ms, 0.0);
        assert_eq!(empty.submit_ms, 0.0);
        assert!(empty.stages.is_empty());
    }
}
