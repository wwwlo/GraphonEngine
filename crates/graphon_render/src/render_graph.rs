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
        "depth_prepass" => ("Depth prepass", PassCategory::Geometry),
        "fade_depth_copy" => ("Копия глубины (mesh blend)", PassCategory::Geometry),
        "tessellate" => ("Тесселяция", PassCategory::Geometry),
        "gbuffer" => ("GBuffer", PassCategory::Geometry),
        "decals" => ("Декали", PassCategory::Geometry),
        "glass_depth" => ("Стекло в глубине", PassCategory::Occlusion),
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
        "sky_bake" => ("Небо: бейк графа", PassCategory::Lighting),
        "sky" => ("Небо", PassCategory::Lighting),
        "ssr" => ("SSR", PassCategory::Reflection),
        "ssr_accumulate" => ("Накопление SSR", PassCategory::Reflection),
        "gi_trace" => ("GI: трассировка ¼", PassCategory::Indirect),
        "gi_apply" => ("GI: применение", PassCategory::Indirect),
        "custom_indirect" => ("Custom indirect (SG)", PassCategory::Indirect),
        "particles" => ("Частицы", PassCategory::Transparent),
        "volumetric_fog" => ("Объёмный туман", PassCategory::Atmosphere),
        "forward_lit" => ("Forward (непрозрачный)", PassCategory::Transparent),
        "forward_transparent" => ("Стекло (forward)", PassCategory::Transparent),
        "surface_flash" => ("Вспышка поверхности", PassCategory::Editor),
        "editor_grid" => ("Сетка редактора", PassCategory::Editor),
        "editor_outline" => ("Контур выделения", PassCategory::Editor),
        "taa" => ("TAA", PassCategory::Post),
        "path_trace" => ("Path tracer", PassCategory::Indirect),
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
            id: "depth",
            title: "Глубина",
            format: "D32F",
            size_hint: "внутр",
            internal: false,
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
            title: "История теней (ping-pong)",
            format: "R8",
            size_hint: "внутр",
            internal: true,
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
            size_hint: "¼ внутр",
            internal: false,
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
            id: "material_data_tex",
            title: "Data-массив карт (normal/MR/height)",
            format: "RGBA8",
            size_hint: "массив",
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
        "gbuffer0", "gbuffer1", "gbuffer2", "depth", "velocity", "mask",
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
        "material_data_tex",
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
    // Mesh blend: копия prepass-глубины (без fade-инстансов) → depth_fade;
    // gbuffer сэмплирует её как scene-z для depth-fade (см. fade_depth_copy).
    r(&mut topo, "fade_depth_copy", "depth", EdgeKind::SameFrame);
    w(&mut topo, "fade_depth_copy", "depth_fade");
    r(&mut topo, "gbuffer", "depth_fade", EdgeKind::SameFrame);
    r(&mut topo, "gbuffer", "depth", EdgeKind::SameFrame);
    // Декали: alpha-blend поверх (Load) + depth-тест.
    for res in [
        "light_buffer",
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
    // Glass-depth (хвост «стекло в depth»): копия depth → depth_merged,
    // прозрачные дорисовывают глубину (LessEqual). Пробы стекла читают
    // чистую depth — self-hit исключён архитектурно.
    r(&mut topo, "glass_depth", "depth", EdgeKind::SameFrame);
    r(&mut topo, "glass_depth", "cull_list", EdgeKind::SameFrame);
    w(&mut topo, "glass_depth", "depth_merged");
    r(
        &mut topo,
        "depth_pyramid",
        "depth_merged",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "depth_pyramid", "depth_pyramid");

    // --- Экранное затенение ----------------------------------------------
    r(&mut topo, "ssao", "gbuffer1", EdgeKind::SameFrame);
    r(&mut topo, "ssao", "depth_merged", EdgeKind::SameFrame);
    r(&mut topo, "ssao", "depth_pyramid", EdgeKind::SameFrame);
    w(&mut topo, "ssao", "ao_chain");
    w(&mut topo, "ssao", "ssao");
    w(&mut topo, "ssao", "sg_chain");
    // SAO (второй AO, порт GShade AO_SAO): расчёт по глубине; свет-пасс
    // биндит rt.sao всегда (гейт — frame.sao.x в light.wgsl).
    r(&mut topo, "sao", "depth_merged", EdgeKind::SameFrame);
    w(&mut topo, "sao", "sao");

    // --- Тени --------------------------------------------------------------
    r(&mut topo, "shadow_taa", "depth", EdgeKind::SameFrame);
    r(&mut topo, "shadow_taa", "shadow_atlas", EdgeKind::SameFrame);
    r(&mut topo, "shadow_taa", "shadow_hist", EdgeKind::PrevFrame);
    w(&mut topo, "shadow_taa", "shadow_vis");
    w(&mut topo, "shadow_taa", "shadow_hist");

    // --- Свет и непрямое ---------------------------------------------------
    // env_spec (спекулярный IBL, Этап 1 плана отражений): читает источник
    // неба — в режиме sky-графа это бейк ПРОШЛОГО кадра (пасс идёт до
    // deferred_light, а sky_bake — после; лаг один кадр), в HDRI-режиме
    // статичный env. Пишет кубмапу + BRDF LUT; deferred_light и
    // forward_lit их читают.
    r(&mut topo, "env_spec", "sky_bake", EdgeKind::PrevFrame);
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
        "depth",
        "ssao",
        "sao",
        "shadow_atlas",
        "shadow_vis",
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
    w(&mut topo, "sky_bake", "sky_bake");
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
        "depth_merged",
        "light_buffer",
        "blue_noise",
        "env_spec",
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
    for res in ["gbuffer0", "gbuffer1", "mask", "depth", "velocity"] {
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
    for res in [
        "gbuffer0",
        "gbuffer1",
        "depth_merged",
        "ssr_acc",
        "light_buffer",
    ] {
        r(&mut topo, "gi_trace", res, EdgeKind::SameFrame);
    }
    w(&mut topo, "gi_trace", "gi");
    for res in ["gi", "gbuffer0", "depth_merged", "ssao"] {
        r(&mut topo, "gi_apply", res, EdgeKind::SameFrame);
    }
    // gi_apply: база (b0) — накопленный SSR вместо голого reflect;
    // reflection-пробы (Этап 4 плана «аналог HDRP») — остаток веса после
    // SSR (маска промахов × сфера влияния) добавляется к выходу.
    r(&mut topo, "gi_apply", "ssr_acc", EdgeKind::SameFrame);
    r(&mut topo, "gi_apply", "probe_cubes", EdgeKind::SameFrame);
    w(&mut topo, "gi_apply", "gi_applied");

    // --- Поздний custom-lighting (SG-ноды Sample Screen GI / SSR) ---------
    // Читает готовые экранные данные кадра: gi (gi_trace), ssr_delta
    // (ssr_accumulate), главную глубину (Equal-redraw) и gi_applied (Load);
    // replace только location 0 — остальной GBuffer не трогается.
    for res in ["gi", "ssr_delta", "depth", "gi_applied", "cull_list"] {
        r(&mut topo, "custom_indirect", res, EdgeKind::SameFrame);
    }
    w(&mut topo, "custom_indirect", "gi_applied");

    // --- Прозрачное и атмосфера ------------------------------------------------
    r(&mut topo, "particles", "depth", EdgeKind::SameFrame);
    r(&mut topo, "particles", "gi_applied", EdgeKind::SameFrame);
    w(&mut topo, "particles", "gi_applied");
    // Мировой канвас (Этап 4.10): бейк → текстура → квад (паритет частиц:
    // пишет в gi_applied, читает depth).
    r(
        &mut topo,
        "volumetric_fog",
        "shadow_atlas",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "volumetric_fog",
        "gi_applied",
        EdgeKind::SameFrame,
    );
    r(&mut topo, "volumetric_fog", "reflect", EdgeKind::SameFrame);
    w(&mut topo, "volumetric_fog", "fog_volume");
    r(
        &mut topo,
        "volumetric_fog",
        "fog_volume",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "volumetric_fog", "fogged");

    // --- Forward (непрозрачный) ------------------------------------------------
    // Читает gi_apply (gi_applied), пишет туда же (replace поверх deferred);
    // depth read-only; световой набор — shadow_vis/ssao/sao/point_atlas/probes
    // по паритету; списки — третий регион кулл-буфера.
    r(&mut topo, "forward_lit", "gi_applied", EdgeKind::SameFrame);
    r(&mut topo, "forward_lit", "cull_list", EdgeKind::SameFrame);
    r(&mut topo, "forward_lit", "depth", EdgeKind::SameFrame);
    r(&mut topo, "forward_lit", "shadow_vis", EdgeKind::SameFrame);
    r(&mut topo, "forward_lit", "ssao", EdgeKind::SameFrame);
    r(&mut topo, "forward_lit", "probe_cubes", EdgeKind::SameFrame);
    w(&mut topo, "forward_lit", "gi_applied");

    // --- Стекло -------------------------------------------------------------
    r(
        &mut topo,
        "forward_transparent",
        "fogged",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "forward_transparent",
        "cull_list",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "forward_transparent", "scene_color");
    r(
        &mut topo,
        "forward_transparent",
        "scene_color",
        EdgeKind::SameFrame,
    );
    // gi_applied — отражённая проба стекла (план отражений Этап 4):
    // в зеркале стекла видны SSR-отражения и GI мира (псевдо-рекурсия).
    r(
        &mut topo,
        "forward_transparent",
        "gi_applied",
        EdgeKind::SameFrame,
    );
    r(
        &mut topo,
        "forward_transparent",
        "depth",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "forward_transparent", "fogged");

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
    r(&mut topo, "taa", "velocity", EdgeKind::SameFrame);
    r(&mut topo, "taa", "taa_hist", EdgeKind::PrevFrame);
    w(&mut topo, "taa", "taa_hist");
    w(&mut topo, "taa", "taa_out");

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
    r(&mut topo, "shader_post", "taa_out", EdgeKind::SameFrame);
    w(&mut topo, "shader_post", "post_ping");
    r(&mut topo, "shader_post", "post_ping", EdgeKind::SameFrame);
    w(&mut topo, "shader_post", "taa_out");
    r(&mut topo, "dof", "taa_out", EdgeKind::SameFrame);
    r(&mut topo, "dof", "depth_merged", EdgeKind::SameFrame);
    w(&mut topo, "dof", "post_ping");
    w(&mut topo, "dof", "taa_out");
    r(&mut topo, "bloom_down", "taa_out", EdgeKind::SameFrame);
    w(&mut topo, "bloom_down", "bloom_d");
    r(&mut topo, "bloom_up", "bloom_d", EdgeKind::SameFrame);
    w(&mut topo, "bloom_up", "bloom_u");
    r(&mut topo, "exposure", "taa_out", EdgeKind::SameFrame);
    r(&mut topo, "lens_flares", "taa_out", EdgeKind::SameFrame);
    r(
        &mut topo,
        "lens_flares",
        "depth_merged",
        EdgeKind::SameFrame,
    );
    w(&mut topo, "lens_flares", "flares");
    r(&mut topo, "post_composite", "taa_out", EdgeKind::SameFrame);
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
    w(&mut topo, "post_composite", "intermediate");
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
    /// CPU-время стадии (замер в `encode_stages`).
    pub cpu_ms: f32,
    /// GPU-время стадии, мс (сумма по своим пассам; таймстампы прошлого
    /// кадра, спаривание по порядку записи; 0 — тайминги выключены/нет).
    pub gpu_ms: f32,
    /// GPU-мс по пассам (параллельно `sub_passes`): детализация клика
    /// в панели «Профайлер».
    pub pass_gpu_ms: Vec<f32>,
}

/// Отчёт исполнения кадра: собирается в [`crate::stage::encode_stages`]
/// пассами через [`crate::FrameContext::note_pass`]/`note_skip`; кадровые
/// CPU-тайминги дозаписывает рендер-поток после present
/// ([`FrameReport::set_frame_timing`]).
#[derive(Default, Clone)]
pub struct FrameReport {
    pub frame_index: u64,
    pub render_scale: f32,
    /// Полное кодирование кадра (`Renderer::render`), мс.
    pub encode_ms: f32,
    /// CPU-подготовка до стадий внутри encode (CSM + uniforms/write_buffer),
    /// мс. Заполняет рендерер при `take_frame_report`.
    pub prep_ms: f32,
    /// Пауза конвейера между кадрами: от прошлого present до конца ожидания
    /// пейсера (предпросмотры/подготовка + сон пейсера + ожидание кадра от
    /// главного потока), мс.
    pub present_wait_ms: f32,
    /// Хвост кадра после encode: submit сцены + оверлей UI + present, мс.
    pub submit_ms: f32,
    /// Параллельно стадиям конвейера.
    pub stages: Vec<StageReport>,
    /// Индекс стадии, заполняемой прямо сейчас.
    cursor: usize,
}

impl FrameReport {
    pub fn new(frame_index: u64, render_scale: f32, stage_count: usize) -> Self {
        FrameReport {
            frame_index,
            render_scale,
            encode_ms: 0.0,
            prep_ms: 0.0,
            present_wait_ms: 0.0,
            submit_ms: 0.0,
            stages: vec![StageReport::default(); stage_count],
            cursor: 0,
        }
    }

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

    /// Ранний выход стадии (до любых `note_pass`): причина — в панель.
    pub fn note_skip(&mut self, reason: &'static str) {
        if let Some(stage) = self.stages.get_mut(self.cursor) {
            stage.ran = false;
            stage.skip = Some(reason);
        }
    }

    /// GPU-пасс стадии (метка = label render/compute-пасса в кадре).
    pub fn note_pass(&mut self, label: impl Into<String>) {
        let Some(stage) = self.stages.get_mut(self.cursor) else {
            return;
        };
        stage.ran = true;
        stage.sub_passes.push(label.into());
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

    /// Отчёт стадии (None — индекс вне таблицы).
    pub fn stage(&self, index: usize) -> Option<&StageReport> {
        self.stages.get(index)
    }

    /// Распределение GPU-мс по стадиям отчёта (этап 3): спаривание по
    /// порядку записи — `sub_passes` стадии и таймстампы шли одним
    /// порядком. Слоты кончились / стадия без пассов — по min, без паники.
    pub fn assign_gpu_ms(&mut self, last_pass_ms: &[f32]) {
        let mut idx = 0usize;
        for stage in self.stages.iter_mut() {
            let avail = last_pass_ms.len().saturating_sub(idx);
            let n = stage.sub_passes.len().min(avail);
            stage.pass_gpu_ms.clear();
            stage
                .pass_gpu_ms
                .extend_from_slice(&last_pass_ms[idx..idx + n]);
            stage.gpu_ms = stage.pass_gpu_ms.iter().sum();
            idx += n;
        }
    }

    /// Дозапись кадровых CPU-таймингов рендер-потоком (после present):
    /// [`Self::encode_ms`]/[`Self::present_wait_ms`]/[`Self::submit_ms`].
    pub fn set_frame_timing(&mut self, encode_ms: f32, present_wait_ms: f32, submit_ms: f32) {
        self.encode_ms = encode_ms;
        self.present_wait_ms = present_wait_ms;
        self.submit_ms = submit_ms;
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
    fn topology_matches_stages() {
        let topo = topology();
        let stage_names: Vec<&str> = crate::default_stages().iter().map(|s| s.name).collect();
        let topo_names: Vec<&str> = topo.passes.iter().map(|p| p.name).collect();
        assert_eq!(stage_names, topo_names);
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

    /// Агрегация GPU-мс по стадиям: спаривание по порядку записи; слоты
    /// кончились — хвост стадий нулевой; стадия без пассов — пропуск.
    #[test]
    fn assign_gpu_ms_pairs_by_pass_order() {
        let mut report = FrameReport::new(1, 1.0, 4);
        // Стадия 0: 2 пасса, стадия 1: 1, стадия 2: 0 (skip), стадия 3: 3.
        for (i, n) in [2usize, 1, 0, 3].iter().enumerate() {
            report.begin_stage(i);
            for k in 0..*n {
                report.note_pass(format!("p{i}_{k}"));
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
        for _ in 0..6 {
            cut.note_pass("p");
        }
        cut.end_stage(0.1);
        cut.assign_gpu_ms(&[1.0, 2.0, 4.0]);
        assert!((cut.stage(0).unwrap().gpu_ms - 7.0).abs() < 1e-6);
        // Пустой разбор: все нули, без паники.
        cut.assign_gpu_ms(&[]);
        assert_eq!(cut.stage(0).unwrap().gpu_ms, 0.0);
    }

    /// Ячейка отчёта пересекает границу потоков (рендер пишет, UI читает).
    #[test]
    fn report_slot_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ReportSlot>();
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
