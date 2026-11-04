//! Каркас кадра: упорядоченные стадии, CPU-подготовка uniform'ов и кодирование.
//!
//! Порядок пассов — фиксированный список (урок Bevy 0.19). CPU-часть кадра
//! (Frame-uniform, CSM, per-object буферы) собирается здесь до прогонов стадий;
//! сами стадии только кодируют GPU-команды.

use std::collections::HashMap;
use std::time::Instant;

use glam::{vec3, vec4, Mat4, Vec3};
use wgpu::{CommandBuffer, CommandEncoder, Device, Extent3d, Queue, TextureView};

use crate::bvh::{self, Aabb};
use crate::csm::{fit_cascades, point_face_vp, POINT_FACE_FACES};
use crate::debug_view::DebugView;
use crate::mesh::{MeshId, MeshLibrary};
use crate::resources::{
    self, cull_header_args_words, cull_trans_args_base, FrameResources, CLUSTER_LIST_CAP,
    CLUSTER_SLICES, CLUSTER_STRIDE, CLUSTER_TILES, CULL_ARGS_BASE,
};
use crate::snapshot::{InstanceSnapshot, RenderSnapshot, MAX_INSTANCES, MAX_POINT_LIGHTS};

/// Workgroup compute-куллинга (зеркалит shaders/cull.wgsl).
pub const CULL_WORKGROUP: u32 = 64;

/// Число кадров, для которых печатается построчный лог стадий.
const LOG_FIRST_FRAMES: u64 = 10;

/// Всё, что пассу может понадобиться в кадре.
pub struct FrameContext<'a> {
    pub encoder: &'a mut CommandEncoder,
    pub resources: &'a mut FrameResources,
    pub snapshot: &'a RenderSnapshot,
    /// Целевой view свопчейна/offscreen (пишет последняя стадия).
    pub target: &'a TextureView,
    pub target_size: (u32, u32),
    /// Масштаб внутреннего рендера (1.0 = натив; <1 — FSR-апскейл в blit).
    pub render_scale: f32,
    pub frame_index: u64,
    /// Активные грани точечных теней (38d): selection × 6, считают CPU-записи
    /// кадра; пасс point_shadow пропускается при нуле.
    pub shadow_point_faces: usize,
    /// Число каскадов CSM кадра (1..4; 0 — солнца нет): цикл пассов
    /// shadow_csm и слот-база граней точечных в буфере куллера.
    pub shadow_cascade_count: usize,
    /// Мир заменён с прошлого кадра (загрузка/новая сцена — серийник в
    /// scene_serial): стадии гасят состояние прежнего мира (point_shadow —
    /// атлас точечных теней).
    pub scene_changed: bool,
    /// Отчёт исполнения кадра (RG-a): стадии отмечают GPU-пассы и ранние
    /// выходы — панель «Конвейер» показывает реальный кадр.
    pub report: crate::render_graph::FrameReport,
    /// GPU-таймер кадра (этап 3): доступ к query-set, пока тайминги
    /// включены галкой «Профайлера» и поддержаны устройством.
    pub gpu_timer: Option<crate::gpu_timer::GpuTimerFrame<'a>>,
}

impl FrameContext<'_> {
    /// Отметка GPU-пасса стадии (label = label render/compute-пасса).
    pub fn note_pass(&mut self, label: impl Into<String>) {
        self.report.note_pass(label);
    }

    /// Ранний выход стадии с причиной (выключенный эффект, пустой вход).
    pub fn note_skip(&mut self, reason: &'static str) {
        self.report.note_skip(reason);
    }
}

impl<'a> FrameContext<'a> {
    /// Таймстампы render-пасса (этап 3): следующая пара слотов общего
    /// query-set кадра для `timestamp_writes` дескриптора пасса. None —
    /// тайминги выключены, не поддержаны устройством или слоты кончились
    /// (пасс идёт без тайминга). Порядок вызовов = порядок `note_pass` —
    /// по нему GPU-мс спариваются со стадиями отчёта. Возвращаемый
    /// lifetime — 'a контекста (ссылка на query-set), а не &mut self: так
    /// следующий за вызовом код может заново занимать поля ctx.
    pub fn gpu_stamp(&self) -> Option<wgpu::RenderPassTimestampWrites<'a>> {
        let timer = self.gpu_timer.as_ref()?;
        let idx = timer.cursor.get();
        if idx + 2 > timer.capacity {
            return None;
        }
        timer.cursor.set(idx + 2);
        Some(wgpu::RenderPassTimestampWrites {
            query_set: timer.query_set,
            beginning_of_pass_write_index: Some(idx),
            end_of_pass_write_index: Some(idx + 1),
        })
    }

    /// То же для compute-пасса (тип таймстампов в wgpu 30 раздельный).
    pub fn gpu_stamp_compute(&self) -> Option<wgpu::ComputePassTimestampWrites<'a>> {
        let timer = self.gpu_timer.as_ref()?;
        let idx = timer.cursor.get();
        if idx + 2 > timer.capacity {
            return None;
        }
        timer.cursor.set(idx + 2);
        Some(wgpu::ComputePassTimestampWrites {
            query_set: timer.query_set,
            beginning_of_pass_write_index: Some(idx),
            end_of_pass_write_index: Some(idx + 1),
        })
    }
}

/// Прозрачный чёрный Clear фуллскрин-пассов (пасс пишет каждый пиксель).
pub(crate) const CLEAR_BLACK: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Clear(wgpu::Color::BLACK);

/// Фуллскрин-пасс одним треугольником (draw 0..3): Clear/Load на
/// `target`, пайплайн + frame-группа 0 + группа 1. Кодировщику и
/// ресурсам передаются отдельные поля FrameContext (заимствования
/// аргументов из &mut self запрещены borrowck'ом). Нестандартные пассы
/// (динамический offset, depth, вершинные буферы) начинают пасс вручную.
/// `stamp` — пара таймстампов кадра ([`crate::FrameContext::gpu_stamp`]),
/// None — тайминги выключены.
pub fn fullscreen_draw<'p>(
    encoder: &mut CommandEncoder,
    resources: &FrameResources,
    label: &str,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
    target: &'p TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    stamp: Option<wgpu::RenderPassTimestampWrites<'p>>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, resources.frame_group(), &[]);
    pass.set_bind_group(1, group, &[]);
    pass.draw(0..3, 0..1);
}

/// Одна стадия конвейера: имя (для логов/профайла) и функция.
pub struct Stage {
    pub name: &'static str,
    pub run: fn(&mut FrameContext),
}

/// Целевой порядок стадий (спецификация — docs/RENDER_PIPELINE.md §4).
pub fn default_stages() -> Vec<Stage> {
    vec![
        Stage {
            name: "gpu_cull",
            run: crate::passes::cull::run,
        },
        // Отсев кастеров теней (38c): до теневых пассов — списки кастеров.
        Stage {
            name: "shadow_cull",
            run: crate::passes::shadow_cull::run,
        },
        Stage {
            name: "shadow_csm",
            run: crate::passes::shadow::run,
        },
        // Тени точечных (38d): грани кубов в свой атлас.
        Stage {
            name: "point_shadow",
            run: crate::passes::point_shadow::run,
        },
        Stage {
            name: "depth_prepass",
            run: crate::passes::gbuffer::run_depth_prepass,
        },
        Stage {
            name: "gbuffer",
            run: crate::passes::gbuffer::run,
        },
        Stage {
            name: "decals",
            run: crate::passes::decals::run,
        },
        // Пирамида глубины (этап 34b, debug DepthPyramid): сид + max-даунсемпл.
        Stage {
            name: "depth_pyramid",
            run: crate::passes::depth_pyramid::run,
        },
        // Wireframe (этап 34d, debug Wireframe): линии по глубине gbuffer.
        Stage {
            name: "debug_wireframe",
            run: crate::passes::wireframe::run,
        },
        // Overdraw-хитмапы (этап 34e, debug OverdrawOpaque/Transparent).
        Stage {
            name: "debug_overdraw",
            run: crate::passes::overdraw::run,
        },
        // AO (SG15): стек compute-графов сцены, пусто — built-in GTAO.
        Stage {
            name: "ssao",
            run: crate::passes::sg_compute::run,
        },
        Stage {
            name: "shadow_taa",
            run: crate::passes::shadow_taa::run,
        },
        Stage {
            name: "deferred_light",
            run: crate::passes::light::run,
        },
        Stage {
            name: "indirect_apply",
            run: crate::passes::indirect::run,
        },
        Stage {
            name: "sky_bake",
            run: crate::passes::sky::run_bake,
        },
        Stage {
            name: "sky",
            run: crate::passes::sky::run,
        },
        Stage {
            name: "ssr",
            run: crate::passes::ssr::run,
        },
        Stage {
            name: "gi_trace",
            run: crate::passes::gi::run_trace,
        },
        Stage {
            name: "gi_apply",
            run: crate::passes::gi::run_apply,
        },
        // Частицы (этап 17): до тумана — попадают в него и в scene_color
        // стекла; см. passes/particles.rs.
        Stage {
            name: "particles",
            run: crate::passes::particles::run,
        },
        Stage {
            name: "volumetric_fog",
            run: crate::passes::volumetric_fog::run,
        },
        Stage {
            name: "forward_transparent",
            run: crate::passes::forward::run,
        },
        // Оверлеи редактора: вспышка полигонов поверхности (клик в
        // «Поверхностях»), сетка земли (24a), затем силуэт выделенного
        // объекта (этап 3). Все до TAA — сглаживаются ею же; материалы
        // инстансов не трогают.
        Stage {
            name: "surface_flash",
            run: crate::passes::surface_flash::run,
        },
        Stage {
            name: "editor_grid",
            run: crate::passes::grid::run,
        },
        Stage {
            name: "editor_outline",
            run: crate::passes::outline::run,
        },
        Stage {
            name: "taa",
            run: crate::passes::taa::run,
        },
        Stage {
            name: "path_trace",
            run: crate::passes::pathtrace::run,
        },
        // Шейдер-графы пост-обработки (SG4): цепочка fullscreen-пассов над
        // HDR до тонмапа; последний пишет light_buffer — composite как раньше.
        Stage {
            name: "shader_post",
            run: crate::passes::post::run_shader_post,
        },
        // DoF v1 (Beautify): CoC-размытие выхода TAA (readback через post_a).
        Stage {
            name: "dof",
            run: crate::passes::dof::run,
        },
        // Bloom (Beautify): пирамида из выхода TAA/шейдер-графов, адд —
        // в композите до тонмапа.
        Stage {
            name: "bloom_down",
            run: crate::passes::bloom::run_down,
        },
        Stage {
            name: "bloom_up",
            run: crate::passes::bloom::run_up,
        },
        // Автоэкспозиция (Beautify): замер и адаптация до композита.
        Stage {
            name: "exposure",
            run: crate::passes::exposure::run,
        },
        // Lens flares (Beautify): anamorphic + sun ghosts, ¼-res аддитив.
        Stage {
            name: "lens_flares",
            run: crate::passes::flares::run,
        },
        Stage {
            name: "post_composite",
            run: crate::passes::post::run_composite,
        },
        Stage {
            name: "cas_sharpen",
            run: crate::passes::post::run_cas,
        },
        Stage {
            name: "blit_to_swapchain",
            run: crate::passes::blit::run,
        },
    ]
}

/// Плотность тумана у земли и высотный спад (фаза 2b, глобальные настройки).
/// 0.012→0.004: туман рассеивает солнце, и с intensity 8.0 его инскаттер
/// заливал контраст тень/свет розовой дымкой (0.012 — исходная плотность).
pub const FOG_DENSITY: f32 = 0.004;
pub const FOG_HEIGHT_FALLOFF: f32 = 0.15;

/// Вес истории TAA по умолчанию (новый кадр × 0.1 + история × 0.9) и
/// значение фото-A/B; рантайм-величина живёт в снапшоте
/// (RenderSnapshot::taa_history_alpha, ползунок «Сглаживание и денойз»).
pub const TAA_HISTORY_ALPHA: f32 = 0.1;
/// Число фаз Гальтона джиттера TAA (Гальтон 2/3, 8 фаз).
const TAA_JITTER_PHASES: u64 = 8;
/// Радиус диагностики каскадов (level ≥ 3.5: каскад = матрица камеры).
const SHADOW_DEBUG_CASCADE_RADIUS: f32 = 20.0;
/// Раскладка lights-uniform (этап 36): 16 f32 на огонь — vec4(position,
/// radius) + vec4(color, 0) + vec4(dir, kind) + vec4(cos_outer, cos_inner,
/// 0, 0). kind = 0 точечный / 1 прожектор. Зеркалит PointLight в
/// shaders/common.wgsl.
const LIGHT_UNIFORM_STRIDE_F32: usize = 16;
/// Слоты frame-uniform (в f32-элементах) для однокадрового DBG-дампа
/// первого кадра ниже: 72..76 — near/far/aspect/shadow_debug (метка
/// «misc» историческая), 76..80 — sun dir+intensity.
const DBG_UNIFORM_RANGE: std::ops::Range<usize> = 72..80;
const DBG_UNIFORM_SUN_RANGE: std::ops::Range<usize> = 76..80;

/// Собирает Frame-uniform в f32-массив (побайтно зеркалит Frame в shaders/*.wgsl;
/// 220 × f32 = 880 байт — см. resources::FRAME_UNIFORM_SIZE).
#[allow(clippy::too_many_arguments)]
fn build_frame_uniform(
    snapshot: &RenderSnapshot,
    csm: &[crate::csm::Cascade],
    num_lights: u32,
    aspect: f32,
    view_proj: &Mat4,
    inv_view_proj: &Mat4,
    prev_view_proj: &Mat4,
    taa_alpha: f32,
    internal_size: (u32, u32),
    output_size: (u32, u32),
    cas_enabled: bool,
    shadow_history: bool,
    frame_index: u64,
    pt_reset: bool,
    pt_temporal: bool,
    pt_denoise: bool,
    gi_reset: bool,
) -> Vec<f32> {
    let mut u = Vec::with_capacity((crate::resources::FRAME_UNIFORM_SIZE / 4) as usize);
    fn mat(u: &mut Vec<f32>, m: &Mat4) {
        u.extend_from_slice(&m.to_cols_array());
    }
    fn v4(u: &mut Vec<f32>, x: f32, y: f32, z: f32, w: f32) {
        u.extend_from_slice(&[x, y, z, w]);
    }

    let cam = &snapshot.camera;
    mat(&mut u, view_proj);
    mat(&mut u, inv_view_proj);
    mat(&mut u, &cam.view);
    mat(&mut u, &cam.inv_view);

    v4(&mut u, cam.position.x, cam.position.y, cam.position.z, 0.0);
    // params: time, debug_view, exposure, num_point_lights
    v4(
        &mut u,
        snapshot.time_s,
        snapshot.debug_view.mode() as f32,
        snapshot.exposure,
        num_lights as f32,
    );
    let shadow_debug = if snapshot.shadow_debug {
        snapshot.shadow_debug_level
    } else {
        0.0
    };
    v4(&mut u, cam.near, cam.far, aspect, shadow_debug);

    let default_sun = crate::snapshot::DirectionalSnapshot {
        dir_to_light: vec3(0.0, 1.0, 0.0),
        color: Vec3::ONE,
        intensity: 0.0,
        sun_size: 0.0,
    };
    let sun = snapshot.sun.unwrap_or(default_sun);
    v4(
        &mut u,
        sun.dir_to_light.x,
        sun.dir_to_light.y,
        sun.dir_to_light.z,
        sun.intensity,
    );
    v4(&mut u, sun.color.x, sun.color.y, sun.color.z, 0.0);
    v4(
        &mut u,
        snapshot.ambient_sky.x,
        snapshot.ambient_sky.y,
        snapshot.ambient_sky.z,
        0.0,
    );
    v4(
        &mut u,
        snapshot.ambient_ground.x,
        snapshot.ambient_ground.y,
        snapshot.ambient_ground.z,
        0.0,
    );

    // Каскады: split_far и радиусы — по одному vec4 на все четыре; без солнца
    // — нули (шейдер смотрит intensity). Слоты сверх числа каскадов — far
    // последнего: cascade_index не выбирает пустые тайлы даже за дальностью.
    let last_far = csm.last().map(|c| c.split_far).unwrap_or(cam.far);
    let split_far = |i: usize| csm.get(i).map(|c| c.split_far).unwrap_or(last_far);
    v4(
        &mut u,
        split_far(0),
        split_far(1),
        split_far(2),
        split_far(3),
    );
    let radius = |i: usize| csm.get(i).map(|c| c.radius).unwrap_or(0.0);
    v4(&mut u, radius(0), radius(1), radius(2), radius(3));
    for i in 0..4 {
        let identity = Mat4::IDENTITY;
        mat(
            &mut u,
            csm.get(i).map(|c| &c.view_proj).unwrap_or(&identity),
        );
    }
    mat(&mut u, prev_view_proj);
    // taa: x = alpha; yz = масштаб EASU (фаза 5); w = вес истории теней.
    // Теневой тогл не пропускает стадию (лайт читает её историю): выключение
    // = вес 1.0 — resolve пишет сырой марч без смешивания, тени обновляются.
    let scale_x = internal_size.0 as f32 / output_size.0.max(1) as f32;
    let scale_y = internal_size.1 as f32 / output_size.1.max(1) as f32;
    let shadow_alpha = if snapshot.taa_enabled && shadow_history && snapshot.shadow_taa_enabled {
        0.15
    } else {
        1.0
    };
    v4(&mut u, taa_alpha, scale_x, scale_y, shadow_alpha);
    // fog: плотность, высотный спад, вертикальный полуразмер вида, render_scale.
    // Полуразмер — tan(fov/2) перспективы / ortho_size ортокамеры: для ortho
    // 1/proj[5] == ortho_size по построению (glam directx::orthographic),
    // поэтому значение переиспользуется без ветвления (frustum_origin_view,
    // fog_scatter). Флаг ортопроекции — gi_accum.w (см. ниже).
    let tan_half_fov = 1.0 / cam.proj.to_cols_array()[5];
    let fog_density = if snapshot.fog_enabled {
        snapshot.fog.density
    } else {
        0.0
    };
    let render_scale = internal_size.0 as f32 / output_size.0.max(1) as f32;
    v4(
        &mut u,
        fog_density,
        snapshot.fog.height_falloff,
        tan_half_fov,
        render_scale,
    );
    // post: CAS strength (натив), SSR, GI, RCAS sharpness (апскейл) в стопах.
    // При масштабе < 1 шарпит RCAS после EASU — CAS в ноль.
    let native = internal_size.0 >= output_size.0;
    let cas_strength = if cas_enabled && native { 0.6 } else { 0.0 };
    let ssr_on = if snapshot.ssr_enabled { 1.0 } else { 0.0 };
    let gi_on = if snapshot.gi_enabled { 1.0 } else { 0.0 };
    let rcas = if cas_enabled && !native {
        RCAS_SHARPNESS
    } else {
        0.0
    };
    v4(&mut u, cas_strength, ssr_on, gi_on, rcas);
    // shadows: x = сила тени (фототест A/B: 0 = без тени, свет тот же);
    // y = номер кадра (сид RNG path tracer'а), z = reset накопления PT,
    // w = флаг пространственного денойза (читают cs_filter — identity при 0 —
    // и ветки композита/indirect_apply в этапе B).
    let shadow_strength = if snapshot.shadows_enabled { 1.0 } else { 0.0 };
    // Выключенное накопление кадров (pt_accum_enabled) форсит reset каждый
    // кадр: обе ветки resolve (pathtrace.wgsl 645/795) дают sum = cur, count
    // = 1 — pt_display всегда свежий 1-spp.
    v4(
        &mut u,
        shadow_strength,
        frame_index as f32,
        if pt_reset || !snapshot.pt_accum_enabled {
            1.0
        } else {
            0.0
        },
        if pt_denoise { 1.0 } else { 0.0 },
    );
    // pt_temporal: временной накопитель webray. x <= 0 выключает temporal
    // (тогда ключом сброса снова становится движение камеры — см. Renderer).
    // w = число сигм детектора несовместимости истории (SVGF-style): активен
    // ТОЛЬКО с пространственным денойзом — измерение фазы 5g показало, что на
    // сыром 1-spp шуме порог, видящий шлейф огня, рвёт статику.
    let outlier_on = pt_temporal && pt_denoise;
    let (pt_max_frames, pt_depth_thr, pt_vel_px, pt_outlier_k) = if pt_temporal {
        (
            snapshot.pt_temporal_max_frames,
            PT_TEMPORAL_DEPTH_THRESHOLD,
            PT_TEMPORAL_VELOCITY_PX,
            if outlier_on {
                snapshot.pt_outlier_sigmas
            } else {
                0.0
            },
        )
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    v4(&mut u, pt_max_frames, pt_depth_thr, pt_vel_px, pt_outlier_k);
        // sky: x = env-небо (1 = equirect HDRI или бейк sky-графа,
        // 0 = процедурный градиент), y = множитель яркости.
        v4(
            &mut u,
            if snapshot.sky_env.is_some() || snapshot.sky_graph.is_some() {
                1.0
            } else {
                0.0
            },
            snapshot.sky_env_intensity,
            0.0,
            0.0,
        );
    // gi_accum: временнóе накопление SSRTGI. x — вкл (при активном GI:
    // SSRTGI или объём проб), y — полный сброс (смена камеры/сцены/режима/
    // дебаг-вью — ключ gi_scene_key), z — режим ProbeVolume (gi_trace
    // сэмплит запечённый объём; свет-пасс гасит hemi-ambient — анти-двойной
    // счёт индиректа, ambient из проб идёт через gi_apply).
    // w — ортографическая проекция камеры кадра (1/0): реконструкция
    // позиций в common.wgsl (linear_depth/frustum_origin_view) и fog_scatter
    // ветвятся по нему. Детект по w-строке proj: 0 у перспективы, 1 у ortho.
    let ortho = if cam.proj.w_axis.w != 0.0 { 1.0 } else { 0.0 };
    v4(
        &mut u,
        if snapshot.gi_accum_enabled && snapshot.gi_enabled {
            1.0
        } else {
            0.0
        },
        if gi_reset { 1.0 } else { 0.0 },
        if snapshot.probe_gi { 1.0 } else { 0.0 },
        ortho,
    );
    // shadow_params: x = число каскадов (минимум 1 — без солнца шейдерная
    // арифметика не вырождается, марч всё равно не бежит), y = дальность
    // теней (фейд марча; 0 = без ограничения), z = размер источника PCSS
    // (tan углового радиуса), w = радиус blur поля видимости (px).
    v4(
        &mut u,
        snapshot.shadow_cascades.clamp(1, crate::draw_list::SHADOW_CASCADES as u32) as f32,
        snapshot.shadow_max_distance,
        sun.sun_size,
        if snapshot.shadow_blur_enabled {
            snapshot.shadow_blur_radius
        } else {
            0.0
        },
    );
    // gtao: настройки SSAO узла «Мир» (radius/strength/power = прежние
    // константы gtao.wgsl). x = 0 — ранний выход cs_main (rt.ssao = 1);
    // радиус/степень зажимаются снизу: нулевые дают NaN в falloff/pow.
    v4(
        &mut u,
        if snapshot.ssao.enabled { 1.0 } else { 0.0 },
        snapshot.ssao.radius.max(0.01),
        snapshot.ssao.intensity.max(0.0),
        snapshot.ssao.power.max(0.1),
    );
    // viewport (SG26b): размер внутреннего таргета и обратный — нода
    // «Экран UV» нормализует @builtin(position) без биндинга текстур.
    v4(
        &mut u,
        internal_size.0 as f32,
        internal_size.1 as f32,
        1.0 / internal_size.0.max(1) as f32,
        1.0 / internal_size.1.max(1) as f32,
    );
    debug_assert_eq!(u.len() * 4, crate::resources::FRAME_UNIFORM_SIZE as usize);
    u
}

/// PostParams → плоский f32-массив (56 × f32 = 224 Б, побайтно зеркалит
/// struct PostParams в shaders/composite.wgsl; 14 × vec4).
fn build_post_params(
    p: &crate::snapshot::PostSettingsSnapshot,
    dt: f32,
    fog_volume_count: usize,
) -> Vec<f32> {
    let mut u = Vec::with_capacity((crate::resources::POST_PARAMS_SIZE / 4) as usize);
    fn v4(u: &mut Vec<f32>, x: f32, y: f32, z: f32, w: f32) {
        u.extend_from_slice(&[x, y, z, w]);
    }
    v4(
        &mut u,
        p.bloom_threshold,
        p.bloom_knee,
        p.bloom_intensity,
        p.bloom_spread,
    );
    v4(
        &mut u,
        p.anamorphic_intensity,
        p.anamorphic_threshold,
        0.0,
        0.0,
    );
    v4(
        &mut u,
        p.flare_intensity,
        p.flare_ghosts,
        p.flare_halo,
        p.flare_occlusion,
    );
    v4(&mut u, p.dirt_strength, 0.0, 0.0, 0.0);
    v4(
        &mut u,
        p.dof_focus_dist,
        p.dof_range,
        p.dof_max_coc,
        p.dof_radius,
    );
    v4(
        &mut u,
        p.auto_exposure,
        p.exposure_key,
        p.metering_center,
        dt,
    );
    v4(
        &mut u,
        p.exposure_min,
        p.exposure_max,
        p.adapt_speed_up,
        p.adapt_speed_down,
    );
    v4(&mut u, p.saturation, p.contrast, p.temperature, 0.0);
    v4(
        &mut u,
        p.ca_strength,
        p.grain_intensity,
        p.grain_size,
        p.pixelate,
    );
    v4(
        &mut u,
        p.vignette_strength,
        p.vignette_roundness,
        p.vignette_softness,
        0.0,
    );
    v4(
        &mut u,
        p.vignette_color[0],
        p.vignette_color[1],
        p.vignette_color[2],
        0.0,
    );
    v4(&mut u, p.purkinje, p.purkinje_threshold, p.daltonize, 0.0);
    v4(&mut u, p.bands, p.night_vision, p.thermal, p.frame_width);
    v4(
        &mut u,
        p.godrays_strength,
        fog_volume_count as f32,
        0.0,
        0.0,
    );
    debug_assert_eq!(u.len() * 4, crate::resources::POST_PARAMS_SIZE as usize);
    u
}

/// Кап истории temporal-накопителя webray. У Unigine `frame_count` = 50
/// (`render_indirect_diffuse_temporal_filtering_frame_count`), но у них это
/// фильтр ПОВЕРХ денойза и цветового клампа; у нас накапливается сырой
/// радианс, поэтому окно 50 срезало сходимость статики (A/B: пол расходился
/// с прежним неограниченным счётчиком на 11%). Кап нужен лишь чтобы история
/// не «застыла» совсем — практически это прежний неограниченный счётчик.
pub const PT_TEMPORAL_MAX_FRAMES: f32 = 1000.0;
/// Порог расхождения глубины при репроекции (information lost) —
/// `render_taa_information_lost_depth_threshold` Unigine.
pub const PT_TEMPORAL_DEPTH_THRESHOLD: f32 = 0.1;
/// Порог «быстрого» пикселя в пикселях экрана (`Frames By Velocity`): выше
/// — история укорачивается до `PT_FAST_FRAMES`. Порог низкий намеренно:
/// история с длинным окном при движении камеры «застывает» (старые сэмплы из
/// прошлых поз не дают адаптироваться), поэтому любое реальное движение
/// переводит пиксель на короткое окно. Дрожание TAA даёт ~0.5–1 px, оно
/// порог не перебивает.
pub const PT_TEMPORAL_VELOCITY_PX: f32 = 2.0;
/// Порог детектора смены распределения истории в сигмах (SVGF-style:
/// variance-guided rejection вместо цветового клампа). Свежий (уже
/// ДЕНОЙЗНУТЫЙ à-trous'ом) сэмпл, отклонившийся от среднего истории больше
/// чем на `k·σ_h` (σ — из накопленного второго момента E[X²])
/// PT_OUTLIER_STREAK кадров подряд (счётчик в sq.w), укорачивает окно истории
/// до PT_FAST_FRAMES: EMA быстро забывает источник (шлейф движущегося огня
/// гаснет за несколько кадров), статика же (шум независим между кадрами)
/// сходится unbiased — значение истории не клампится.
///
/// АКТИВЕН ТОЛЬКО с пространственным денойзом (гейтинг в
/// build_frame_uniform): измерение фазы 5g на СЫРОМ 1-spp шуме показало,
/// что шлейф огня — сдвиг ~1·σ_h на фоне файлфлай-хвостов, и любой порог,
/// который его видит, рвёт статические границы теней (вариант по 3×3-
/// окрестности: сдвиг до ~2.9·σ_n на ступенчатом разрыве радианса того же
/// albedo). С денойзом свежего кадра (слой Unigine ПЕРЕД temporal-фильтром)
/// σ обрушивается и разделение сдвиг/шум становится возможным.
pub const PT_TEMPORAL_OUTLIER_K: f32 = 2.0;

/// Резкость RCAS в «стопах» (0 = максимум; FsrRcasCon, фаза 5).
pub const RCAS_SHARPNESS: f32 = 0.2;

/// Гальтон-последовательность для субпиксельного джиттера TAA.
fn halton(mut index: u32, base: u32) -> f32 {
    let mut f = 1.0;
    let mut r = 0.0;
    while index > 0 {
        f /= base as f32;
        r += f * (index % base) as f32;
        index /= base;
    }
    r
}

/// Ключ значений PBR-материала секции (41c): группирует одинаковые секции
/// в один draw (аналог sg_params_key у графов) — FNV-1a по полям материала.
fn pbr_bucket_key(m: &crate::snapshot::MaterialSnapshot) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let feed = |h: &mut u64, v: f32| {
        *h ^= v.to_bits() as u64;
        *h = h.wrapping_mul(0x100000001b3);
    };
    feed(&mut h, m.albedo.x);
    feed(&mut h, m.albedo.y);
    feed(&mut h, m.albedo.z);
    feed(&mut h, m.roughness);
    feed(&mut h, m.metalness);
    feed(&mut h, m.emissive_intensity);
    feed(&mut h, if m.checker { 1.0 } else { 0.0 });
    feed(&mut h, m.transmission);
    feed(&mut h, m.ior);
    feed(&mut h, m.texture as f32);
    // Слоты карт (44b): разные карты — разные дро-бакеты.
    feed(&mut h, m.texture_normal as f32);
    feed(&mut h, m.texture_mr as f32);
    feed(&mut h, m.texture_emissive as f32);
    h
}

/// Выбор уровней всех инстансов кадра (49e): параллель snapshot.instances.
/// Пин инстанса сильнее авто-выбора; скины/морфы — только LOD0 (геометрия
/// уровней без SKNJ/морфов); выключенные LOD и одноуровневые ассеты — 0.
fn select_frame_lods(
    snapshot: &RenderSnapshot,
    lod_state: &mut std::collections::HashMap<u64, u8>,
) -> Vec<(u8, bool)> {
    let tan_half_fov = 1.0 / snapshot.camera.proj.to_cols_array()[5];
    snapshot
        .instances
        .iter()
        .map(|instance| {
            let asset = snapshot.meshes.asset(instance.mesh);
            let count = asset.lod_count();
            if let Some(k) = instance.lod_override {
                (k.min(count.saturating_sub(1) as u8), true)
            } else if !snapshot.lod_enabled
                || count <= 1
                || asset.skin.is_some()
                || asset.morphs.is_some()
            {
                (0, false)
            } else {
                // Центр/радиус — те же границы, что в записи инстанса.
                let m = &instance.model;
                let scale = m
                    .x_axis
                    .length()
                    .max(m.y_axis.length())
                    .max(m.z_axis.length());
                let center = (*m * Vec3::from(asset.bounds_center).extend(1.0)).truncate();
                let radius = asset.bounds_radius * scale * 1.05;
                let dist = (center - snapshot.camera.position).length();
                let r_screen = radius / (dist * tan_half_fov + 1e-6);
                let prev = lod_state.get(&instance.object_id).copied().unwrap_or(0);
                let level = select_lod_level(r_screen, count, snapshot.lod_bias, prev as usize);
                lod_state.insert(instance.object_id, level as u8);
                (level as u8, false)
            }
        })
        .collect()
}

/// Гистерезис выбора LOD (49c): возврат к более детальному уровню требует
/// выхода за порог на 15% — против мигания уровня на границе перехода.
pub(crate) const LOD_HYSTERESIS: f32 = 1.15;

/// Выбор уровня детализации (49c): экранный радиус сферы границ (радиус /
/// (дистанция · tan_half_fov) — доля высоты экрана) против порогов
/// LOD_SCREEN_THRESHOLDS: уровень k активен при r_screen < t[k].
/// bias — экспонента порогов: положительный = детальнее. Гистерезис:
/// возврат наверх только за пределами порога ×LOD_HYSTERESIS.
pub(crate) fn select_lod_level(r_screen: f32, count: usize, bias: f32, prev: usize) -> usize {
    let scale = (-bias).exp2();
    let mut level = 0usize;
    for k in 1..count {
        let t = crate::mesh::LOD_SCREEN_THRESHOLDS[k.min(crate::mesh::MAX_MESH_LODS - 1)] * scale;
        if r_screen < t {
            level = k;
        } else {
            break;
        }
    }
    if level < prev && prev < count {
        let t =
            crate::mesh::LOD_SCREEN_THRESHOLDS[prev.min(crate::mesh::MAX_MESH_LODS - 1)] * scale;
        if r_screen < t * LOD_HYSTERESIS {
            return prev;
        }
    }
    level
}

/// Запись инстанса в storage-буфер (320 байт, зеркалит Object в cull/mesh
/// шейдерах): model, normal_mat, prev_model, albedo, params, params2,
/// bounds, info, params3, params4, params5 (флаг moved окклюзии). Границы —
/// из библиотеки мешей (этап 7): сфера границ вокруг ЛОКАЛЬНОГО центра
/// описывающей сферы меша, радиус × максимальный масштаб модели.
fn build_instance_record(
    instance: &InstanceSnapshot,
    library: &MeshLibrary,
    lod: u8,
    forced: bool,
    moved: bool,
) -> Vec<f32> {
    let mut normal = instance.model.inverse().transpose();
    if !normal.to_cols_array().iter().all(|v| v.is_finite()) {
        normal = Mat4::IDENTITY;
    }
    let m = &instance.model;
    let scale = m
        .x_axis
        .length()
        .max(m.y_axis.length())
        .max(m.z_axis.length());
    let asset = library.asset(instance.mesh);
    let local_center = Vec3::from(asset.bounds_center);
    let center4 = *m * local_center.extend(1.0);
    let center = center4.truncate();
    let radius = asset.bounds_radius * scale * 1.05;
    let mut u = Vec::with_capacity((crate::resources::INSTANCE_RECORD_SIZE / 4) as usize);
    u.extend_from_slice(&m.to_cols_array());
    u.extend_from_slice(&normal.to_cols_array());
    u.extend_from_slice(&instance.prev_model.to_cols_array());
    u.extend_from_slice(&[
        instance.material.albedo.x,
        instance.material.albedo.y,
        instance.material.albedo.z,
        1.0,
    ]);
    u.extend_from_slice(&[
        instance.material.roughness,
        instance.material.metalness,
        instance.material.emissive_intensity,
        if instance.material.checker { 1.0 } else { 0.0 },
    ]);
    // params2 (webray-материалы): transmission, ior; z — флаг «рисуется из
    // CPU-бакетов» (SG2 шейдер-графы + секции мешей 41c): cs_cull исключает
    // такие из стандартных списков; w — флаг cast_shadows (этап 38a):
    // cs_shadow_cull пропускает прочих. x — маска SSS: «Пропускание» ×
    // «Сила просвета»; на GPU её читает только backlight в light.wgsl
    // (webray берёт transmission из снапсота, стекло не задето).
    u.extend_from_slice(&[
        instance.material.transmission * instance.material.sss_gain,
        instance.material.ior,
        if instance.material.shader != 0 || instance.sectioned {
            1.0
        } else {
            0.0
        },
        if instance.cast_shadows { 1.0 } else { 0.0 },
    ]);
    u.extend_from_slice(&[center.x, center.y, center.z, radius]);
    u.extend_from_slice(&[
        instance.mesh.0 as f32,
        // База палитры скиннинга (этап 13c): скин-шейдер берёт отсюда;
        // 0 у нескиновых безвреден — они идут статичным пайплайном.
        instance.skin_base as f32,
        if instance.transparent { 1.0 } else { 0.0 },
        instance.material.texture as f32,
    ]);
    // Слои карт (44b): normal/MR — data-массив (линейный), emissive —
    // material-массив (sRGB). Ноль = карты нет. w — порог среза альфы
    // (листва): 0 = выключен, discard в GBuffer/тенях.
    u.extend_from_slice(&[
        instance.material.texture_normal as f32,
        instance.material.texture_mr as f32,
        instance.material.texture_emissive as f32,
        instance.material.alpha_cutoff,
    ]);
    // params4: секция меша (41c) — теневой куллер слотит по
    // (объём, меш, секция), каждая секция рисует свой диапазон; y — выбранный
    // LOD-уровень (49c, выбор кадра — select_frame_lods), z — флаг
    // принудительного уровня (debug-вью); w — хэш стабильного id объекта
    // (битовый паттерн f32): pathtracer валидирует историю накопителя по
    // нему (silhouette-ghost — глубина/нормаль у контуров проходят, id нет).
    u.extend_from_slice(&[
        instance.section as f32,
        lod as f32,
        if forced { 1.0 } else { 0.0 },
        f32::from_bits(object_id_hash(instance.object_id)),
    ]);
    // params5: флаг moved для окклюзионного куллинга (трекинг рендерера
    // по object_id; мир-side prev_model не используем — см. upload в stage).
    u.extend_from_slice(&[if moved { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0]);
    debug_assert_eq!(u.len() * 4, crate::resources::INSTANCE_RECORD_SIZE as usize);
    u
}

/// u32-хэш стабильного id объекта (splitmix64-финализация): ужимает u64 в
/// слово маски G-буфера. Нулевой результат запрещён (0/1 в mask — «нет
/// объекта/декаль», биты 1..31 — id, см. mesh.wgsl), поэтому 0 → 1.
fn object_id_hash(id: u64) -> u32 {
    let mut z = id.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let h = (z ^ (z >> 31)) as u32;
    if h == 0 {
        1
    } else {
        h
    }
}

/// Блоки кастомных параметров (42a поверхностного набора, 42b
/// материального): по одному на инстанс-снапшот — built-in (object_id,
/// surface_index, instance, material_slot) + слова значений набора
/// layout'а (42c/42d — per-instance значения из кадра). Хвост блока до
/// кратности 16 Б — нули. u32-плоский массив: шейдер читает
/// `sg_surface_params`/`sg_material_params` (зеркало *_params_decls).
fn build_custom_param_blocks(
    instances: &[InstanceSnapshot],
    frame: &crate::snapshot::SgCustomParamsFrame,
    instance_count: usize,
    surface: bool,
) -> Vec<u32> {
    if instance_count == 0 {
        return Vec::new();
    }
    let words_per_block = frame.block_bytes_of(surface) as usize / 4;
    let set = frame.layout.set_of(surface);
    // Значения по инстансам (42c/42d): extract слил дефолты с оверрайдами
    // (surface_params / цепочка .gsm + material_params); неполный/пустой
    // хвост — дефолты набора.
    let words_per_param = set.len();
    let per_instance = if surface {
        frame
            .surface_values
            .chunks(words_per_param.max(1))
            .collect::<Vec<_>>()
    } else {
        frame
            .material_values
            .chunks(words_per_param.max(1))
            .collect::<Vec<_>>()
    };
    let mut out = Vec::with_capacity(instance_count * words_per_block);
    for (i, instance) in instances.iter().take(instance_count).enumerate() {
        let start = out.len();
        out.push(0); // object_id: id сущности не нужен нодам (см. план 42)
        out.push(instance.section);
        out.push(i as u32);
        out.push(instance.section);
        for (w, p) in set.iter().enumerate() {
            let value = per_instance
                .get(i)
                .and_then(|words| words.get(w).copied())
                .unwrap_or_else(|| {
                    let defaults = if surface {
                        &frame.surface_defaults
                    } else {
                        &frame.material_defaults
                    };
                    crate::shader_graph::SgCustomParams::pack_custom_value(
                        p.kind,
                        defaults.get(w).copied().unwrap_or(0.0),
                    )
                });
            out.push(value);
        }
        out.resize(start + words_per_block, 0);
    }
    out
}

/// Сцена для GI-фолбэка и path-трассировщика (фаза 5): прокси + BVH +
/// материалы в одном f32-плоском буфере.
/// Раскладка (vec4-слоты): [0] заголовок (ns, nb, num_nodes, 0); сферы по
/// 1 vec4; OBB по 4 vec4 (inv_model, column-major); узлы BVH — интерьер 2
/// vec4 `[min, left], [max, right]`, лист 4 vec4 `[min, -1], [max, count],
/// [id0..id3], [пад]`; далее материалы — по 3 vec4 на прокси в порядке
/// геометрии (сначала ns сфер, потом nb боксов): `[albedo.rgb, metal]`,
/// `[albedo·emissive_intensity, transmission]`, `[roughness, ior, 0, 0]`.
/// База секции материалов — в заголовке `[0].w` (узлы BVH разного размера —
/// из счётчиков её не вывести).
/// id < ns → сфера, иначе OBB (id−ns). Инстанс с k-OBB (obb_k меша) даёт
/// k боксов подряд с тройкой материалов на каждый.
/// Земля — неявная плоскость y=0 в шейдере (шахматка — там же).
/// Раскладка зеркалится в shaders/gi_trace.wgsl и shaders/proxies.wgsl.
pub(crate) fn build_gi_scene(snapshot: &RenderSnapshot) -> Vec<f32> {
    // Два прохода — сначала все сферы, затем все боксы: id прокси в BVH
    // обязан совпадать с секциями буфера (id < ns → сфера, иначе бокс
    // id−ns). Порядок инстансов сцены смешан, поэтому один проход давал
    // чужие id (латентный баг GI/SSR-фолбэков — path tracer его вскрыл).
    let mut spheres: Vec<[f32; 4]> = Vec::new();
    let mut sphere_mats: Vec<[f32; 4]> = Vec::new();
    let mut boxes: Vec<[f32; 4]> = Vec::new();
    let mut box_mats: Vec<[f32; 4]> = Vec::new();
    let mut aabbs: Vec<Aabb> = Vec::new();

    // Материальная тройка прокси (webray-материалы, 2026-09-24):
    // [albedo, metal], [albedo·emissive, transmission], [roughness, ior, 0, 0]
    // (emissive = albedo × интенсивность, как пишет GBuffer-пасс).
    let material_of = |inst: &InstanceSnapshot| {
        (
            [
                inst.material.albedo.x,
                inst.material.albedo.y,
                inst.material.albedo.z,
                inst.material.metalness,
            ],
            [
                inst.material.albedo.x * inst.material.emissive_intensity,
                inst.material.albedo.y * inst.material.emissive_intensity,
                inst.material.albedo.z * inst.material.emissive_intensity,
                inst.material.transmission,
            ],
            [inst.material.roughness, inst.material.ior, 0.0, 0.0],
        )
    };

    for inst in snapshot.instances.iter().take(MAX_INSTANCES) {
        // Секции (41c): прокси — один на объект, дубли секций пропускаются.
        if inst.sectioned && inst.section != 0 {
            continue;
        }
        if inst.mesh != MeshId::SPHERE {
            continue;
        }
        let (mat, em, ext) = material_of(inst);
        let c = (inst.model.w_axis).truncate();
        let r = inst.model.x_axis.length();
        spheres.push([c.x, c.y, c.z, r]);
        sphere_mats.push(mat);
        sphere_mats.push(em);
        sphere_mats.push(ext);
        aabbs.push(Aabb {
            min: [c.x - r, c.y - r, c.z - r],
            max: [c.x + r, c.y + r, c.z + r],
        });
    }

    for inst in snapshot.instances.iter().take(MAX_INSTANCES) {
        // Секции (41c): прокси — один на объект, дубли секций пропускаются.
        if inst.sectioned && inst.section != 0 {
            continue;
        }
        // Сферы — в сферный проход; процедурная земля — неявная плоскость
        // y=0 в шейдере. Всё остальное (куб, файловые меши) — OBB.
        if inst.mesh == MeshId::SPHERE || inst.mesh == MeshId::PLANE {
            continue;
        }
        let (mat, em, ext) = material_of(inst);
        let asset = snapshot.meshes.asset(inst.mesh);
        // k-OBB прокси (из TriBvh меша): инстанс разворачивается в k коробок
        // вместо одной. Пустой список — fallback на единый AABB меша
        // (процедурные меши без BVH) — тот же объём, что и раньше.
        let single;
        let boxes_src: &[[f32; 6]] = if asset.obb_k.is_empty() {
            single = [
                [
                    asset.aabb_min[0],
                    asset.aabb_min[1],
                    asset.aabb_min[2],
                    asset.aabb_max[0],
                    asset.aabb_max[1],
                    asset.aabb_max[2],
                ],
            ];
            &single
        } else {
            &asset.obb_k
        };
        for b in boxes_src {
            // OBB-прокси: единичный куб, отображённый в ЛОКАЛЬНЫЙ AABB
            // коробки (T(center)·S(size)), затем моделью инстанса. Для
            // юнит-куба local = identity — прокси совпадает с прежним
            // поведением. Инвертировать надо proxy_model, НЕ model (урок
            // фазы 5d: мировые углы — через прямую матрицу, иначе BVH не
            // содержал реальные боксы).
            let size = Vec3::new(b[3] - b[0], b[4] - b[1], b[5] - b[2]);
            let local = Mat4::from_scale_rotation_translation(
                size,
                glam::Quat::IDENTITY,
                Vec3::new((b[0] + b[3]) * 0.5, (b[1] + b[4]) * 0.5, (b[2] + b[5]) * 0.5),
            );
            let proxy_model = inst.model * local;
            // Мировой AABB прокси: углы единичного меша через proxy_model.
            let mut aabb = Aabb {
                min: [f32::MAX; 3],
                max: [f32::MIN; 3],
            };
            for x in [-0.5f32, 0.5] {
                for y in [-0.5f32, 0.5] {
                    for z in [-0.5f32, 0.5] {
                        let p = proxy_model * vec4(x, y, z, 1.0);
                        let p = p.truncate() / p.w;
                        for a in 0..3 {
                            aabb.min[a] = aabb.min[a].min(p[a]);
                            aabb.max[a] = aabb.max[a].max(p[a]);
                        }
                    }
                }
            }
            boxes.extend_from_slice(
                &proxy_model
                    .inverse()
                    .to_cols_array_2d()
                    .map(|c| [c[0], c[1], c[2], c[3]]),
            );
            // Тройка материалов на КАЖДУЮ коробку — порядок материалов
            // обязан совпадать с порядком геометрии секции боксов.
            box_mats.push(mat);
            box_mats.push(em);
            box_mats.push(ext);
            aabbs.push(aabb);
        }
    }

    let tree = bvh::build(&aabbs);
    let mut v = Vec::with_capacity(
        4 + spheres.len() + boxes.len() + tree.nodes.len() + sphere_mats.len() + box_mats.len(),
    );
    v.push(spheres.len() as f32);
    v.push(boxes.len() as f32 / 4.0);
    v.push(tree.node_count() as f32);
    // База секции материалов в vec4-слотах: узлы BVH разного размера
    // (интерьер 2 vec4, лист 4), из заголовка её не вывести — пишем явно.
    v.push(0.0);
    v.extend(spheres.iter().flat_map(|s| s.iter().copied()));
    v.extend(boxes.iter().flat_map(|b| b.iter().copied()));
    v.extend(tree.nodes.iter().flat_map(|n| n.iter().copied()));
    v[3] = (v.len() / 4) as f32;
    v.extend(
        sphere_mats
            .iter()
            .chain(box_mats.iter())
            .flat_map(|m| m.iter().copied()),
    );
    v
}

/// Отбор огней в атлас точечных теней (38d): отмеченные cast_shadows,
/// ближайшие к камере, стабильная сортировка по (дистанция, индекс) —
/// границы капа не мигают при равных дистанциях. Вызывается дважды за кадр
/// (упаковка юниформа света и CPU-запись граней) — чистая и дешёвая.
fn point_shadow_selection(snapshot: &RenderSnapshot) -> Vec<usize> {
    let cam = snapshot.camera.position;
    let mut flagged: Vec<(f32, usize)> = snapshot
        .lights
        .iter()
        .take(MAX_POINT_LIGHTS)
        .enumerate()
        .filter(|(_, l)| l.cast_shadows)
        .map(|(i, l)| ((l.position - cam).length_squared(), i))
        .collect();
    flagged.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    flagged
        .into_iter()
        .take(crate::csm::POINT_SHADOW_LIGHTS)
        .map(|(_, i)| i)
        .collect()
}

/// Сетка кластеров света (фаза 3, приём Bevy): на кластер слово-счётчик и
/// до [`crate::resources::CLUSTER_LIST_CAP`] индексов огней (38b —
/// индексированные списки вместо битовых масок: шейдер перебирает только
/// свои огни). Консервативно: AABB проекции светящейся сферы × слайсы по
/// дистанции. Переполнение капится ёмкостью списка.
fn build_light_clusters(snapshot: &RenderSnapshot, aspect: f32, tan_half_fov: f32) -> Vec<u32> {
    let mut clusters =
        vec![0u32; (CLUSTER_TILES * CLUSTER_TILES * CLUSTER_SLICES * CLUSTER_STRIDE) as usize];
    let cam = &snapshot.camera;
    let near = cam.near;
    let far = cam.far;

    for (i, light) in snapshot.lights.iter().enumerate().take(MAX_POINT_LIGHTS) {
        let view = cam.view.transform_point3(light.position);
        let d = -view.z;
        let r = light.radius;
        // Огонь вне дальнего/ближнего диапазона целиком.
        if d + r < near || d - r > far {
            continue;
        }

        // Экранный AABB сферы (консервативно, через проекцию радиуса).
        // Сфера, пересекающая near-плоскость (центр — возможно, за камерой),
        // проецируется окружностью пересечения: все её точки лежат на глубине
        // near, поэтому w = near > 0 при любом центре — иначе огонь за спиной
        // исчезал бы, не досветив в кадр.
        let crosses_near = d - r < near;
        let (depth, r_plane) = if crosses_near {
            (near, (r * r - (d - near) * (d - near)).sqrt())
        } else {
            (d, r)
        };
        let clip = if crosses_near {
            cam.proj * vec4(view.x, view.y, -depth, 1.0)
        } else {
            cam.view_proj * vec4(light.position.x, light.position.y, light.position.z, 1.0)
        };
        let ndc = clip.truncate() / clip.w;
        let radius_ndc_y = r_plane / (depth * tan_half_fov);
        let radius_ndc_x = radius_ndc_y / aspect.max(0.1);
        let cu = ndc.x * 0.5 + 0.5;
        let cv = 0.5 - ndc.y * 0.5;
        let x0 = ((cu - radius_ndc_x * 0.5) * CLUSTER_TILES as f32)
            .floor()
            .clamp(0.0, 15.0) as u32;
        let x1 = ((cu + radius_ndc_x * 0.5) * CLUSTER_TILES as f32)
            .ceil()
            .clamp(0.0, 15.0) as u32;
        let y0 = ((cv - radius_ndc_y * 0.5) * CLUSTER_TILES as f32)
            .floor()
            .clamp(0.0, 15.0) as u32;
        let y1 = ((cv + radius_ndc_y * 0.5) * CLUSTER_TILES as f32)
            .ceil()
            .clamp(0.0, 15.0) as u32;

        // Слайсы по глубине: пересечение [d−r, d+r] с сеткой [near, far].
        let nd = (d - near) / (far - near);
        let nd_r = r / (far - near);
        let s0 = ((nd - nd_r) * CLUSTER_SLICES as f32)
            .floor()
            .clamp(0.0, 15.0) as u32;
        let s1 = ((nd + nd_r) * CLUSTER_SLICES as f32)
            .ceil()
            .clamp(0.0, 15.0) as u32;

        for s in s0..=s1 {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let base = ((s * CLUSTER_TILES + y) * CLUSTER_TILES + x) as usize
                        * CLUSTER_STRIDE as usize;
                    let count = clusters[base];
                    if count < CLUSTER_LIST_CAP {
                        clusters[base] = count + 1;
                        clusters[base + 1 + count as usize] = i as u32;
                    }
                }
            }
        }
    }
    clusters
}

/// Рендерер: стадии, ресурсы и CPU-подготовка кадра.
pub struct Renderer {
    stages: Vec<Stage>,
    resources: FrameResources,
    frame_index: u64,
    warned_instances: bool,
    /// Активные грани точечных теней кадра (38d): selection × 6 граней.
    shadow_point_faces: usize,
    /// Число каскадов CSM кадра (настройка 1..=4; 0 — солнца нет). Ставится
    /// в render() рядом с compute_csm, читают теневые пассы (слоты граней
    /// точечных идут в буфере после каскадов).
    shadow_cascade_count: usize,
    /// Ключ теневых настроек прошлого кадра: смена числа каскадов/дальности
    /// перестраивает раскладку атласа — история теневого TAA сбрасывается.
    prev_shadow_key: Option<(u32, u32)>,
    /// Последний залитый в GPU набор запечённых вольюмов проб (APV этап 2):
    /// смена любого Arc набора — перезаливка таблицы meta/SH-атласа
    /// (см. upload_scene_assets).
    prev_probes: Vec<std::sync::Arc<crate::probe::ProbeVolumeData>>,
    /// Число мешей, для которых записаны id-слоты теней: слоты — identity
    /// (m = m), перезаписываются при росте библиотеки (первый кадр; смена
    /// сцены с другим набором мешей). Аргументы cull-буфера пишутся каждый
    /// кадр (заголовок с mesh_count + обнуление счётчиков).
    shadow_ids_written: usize,
    /// view_proj прошлого кадра (с джиттером) для репроекции TAA.
    prev_view_proj: Option<Mat4>,
    /// Позиция камеры прошлого кадра: окклюзионный тест считает глубину
    /// передней точки сферы (самоокклюзия иначе неизбежна на близких
    /// дистанциях — см. cull.wgsl).
    prev_camera_pos: Option<Vec3>,
    /// Пирамида глубины валидна для окклюзионного теста (cs_cull кадра N
    /// читает глубины кадра N−1): false у свежесозданного/после ресайза
    /// рендерера (пирамида неинициализирована — мусор дал бы массовый
    /// ложный отсев) и до конца первого render(). Сбрасывается при ресайзе
    /// (ensure_size вернул true), ставится в хвост render().
    pyramid_valid: bool,
    /// Каскады прошлого кадра (репроекция теневого TAA, фаза 5b).
    prev_csm: Option<[Mat4; 4]>,
    /// Ключ кадра для reset накопления path tracer'а: камера + режим.
    pt_prev_key: Option<u64>,
    /// Ключ кадра для reset накопителя SSRTGI (камера всегда в ключе —
    /// накопление статичное, см. gi_scene_key).
    gi_prev_key: Option<u64>,
    /// Серийник мира прошлого кадра: смена — мир заменён целиком (загрузка
    /// сцены), история TAA/CSM невалидна независимо от источника вида.
    prev_scene_serial: u64,
    /// Масштаб внутреннего рендера (фаза 3: апскейл; 1.0 = натив).
    render_scale: f32,
    /// Время прошлого кадра (dt для адаптации автоэкспозиции).
    prev_time_s: f32,
    /// Гистерезис выбора LOD (49c): стабильный id объекта → уровень
    /// прошлого кадра. Чистится при разрастании (объекты удалены).
    lod_state: std::collections::HashMap<u64, u8>,
    /// Трансформы прошлого кадра по object_id — флаг moved для записи
    /// инстанса (окклюзионный куллинг не тестирует движущиеся объекты
    /// против пирамиды прошлого кадра). Обновляется в upload_scene_assets.
    prev_models: std::collections::HashMap<u64, Mat4>,
    /// object_id инстансов последнего кадра — зеркало записей instances
    /// buffer; пара к readback флагов окклюзии (сборка OcclusionFlags).
    last_instance_ids: Vec<u64>,
    /// Readback флагов окклюзии: staging буфер в полёте + флаг готовности
    /// (колбэк map_async), ждущий подбора в service_occlusion_flags.
    occl_flags_inflight: Option<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
    /// Последние готовые флаги окклюзии (для extract/отчёта).
    occl_flags_ready: Option<std::sync::Arc<crate::render_graph::OcclusionFlags>>,
    /// Число инстансов, выкинутых из CPU-бакетов флагами окклюзии в последнем
    /// кадре (наблюдаемость отсева для смока и лога).
    occl_skipped: usize,
    /// Выбор уровня кадра (49e): параллель snapshot.instances — (уровень,
    /// принудительный). Один расчёт на кадр, до записей и бакетов.
    frame_lods: Vec<(u8, bool)>,
    /// Оффскрин-превью мешей для Content Browser (этап 9c), лениво.
    preview: Option<crate::preview::Preview>,
    /// Мини-Renderer превью материал-шаров (SG7d): полный конвейер на 128²,
    /// лениво; таргет — offscreen Rgba8UnormSrgb (readback без BGRA-свапа).
    sg_preview: Option<(Box<Renderer>, wgpu::Texture, wgpu::TextureView)>,
    /// Превью compute-графов (П.2): dispatch в storage-цель 256², лениво.
    compute_preview: Option<crate::compute_preview::ComputePreview>,
    /// Ячейка отчёта кадра (RG-a): устанавливается рендер-потоком главного
    /// Renderer'а; превью-рендереры живут без неё.
    report_hook: Option<crate::render_graph::ReportSlot>,
    /// GPU-таймер кадра (этап 3): Some только при поддержке устройством
    /// TIMESTAMP_QUERY; пассы пишут таймстампы, только когда галка
    /// «Профайлера» включена (graphon_render::gpu_timer::gpu_timing_enabled).
    gpu_timer: Option<crate::gpu_timer::GpuTimer>,
}

/// Свет шар-превью материалов: подобран на глаз под эталонную сцену
/// (intensity ≈ солнце сцены, но без теней/GI — только hemi-фоллбэк).
/// intensity/sun_size переиспользуются тестами pt/gi scene-key.
const PREVIEW_SUN_INTENSITY: f32 = 1.4;
const PREVIEW_SUN_SIZE: f32 = 0.14;
const PREVIEW_AMBIENT_SKY: f32 = 0.16;
const PREVIEW_AMBIENT_GROUND: f32 = 0.06;

impl Renderer {
    pub fn new(
        device: &Device,
        target_format: wgpu::TextureFormat,
        size: (u32, u32),
        render_scale: f32,
    ) -> Self {
        let scale = render_scale.clamp(0.25, 1.0);
        let internal = (
            (size.0 as f32 * scale) as u32,
            (size.1 as f32 * scale) as u32,
        );
        Self {
            stages: default_stages(),
            resources: FrameResources::new(
                device,
                target_format,
                (internal.0.max(1), internal.1.max(1)),
                size,
            ),
            frame_index: 0,
            warned_instances: false,
            lod_state: std::collections::HashMap::new(),
            prev_models: std::collections::HashMap::new(),
            last_instance_ids: Vec::new(),
            occl_flags_inflight: None,
            occl_flags_ready: None,
            occl_skipped: 0,
            frame_lods: Vec::new(),
            shadow_point_faces: 0,
            shadow_cascade_count: 0,
            prev_shadow_key: None,
            prev_probes: Vec::new(),
            shadow_ids_written: 0,
            prev_view_proj: None,
            prev_camera_pos: None,
            pyramid_valid: false,
            prev_csm: None,
            pt_prev_key: None,
            gi_prev_key: None,
            prev_scene_serial: 0,
            render_scale: scale,
            prev_time_s: 0.0,
            preview: None,
            sg_preview: None,
            compute_preview: None,
            report_hook: None,
            gpu_timer: device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY)
                .then(|| crate::gpu_timer::GpuTimer::new(device)),
        }
    }

    /// Подключает ячейку отчёта кадра (RG-a): render() публикует отчёт
    /// после каждого кадра. Устанавливается один раз при старте потока.
    pub fn set_report_hook(&mut self, hook: crate::render_graph::ReportSlot) {
        self.report_hook = Some(hook);
    }

    /// Последний отчёт кадра из подключённой ячейки (диагностика).
    pub fn take_report(&self) -> Option<crate::render_graph::FrameReport> {
        let hook = self.report_hook.as_ref()?;
        hook.lock().ok()?.take()
    }

    /// Число инстансов, отсечённых окклюзией в последнем отрендеренном
    /// кадре (слово [0] occl_stats, пишет cs_cull). Блокирующий readback —
    /// вызывать редко (рендер-поток — раз в секунду); до первого кадра
    /// после создания рендерера возвращает None.
    pub fn occlusion_stats(&self, device: &Device, queue: &Queue) -> Option<u32> {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("occlusion stats readback"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(self.resources.occl_stats_buffer(), 0, &staging, 0, 4);
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").ok()?;
        let data = staging.slice(..).get_mapped_range().ok()?;
        Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
    }

    /// Подбор готового маппинга inflight-стейджинга (без запуска новой
    /// копии). Неблокирующий: гоняет колбэки map_async одним poll(Poll).
    /// Смок зовёт ДО extract (флаги прошлого кадра применяются к этому).
    pub fn collect_occlusion_flags(&mut self, device: &Device) {
        let _ = device.poll(wgpu::PollType::Poll);
        if let Some((_, done)) = &self.occl_flags_inflight {
            if done.load(std::sync::atomic::Ordering::Acquire) {
                let (staging, _) = self.occl_flags_inflight.take().expect("inflight");
                let flags = staging
                    .slice(..)
                    .get_mapped_range()
                    .ok()
                    .map(|data| {
                        data.chunks_exact(4)
                            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                            .collect::<Vec<u32>>()
                    });
                if let Some(flags) = flags {
                    self.occl_flags_ready = Some(std::sync::Arc::new(
                        crate::render_graph::OcclusionFlags {
                            ids: self.last_instance_ids.clone(),
                            flags,
                        },
                    ));
                }
            }
        }
    }

    /// Сервис readback флагов окклюзии — вызывается рендер-потоком после
    /// submit'а кадра (рядом с service_gpu_timer): подбирает готовый
    /// маппинг и, если полёта нет, запускает новый copy+map (16 КБ, дёшево).
    pub fn service_occlusion_flags(&mut self, device: &Device, queue: &Queue) {
        self.collect_occlusion_flags(device);
        if self.occl_flags_inflight.is_none() {
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("occlusion flags readback"),
                size: MAX_INSTANCES as u64 * 4,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(self.resources.occl_flags(), 0, &staging, 0, MAX_INSTANCES as u64 * 4);
            queue.submit([encoder.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let done_cb = std::sync::Arc::clone(&done);
            staging.slice(..).map_async(wgpu::MapMode::Read, move |result| {
                if result.is_ok() {
                    done_cb.store(true, std::sync::atomic::Ordering::Release);
                }
            });
            self.occl_flags_inflight = Some((staging, done));
        }
    }

    /// Последние готовые флаги окклюзии (None — readback ещё не поднят).
    pub fn occlusion_flags(&self) -> Option<std::sync::Arc<crate::render_graph::OcclusionFlags>> {
        self.occl_flags_ready.clone()
    }

    /// Число инстансов, выкинутых из CPU-бакетов флагами окклюзии в
    /// последнем кадре (0 — окклюзия выключена или флагов ещё нет).
    pub fn occlusion_skipped(&self) -> usize {
        self.occl_skipped
    }

    /// Сервис GPU-таймера (этап 3) — вызывается рендер-потоком ПОСЛЕ
    /// submit'а кадра: resolve копии уже в очереди, можно маппить staging;
    /// в опросе устройства догоняем колбэк и поднимаем готовые тайминги.
    /// Работает всегда (не только при включённой галке): иначе слот,
    /// замапленный посреди цикла, навсегда застрял бы занятым при
    /// выключении таймингов. Без таймера (нет фичи) — no-op проверки.
    pub fn service_gpu_timer(&mut self, device: &Device) {
        let Some(timer) = &mut self.gpu_timer else {
            return;
        };
        let _ = device.poll(wgpu::PollType::Poll);
        timer.poll_ready();
        timer.begin_map();
    }

    /// Ручка таргета для readback-миниатюры панели «Конвейер» (RG-d):
    /// метки — label таргетов ("light buffer", "gbuffer0", "depth"…).
    pub fn readback_source(
        &self,
        label: &str,
    ) -> Option<(wgpu::Texture, wgpu::TextureFormat, (u32, u32))> {
        self.resources.rt.readback_source(label)
    }

    /// Превью меша для Content Browser (этап 9c): рендер в оффскрин 128²
    /// и выгрузка RGBA8. Блокирует на readback — рендер-поток ограничивает
    /// число запросов за кадр. None — id вне библиотеки.
    pub fn render_preview(
        &mut self,
        device: &Device,
        queue: &Queue,
        library: &MeshLibrary,
        id: MeshId,
    ) -> Option<Vec<u8>> {
        if id.0 as usize >= library.len() {
            return None;
        }
        self.resources.ensure_meshes(device, library);
        let asset = library.asset(id);
        let gpu = self.resources.mesh(id);
        let preview = match self.preview.as_ref() {
            Some(p) => p,
            None => {
                self.preview = Some(crate::preview::Preview::new(device));
                self.preview.as_ref().unwrap()
            }
        };
        Some(preview.render(device, queue, gpu, asset.bounds_center, asset.bounds_radius))
    }

    /// Превью compute-графа (П.2): dispatch в storage-цель 256², блит в
    /// sRGB и readback — см. compute_preview. Движковые ресурсы графа —
    /// честный отказ с именем (мини-кадр их не подставляет).
    pub fn render_compute_preview(
        &mut self,
        device: &Device,
        queue: &Queue,
        graph: &crate::shader_graph::ShaderGraph,
        textures: &std::sync::Arc<crate::textures::TextureLibrary>,
        textures_data: &std::sync::Arc<crate::textures::TextureLibrary>,
    ) -> Result<Vec<u8>, String> {
        let preview = match self.compute_preview.as_ref() {
            Some(p) => p,
            None => {
                self.compute_preview = Some(crate::compute_preview::ComputePreview::new(device));
                self.compute_preview.as_ref().expect("только что вставлен")
            }
        };
        preview.render(
            device,
            queue,
            graph,
            &mut self.resources,
            textures,
            textures_data,
        )
    }

    /// Превью материал-шара (SG7d): полный конвейер (GBuffer → свет →
    /// композит) на мини-Renderer'е 128² — сфера с материалом, чей
    /// `material.shader = uid` графа. Тяжёлые стадии выключены флагами
    /// снапшота; TAA выключен (иначе 10 % истории ПРЕДЫДУЩЕГО превью
    /// подмешались бы — мини-Renderer переиспользуется). Меши — процедурная
    /// библиотека (одна сфера, без заливки файловых ассетов), текстуры —
    /// библиотека снапшота (запечённые слои SG7a валидны).
    pub fn render_material_preview(
        &mut self,
        device: &Device,
        queue: &Queue,
        uid: u64,
        graph: &crate::shader_graph::ShaderGraph,
        textures: &std::sync::Arc<crate::textures::TextureLibrary>,
        textures_data: &std::sync::Arc<crate::textures::TextureLibrary>,
        resolve: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
        params: &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
        mesh: crate::mesh::MeshId,
    ) -> Option<Vec<u8>> {
        use crate::snapshot::{CameraSnapshot, InstanceSnapshot, MaterialSnapshot};

        const SIZE: u32 = crate::preview::PREVIEW_SIZE;
        let (renderer, target, target_view) = match self.sg_preview.as_mut() {
            Some((r, tex, view)) => (r.as_mut(), tex, view),
            None => {
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("sg preview target"),
                    size: Extent3d {
                        width: SIZE,
                        height: SIZE,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    // sRGB-таргет: readback — готовые sRGB-байты egui.
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let view = tex.create_view(&Default::default());
                let r = Box::new(Renderer::new(
                    device,
                    wgpu::TextureFormat::Rgba8UnormSrgb,
                    (SIZE, SIZE),
                    1.0,
                ));
                self.sg_preview = Some((r, tex, view));
                let (r, tex, view) = self.sg_preview.as_mut().expect("только что вставлен");
                (r.as_mut(), tex, view)
            }
        };

        // Орбита как у меш-превью: возвышение 28°, азимут 40°, 2.6 радиуса.
        // Меш превью выбирается в редакторе (SG27e): сфера/плоскость/куб.
        let lib = crate::mesh::MeshLibrary::procedural();
        let asset = lib.asset(mesh);
        let center = Vec3::from(asset.bounds_center);
        let radius = asset.bounds_radius.max(1e-3);
        let dist = radius * 2.6;
        let (yaw, pitch) = (40f32.to_radians(), 28f32.to_radians());
        let dir = Vec3::new(
            pitch.cos() * yaw.sin(),
            pitch.sin(),
            pitch.cos() * yaw.cos(),
        );
        let eye = center + dir * dist;
        let view = glam::camera::rh::view::look_at_mat4(eye, center, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(
            45f32.to_radians(),
            1.0,
            radius * 0.05,
            dist * 4.0,
        );
        let view_proj = proj * view;

        let mut material = MaterialSnapshot::default();
        material.roughness = 0.5;
        material.shader = uid;
        let snapshot = RenderSnapshot {
            reset_history: false,
            compute_graphs: Vec::new(),
            sky_graph: None,
            fn_graphs: Vec::new(),
            free_light: None,
            free_compute: Vec::new(),
            custom_params: Default::default(),
            time_s: 0.0,
            meshes: std::sync::Arc::new(lib),
            textures: textures.clone(),
            // Data-библиотека превью: шар сэмплит её знаковыми слоями
            // ParamTexture (нормали/MR) — пустая белая ломала бы карту.
            textures_data: textures_data.clone(),
            camera: CameraSnapshot {
                position: eye,
                view,
                inv_view: view.inverse(),
                proj,
                view_proj,
                inv_view_proj: view_proj.inverse(),
                near: radius * 0.05,
                far: dist * 4.0,
            },
            // «Головной» направленный свет: сфера освещена, материалы
            // (альбедо/rough/metal/emissive графа) читаются на шаре.
            instances: vec![InstanceSnapshot {
                mesh: crate::mesh::MeshId::SPHERE,
                model: Mat4::IDENTITY,
                prev_model: Mat4::IDENTITY,
                material,
                transparent: false,
                cast_shadows: true,
                skin_base: 0,
                section: 0,
                sectioned: false,
                object_id: 0,
                lod_override: None,
                morph_weights: Vec::new(),
            }],
            skin_palette: vec![],
            particles: Default::default(),
            particles_enabled: false,
            decals: vec![],
            sun: Some(crate::snapshot::DirectionalSnapshot {
                dir_to_light: Vec3::new(0.45, 0.8, 0.5).normalize(),
                color: Vec3::ONE,
                intensity: PREVIEW_SUN_INTENSITY,
                sun_size: PREVIEW_SUN_SIZE,
            }),
            ambient_sky: Vec3::splat(PREVIEW_AMBIENT_SKY),
            ambient_ground: Vec3::splat(PREVIEW_AMBIENT_GROUND),
            lights: vec![],
            debug_view: crate::debug_view::DebugView::Final,
            shadow_debug: false,
            shadow_debug_level: 0.0,
            shadows_enabled: false,
            lod_enabled: true,
            lod_bias: 0.0,
            taa_enabled: false,
            fog_enabled: false,
            ssr_enabled: false,
            cas_enabled: false,
            shadow_taa_enabled: false,
            shadow_cascades: crate::snapshot::DEFAULT_SHADOW_CASCADES,
            shadow_max_distance: crate::snapshot::DEFAULT_SHADOW_MAX_DISTANCE,
            shadow_blur_enabled: false,
            shadow_blur_radius: 2.0,
            ssao: crate::snapshot::SsaoSettings::default(),
            occlusion: crate::snapshot::OcclusionSettings::default(),
            occlusion_flags: None,
            gi_enabled: false,
            probe_volumes: Vec::new(),
            probe_gi: false,
            indirect_enabled: false,
            glass_enabled: false,
            pt_temporal_enabled: false,
            pt_denoise_enabled: false,
            pt_accum_enabled: false,
            gi_accum_enabled: false,
            pt_reset_gi_switch: false,
            pt_reset_lights: false,
            pt_reset_camera: false,
            taa_history_alpha: crate::stage::TAA_HISTORY_ALPHA,
            pt_temporal_max_frames: crate::stage::PT_TEMPORAL_MAX_FRAMES,
            pt_outlier_sigmas: crate::stage::PT_TEMPORAL_OUTLIER_K,
            sky_env: None,
            sg_envs: Vec::new(),
            sky_env_intensity: 1.0,
            scene_version: 0,
            scene_serial: 0,
            selected: Vec::new(),
            editor_grid: None,
            surface_flash: None,
            exposure: 1.0,
            post: Default::default(),
            fog_volumes: Vec::new(),
            fog: crate::snapshot::FogSettingsSnapshot::default(),
            fog_noise: None,
            fog_heightmap: None,
            surface_graphs: {
                // Страница значений параметров превью (дефолты + overrides
                // запроса); знаковые слои строит резолвер вызывающего
                // (классификация текстур живёт в app-крейте).
                let statics = graph.resolve_statics(params);
                let (params_page, _, params_key) =
                    crate::shader_graph::params_page(graph, resolve, params);
                vec![crate::snapshot::SgFrameGraph {
                    uid,
                    graph: graph.clone(),
                    params_key,
                    params_page,
                    statics,
                    code: None,
                }]
            },
            post_graphs: Vec::new(),
        };

        let commands = renderer.render(device, queue, &snapshot, target_view, (SIZE, SIZE));
        queue.submit(Some(commands));

        // Readback 128² RGBA8: строка 512 Б — кратна требуемым 256 Б.
        let row = (SIZE * 4) as usize;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sg preview readback"),
            size: (row * SIZE as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row as u32),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").ok()?;
        let data = readback.slice(..).get_mapped_range().ok()?;
        Some(data.to_vec())
    }

    /// Прогоняет все стадии и возвращает командный буфер кадра.
    /// Вызывающий делает submit и present.
    pub fn render(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        target_size: (u32, u32),
    ) -> CommandBuffer {
        // Внутренний размер кадра (апскейл, фаза 3): рендерим в scaled
        // таргетах, blit (фаза 5: FSR EASU+RCAS) растягивает в свопчейн.
        let internal_size = (
            ((target_size.0 as f32) * self.render_scale) as u32,
            ((target_size.1 as f32) * self.render_scale) as u32,
        );
        let internal_size = (internal_size.0.max(1), internal_size.1.max(1));
        if self
            .resources
            .ensure_size(device, internal_size, target_size)
        {
            // Пирамида глубины пересоздана (resize) — первый кадр после
            // неё окклюзионный тест cs_cull пропускает (мусор вместо глубин).
            self.pyramid_valid = false;
        }

        if snapshot.instances.len() > MAX_INSTANCES && !self.warned_instances {
            log::warn!(
                "инстансов {} > пула {MAX_INSTANCES}, лишние обрезаны",
                snapshot.instances.len()
            );
            self.warned_instances = true;
        }

        // Смена источника вида (35c) или мира целиком (загрузка/новая сцена —
        // серийник в scene_serial; last_view_source умирает вместе с миром и
        // смену не видит): история TAA/CSM прошлого ракурса/сцены невалидна —
        // кадр начинается как первый (PT сбросит свой ключ сам по
        // scene_version, её база — тот же серийник мира). Флаг едет в кадр:
        // shadow_taa за счёт prev_csm=None пишет историю весом 1.0, а
        // point_shadow гасит атлас огней прежней сцены (№6 аудита смены сцен).
        let scene_changed = snapshot.scene_serial != self.prev_scene_serial;
        if snapshot.reset_history || scene_changed {
            self.prev_view_proj = None;
            self.prev_csm = None;
        }
        self.prev_scene_serial = snapshot.scene_serial;

        // --- CPU-подготовка uniform'ов -----------------------------------
        let t_frame = Instant::now();
        let csm = Self::compute_csm(snapshot);
        self.shadow_cascade_count = csm.len();
        // Смена числа каскадов/дальности теней перестраивает раскладку
        // атласа: prev_csm прошлого кадра описывает другие тайлы — история
        // теневого TAA невалидна, кадр пишется весом 1.0.
        let shadow_key = Some((snapshot.shadow_cascades, (snapshot.shadow_max_distance * 8.0) as u32));
        if self.prev_shadow_key.is_some() && self.prev_shadow_key != shadow_key {
            self.prev_csm = None;
        }
        self.prev_shadow_key = shadow_key;
        let view_proj =
            self.prepare_frame_uniforms(device, queue, snapshot, internal_size, target_size, &csm);
        let prep_ms = t_frame.elapsed().as_secs_f32() * 1000.0;

        // --- Стадии --------------------------------------------------------
        // GPU-таймер (этап 3): дочитываем период таймера с очереди
        // (Renderer::new без queue). Подъём готовых таймингов и маппинг
        // resolve'а — в service_gpu_timer, после submit'а кадра.
        if let Some(timer) = &mut self.gpu_timer {
            timer.ensure_period(queue);
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("graphon frame"),
        });
        self.encode_stages(snapshot, target, internal_size, &mut encoder, scene_changed);
        // Периодический расклад кадра: CPU-подготовка (там write_buffer,
        // который может блокироваться на занятой очереди) против стадий.
        if self.frame_index % 120 == 0 {
            let total_ms = t_frame.elapsed().as_secs_f32() * 1000.0;
            log::info!(
                "frame {}: cpu-подготовка (write_buffer) {prep_ms:.2} ms, весь render() {total_ms:.2} ms",
                self.frame_index
            );
        }

        self.frame_index += 1;
        self.prev_view_proj = Some(view_proj);
        self.prev_camera_pos = Some(snapshot.camera.position);
        // Стадия depth_pyramid в этом командном буфере обновит пирамиду —
        // со следующего кадра окклюзионный тест cs_cull ей может пользоваться.
        self.pyramid_valid = true;
        if !csm.is_empty() {
            // Хвост под текущий максимум (4): тайлы сверх числа каскадов не
            // рисуются, репроекция туда не попадает (cascade_index клампит).
            let mut mats = [Mat4::IDENTITY; 4];
            for (m, c) in mats.iter_mut().zip(&csm) {
                *m = c.view_proj;
            }
            self.prev_csm = Some(mats);
        }
        encoder.finish()
    }

    /// Каскады CSM кадра: при активном солнце — fit_cascades; диагностика
    /// (level ≥ 3.5) подменяет матрицы камерой, изолируя теневой пасс от
    /// CSM-математики.
    fn compute_csm(snapshot: &RenderSnapshot) -> Vec<crate::csm::Cascade> {
        let cam = &snapshot.camera;
        let sun_dir = snapshot
            .sun
            .filter(|s| s.intensity > 0.0)
            .map(|s| s.dir_to_light)
            .unwrap_or_else(|| vec3(0.0, 1.0, 0.0));
        if snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false) {
            // Радиус крупнейшего кастера сцены (мир): пэд каскадов к солнцу,
            // чтобы верх высоких стен у камеры не резался ближней плоскостью.
            let caster_extent = snapshot.instances.iter().fold(0.0f32, |acc, i| {
                let scale = i
                    .model
                    .x_axis
                    .length()
                    .max(i.model.y_axis.length())
                    .max(i.model.z_axis.length());
                acc.max(snapshot.meshes.asset(i.mesh).bounds_radius * scale)
            });
            // Число каскадов (1..4) и дальность теней: последний сплит —
            // минимум far камеры и настройки (≥ far — поведение прежнее).
            let count =
                (snapshot.shadow_cascades as usize).clamp(1, crate::draw_list::SHADOW_CASCADES);
            let far_shadow = cam.far.min(snapshot.shadow_max_distance.max(cam.near + 1.0));
            let mut cascades = fit_cascades(
                cam.inv_view_proj,
                sun_dir,
                cam.near,
                far_shadow,
                caster_extent.max(2.0),
                count,
            );
            // Диагностика (level ≥ 3.5): каскад 0 = матрица камеры (изоляция бага
            // теневого пасса от CSM-математики).
            if snapshot.shadow_debug && snapshot.shadow_debug_level >= 3.5 {
                for cascade in cascades.iter_mut() {
                    cascade.view_proj = cam.view_proj;
                    cascade.split_far = cam.far;
                    cascade.radius = SHADOW_DEBUG_CASCADE_RADIUS;
                }
            }
            cascades
        } else {
            Vec::new()
        }
    }

    /// Записывает все CPU-входы кадра в uniform/storage-буферы (write_buffer
    /// может блокироваться на занятой очереди — поэтому отдельно от стадий).
    /// Возвращает view_proj кадра для книги состояний (prev_*).
    fn prepare_frame_uniforms(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        internal_size: (u32, u32),
        target_size: (u32, u32),
        csm: &[crate::csm::Cascade],
    ) -> Mat4 {
        let num_lights = snapshot.lights.len().min(MAX_POINT_LIGHTS) as u32;
        let aspect = internal_size.0 as f32 / internal_size.1.max(1) as f32;
        let view_proj = self.write_frame_uniforms(
            queue,
            snapshot,
            internal_size,
            target_size,
            aspect,
            num_lights,
            csm,
        );
        // Выбор LOD кадра (49e): один расчёт до записей инстансов и
        // бакетов — оба пути согласованы; гистерезис по стабильным id.
        if self.lod_state.len() > 4 * MAX_INSTANCES as usize {
            self.lod_state.clear();
        }
        self.frame_lods = select_frame_lods(snapshot, &mut self.lod_state);
        self.upload_scene_assets(device, queue, snapshot, aspect);
        self.write_cull_and_graph_data(device, queue, snapshot, csm);

        // Декали (50a): один storage-буфер на весь массив (44 слова = 176 Б
        // на запись; зеркалит struct Decal в shaders/decal.wgsl). Слои/флаги
        // — u32, пишутся битовым представлением в f32-слот (байты те же).
        if !snapshot.decals.is_empty() {
            let mut data = Vec::with_capacity(crate::snapshot::MAX_DECALS * 44);
            for decal in snapshot.decals.iter().take(crate::snapshot::MAX_DECALS) {
                data.extend_from_slice(&decal.model.to_cols_array());
                data.extend_from_slice(&decal.inv_model.to_cols_array());
                data.extend_from_slice(&[decal.color.x, decal.color.y, decal.color.z, decal.alpha]);
                data.extend_from_slice(&[decal.roughness, decal.metal, 0.0, 0.0]);
                data.push(f32::from_bits(decal.albedo_layer));
                data.push(f32::from_bits(decal.normal_layer));
                data.push(f32::from_bits(decal.mr_layer));
                data.push(f32::from_bits(decal.blend));
            }
            queue.write_buffer(
                self.resources.decal_storage(),
                0,
                frame_uniform_as_bytes(&data),
            );
        }

        for cascade in 0..csm.len() {
            if let Some(c) = csm.get(cascade) {
                queue.write_buffer(
                    self.resources.shadow_vp(cascade).1,
                    0,
                    frame_uniform_as_bytes(&c.view_proj.to_cols_array()),
                );
            }
        }

        view_proj
    }

    /// Джиттер TAA, frame/lights uniform'ы, параметры пост-стека (Beautify)
    /// и локальные туманные объёмы. Возвращает view_proj кадра.
    fn write_frame_uniforms(
        &mut self,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        internal_size: (u32, u32),
        target_size: (u32, u32),
        aspect: f32,
        num_lights: u32,
        csm: &[crate::csm::Cascade],
    ) -> Mat4 {
        let cam = &snapshot.camera;
        // --- Джиттер TAA (Гальтон 2/3, 8 фаз) -----------------------------
        // Только при включённом TAA: без накопления дрожание некому
        // сглаживать — сырой кадр микроплавает по 8-фазному циклу.
        let (jx, jy) = if snapshot.taa_enabled {
            let jitter_index = (self.frame_index % TAA_JITTER_PHASES) as u32 + 1;
            (
                (halton(jitter_index, 2) - 0.5) * 2.0 / internal_size.0.max(1) as f32,
                (halton(jitter_index, 3) - 0.5) * 2.0 / internal_size.1.max(1) as f32,
            )
        } else {
            (0.0, 0.0)
        };
        // Сдвиг NDC после перспективного деления: c3.x += jx * c3.w.
        let mut proj_cols = cam.proj.to_cols_array();
        proj_cols[12] += jx * proj_cols[15];
        proj_cols[13] += jy * proj_cols[15];
        let proj_jittered = Mat4::from_cols_array(&proj_cols);
        let view_proj = proj_jittered * cam.view;
        let inv_view_proj = view_proj.inverse();

        let prev_view_proj = self.prev_view_proj.unwrap_or(view_proj);
        // Первый кадр / выключенный TAA — alpha=1 (прозрачная история);
        // иначе — вес истории из снапшота (ползунок редактора).
        let taa_alpha = if snapshot.taa_enabled && self.prev_view_proj.is_some() {
            snapshot.taa_history_alpha
        } else {
            1.0
        };

        // Path tracer: reset накопления при движении камеры и при входе в
        // режим (анимация сцены не сбрасывает — сойдшийся кадр показывает
        // «призраки» траекторий, см. комментарий pathtrace.wgsl).
        let pt_key = pt_scene_key(snapshot, snapshot.pt_temporal_enabled);
        let pt_reset = self.pt_prev_key != Some(pt_key);
        self.pt_prev_key = Some(pt_key);

        // SSRTGI: свой ключ — камера ВСЕГДА в ключе (накопление статичное,
        // без репроекции; в движении остаётся текущий 1-spp за кадр).
        let gi_key = gi_scene_key(snapshot);
        let gi_reset = self.gi_prev_key != Some(gi_key);
        self.gi_prev_key = Some(gi_key);

        let frame_uniform = build_frame_uniform(
            snapshot,
            &csm,
            num_lights,
            aspect,
            &view_proj,
            &inv_view_proj,
            &prev_view_proj,
            taa_alpha,
            internal_size,
            target_size,
            snapshot.cas_enabled,
            self.prev_csm.is_some(),
            self.frame_index,
            pt_reset,
            snapshot.pt_temporal_enabled,
            snapshot.pt_denoise_enabled,
            gi_reset,
        );
        if self.frame_index == 0 {
            log::info!(
                "DBG uniform: misc={:?} sun={:?} len={}",
                &frame_uniform[DBG_UNIFORM_RANGE],
                &frame_uniform[DBG_UNIFORM_SUN_RANGE],
                frame_uniform.len()
            );
        }
        queue.write_buffer(
            &self.resources.frame_buffer,
            0,
            frame_uniform_as_bytes(&frame_uniform),
        );
        // Время для dither-хэша fs_shadow (срез альфы, листва): паттерн
        // меняется покадрово — теневой TAA усредняет его в полутень.
        queue.write_buffer(
            &self.resources.shadow_time_buffer,
            0,
            frame_uniform_as_bytes(&[snapshot.time_s, 0.0, 0.0, 0.0]),
        );

        let mut lights_uniform = vec![0.0f32; MAX_POINT_LIGHTS * LIGHT_UNIFORM_STRIDE_F32];
        // Отбор теневых огней один раз (38d): tile_base = k * 6 граней.
        let shadow_sel = point_shadow_selection(snapshot);
        for (i, light) in snapshot.lights.iter().take(MAX_POINT_LIGHTS).enumerate() {
            let base = i * LIGHT_UNIFORM_STRIDE_F32;
            let shadow_tile = shadow_sel
                .iter()
                .position(|&li| li == i)
                .map_or(0.0, |k| (k * POINT_FACE_FACES + 1) as f32);
            lights_uniform[base..base + 4].copy_from_slice(&[
                light.position.x,
                light.position.y,
                light.position.z,
                light.radius,
            ]);
            lights_uniform[base + 4..base + 8].copy_from_slice(&[
                light.color.x,
                light.color.y,
                light.color.z,
                0.0,
            ]);
            // Прожектор (36b): ось + косинусы конусов. Внутренний конус
            // строго меньше внешнего (клампы) — smoothstep шейдера требует
            // edge0 < edge1; у точечного kind=0 и фактор всегда 1.
            let (dir, kind, cos_outer, cos_inner) = match light.spot {
                Some(s) => {
                    let outer = s.angle_deg.max(1.0).to_radians();
                    let inner = (outer * (1.0 - s.softness.clamp(0.0, 0.95))).max(outer - 1e-3);
                    (s.dir, 1.0f32, outer.cos(), inner.cos())
                }
                None => (Vec3::Y, 0.0f32, 1.0, 1.0),
            };
            lights_uniform[base + 8..base + 12].copy_from_slice(&[dir.x, dir.y, dir.z, kind]);
            // cone.z — база тайлов точечных теней (38d): 1 + tile_base,
            // 0 = огонь без тени (point_shadow_factor читает).
            lights_uniform[base + 12..base + 16].copy_from_slice(&[
                cos_outer,
                cos_inner,
                shadow_tile,
                0.0,
            ]);
        }
        queue.write_buffer(
            &self.resources.lights_buffer,
            0,
            frame_uniform_as_bytes(&lights_uniform),
        );

        // Параметры пост-стека (Beautify-каталог): единый uniform-буфер.
        // dt кадра — скорость адаптации автоэкспозиции (первый кадр: от нуля).
        let dt = (snapshot.time_s - self.prev_time_s).max(1e-3);
        self.prev_time_s = snapshot.time_s;
        let post_params = build_post_params(
            &snapshot.post,
            dt,
            snapshot
                .fog_volumes
                .len()
                .min(crate::snapshot::MAX_FOG_VOLUMES),
        );
        queue.write_buffer(
            &self.resources.post_params_buffer,
            0,
            frame_uniform_as_bytes(&post_params),
        );

        // Локальные туманные объёмы (2 × vec4 на объём).
        let mut volumes_uniform = vec![0.0f32; crate::snapshot::MAX_FOG_VOLUMES * 8];
        for (i, fv) in snapshot
            .fog_volumes
            .iter()
            .take(crate::snapshot::MAX_FOG_VOLUMES)
            .enumerate()
        {
            let base = i * 8;
            volumes_uniform[base..base + 4].copy_from_slice(&[
                fv.center.x,
                fv.center.y,
                fv.center.z,
                fv.radius,
            ]);
            volumes_uniform[base + 4..base + 8]
                .copy_from_slice(&[fv.tint.x, fv.tint.y, fv.tint.z, fv.density]);
        }
        queue.write_buffer(
            &self.resources.fog_volumes_buffer,
            0,
            frame_uniform_as_bytes(&volumes_uniform),
        );

        // Ленты тумана + шум + карта высот (FogParams в fog_scatter.wgsl):
        // info, wind, hm1 (угол + высота рельефа), hm2 (1/размер + флаг),
        // далее 8 × vec4 (kind, density, level, softness).
        let mut fog_params = vec![0.0f32; (4 + crate::snapshot::MAX_FOG_BANDS) * 4];
        let band_count = if snapshot.fog_enabled {
            snapshot.fog.bands.len().min(crate::snapshot::MAX_FOG_BANDS)
        } else {
            0
        };
        fog_params[0..4].copy_from_slice(&[
            band_count as f32,
            snapshot.fog.noise_strength,
            snapshot.fog.noise_scale,
            0.0,
        ]);
        fog_params[4..8]
            .copy_from_slice(&[snapshot.fog.wind[0], snapshot.fog.wind[1], 0.0, 0.0]);
        fog_params[8..12].copy_from_slice(&[
            snapshot.fog.heightmap_offset[0],
            snapshot.fog.heightmap_offset[1],
            snapshot.fog.heightmap_height,
            0.0,
        ]);
        let hm_size = [
            snapshot.fog.heightmap_size[0].max(1e-3),
            snapshot.fog.heightmap_size[1].max(1e-3),
        ];
        fog_params[12..16].copy_from_slice(&[
            1.0 / hm_size[0],
            1.0 / hm_size[1],
            if snapshot.fog_heightmap.is_some() { 1.0 } else { 0.0 },
            0.0,
        ]);
        for (i, b) in snapshot.fog.bands.iter().take(band_count).enumerate() {
            let base = 16 + i * 4;
            fog_params[base..base + 4].copy_from_slice(&[
                match b.kind {
                    crate::snapshot::FogBandKind::River => 0.0,
                    crate::snapshot::FogBandKind::Layer => 1.0,
                    crate::snapshot::FogBandKind::Terrain => 2.0,
                },
                b.density,
                b.level,
                b.softness,
            ]);
        }
        queue.write_buffer(
            &self.resources.fog_params_buffer,
            0,
            frame_uniform_as_bytes(&fog_params),
        );

        view_proj
    }

    /// Заливка ассетов и динамических данных кадра: GPU-меши и текстуры
    /// (лениво, из библиотеки снапшота), инстансы, палитра скиннинга,
    /// частицы, линии сетки редактора, кластеры света, прокси GI.
    fn upload_scene_assets(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        aspect: f32,
    ) {
        let cam = &snapshot.camera;
        let instance_count = snapshot.instances.len().min(MAX_INSTANCES);
        // GPU-буферы мешей: лениво из библиотеки снапшота (этап 7) — новые
        // файловые меши заливаются при первом кадре с ними, дальше кэш.
        // Текстурные слои — так же (этап 7b).
        self.resources.ensure_meshes(device, &snapshot.meshes);
        self.resources
            .ensure_textures(device, queue, &snapshot.textures, &snapshot.textures_data);
        // Equirect-окружения нод «Окружение (equirect)» (SG26f): слои по ключу.
        self.resources.ensure_sg_envs(queue, &snapshot.sg_envs);
        // Sky-граф: текстура бейка — до ensure_sky_env (группа биндит её view).
        self.resources.ensure_sky_bake(device);
        self.resources.ensure_sky_env(
            device,
            queue,
            snapshot.sky_env.as_ref(),
            snapshot.sky_graph.is_some(),
        );
        // Текстуры тумана (шум + карта высот): перезаливка/пересборка
        // fog scatter group при смене ключей.
        self.resources.ensure_fog_textures(
            device,
            queue,
            snapshot.fog_noise.as_ref(),
            snapshot.fog_heightmap.as_ref(),
        );

        // Кластерные битмаски света (фаза 3, приём Bevy).
        let clusters = build_light_clusters(snapshot, aspect, 1.0 / cam.proj.to_cols_array()[5]);
        queue.write_buffer(&self.resources.cluster_buffer, 0, cluster_bytes(&clusters));

        // Сцена для GI-фолбэка: прокси + BVH (фаза 5), буфер растёт при
        // необходимости.
        let gi_scene = build_gi_scene(snapshot);
        let gi_bytes = (gi_scene.len() * 4) as u64;
        self.resources.ensure_gi_proxy_capacity(device, gi_bytes);
        queue.write_buffer(&self.resources.gi_proxy_buffer, 0, f32_bytes(&gi_scene));

        // Запечённые объёмы световых проб (APV этап 2, мультивольюмы):
        // перезаливка при смене набора Arc'ов (запекание/загрузка сцены
        // ставят новые). SH всех вольюмов конкатенируются в один атлас
        // (буфер растёт через ensure_probe_capacity — пересобирает группы
        // света/gi_trace); meta — uniform-таблица: шапка 4 f32 (x = число
        // записей) + до MAX_PROBE_TABLE_ENTRIES записей по PROBE_META_FLOATS
        // (dims/origin/spacing + sh_offset первой пробы в атласе). Сэмплинг
        // с кроссфейдом — shaders/probes.wgsl.
        let probe_list: Vec<&std::sync::Arc<crate::probe::ProbeVolumeData>> = snapshot
            .probe_volumes
            .iter()
            .take(crate::probe::MAX_PROBE_TABLE_ENTRIES)
            .collect();
        if probe_list.len() < snapshot.probe_volumes.len() {
            log::warn!(
                "APV: {} вольюмов на сцене — в рендер идут первые {}",
                snapshot.probe_volumes.len(),
                probe_list.len()
            );
        }
        let probe_changed = self.prev_probes.len() != probe_list.len()
            || self
                .prev_probes
                .iter()
                .zip(probe_list.iter())
                .any(|(a, b)| !std::sync::Arc::ptr_eq(a, b));
        if probe_changed {
            let total_floats: usize = probe_list.iter().map(|d| d.sh.len()).sum();
            if total_floats > 0 {
                self.resources
                    .ensure_probe_capacity(device, (total_floats * 4) as u64);
                let mut atlas = Vec::with_capacity(total_floats);
                for d in &probe_list {
                    atlas.extend_from_slice(&d.sh);
                }
                queue.write_buffer(&self.resources.probe_sh_buffer, 0, f32_bytes(&atlas));
            }
            let mut meta =
                vec![0.0f32; 4 + crate::probe::MAX_PROBE_TABLE_ENTRIES * crate::probe::PROBE_META_FLOATS];
            meta[0] = probe_list.len() as f32;
            let mut sh_offset = 0usize;
            for (i, d) in probe_list.iter().enumerate() {
                let base = 4 + i * crate::probe::PROBE_META_FLOATS;
                meta[base] = d.dims[0] as f32;
                meta[base + 1] = d.dims[1] as f32;
                meta[base + 2] = d.dims[2] as f32;
                meta[base + 3] = 1.0;
                meta[base + 4] = d.origin[0];
                meta[base + 5] = d.origin[1];
                meta[base + 6] = d.origin[2];
                meta[base + 8] = d.spacing[0];
                meta[base + 9] = d.spacing[1];
                meta[base + 10] = d.spacing[2];
                meta[base + 12] = sh_offset as f32;
                sh_offset += d.sh.len();
            }
            queue.write_buffer(&self.resources.probe_meta_buffer, 0, f32_bytes(&meta));
            self.prev_probes = probe_list.into_iter().cloned().collect();
        }

        // Инстансы (фаза 5): одна запись на объект в общий storage-буфер.
        // Уровень LOD (49c) уже выбран кадром (select_frame_lods).
        // moved для окклюзионного куллинга: сравнение с трансформом прошлого
        // кадра РЕНДЕРЕРА (трекинг по object_id, как lod_state) — world-side
        // prev_model не используем: он собственность velocity и в части
        // путей спавна мусорный (assets.rs писал Mat4::ZERO). Новый id —
        // moved: консервативно не тестируем свежий объект.
        if self.prev_models.len() > 4 * MAX_INSTANCES as usize {
            self.prev_models.clear();
        }
        let mut occl_moved = Vec::with_capacity(instance_count);
        for instance in snapshot.instances.iter().take(instance_count) {
            let moved = self.prev_models.get(&instance.object_id) != Some(&instance.model);
            self.prev_models.insert(instance.object_id, instance.model);
            occl_moved.push(moved);
        }
        // Зеркало id для readback флагов окклюзии (пары позиционные).
        self.last_instance_ids = snapshot
            .instances
            .iter()
            .take(instance_count)
            .map(|i| i.object_id)
            .collect();
        let mut instance_data = Vec::with_capacity(instance_count * 64);
        for (i, instance) in snapshot.instances.iter().enumerate().take(instance_count) {
            let (lod, forced) = self.frame_lods.get(i).copied().unwrap_or((0, false));
            let record = build_instance_record(
                instance,
                &snapshot.meshes,
                lod,
                forced,
                occl_moved[i],
            );
            instance_data.extend_from_slice(&record);
        }
        if !instance_data.is_empty() {
            queue.write_buffer(
                self.resources.instances_buffer(),
                0,
                frame_uniform_as_bytes(&instance_data),
            );
        }

        // Кастомные параметры поверхностей (42a): блок на инстанс-снапшот —
        // built-in (object_id, surface_index, instance, material_slot) +
        // значения layout'а. 42a/42b пишут дефолты всем; per-surface — 42c.
        let surface_words = build_custom_param_blocks(
            &snapshot.instances,
            &snapshot.custom_params,
            instance_count,
            true,
        );
        if !surface_words.is_empty() {
            self.resources.ensure_surface_params_capacity(
                device,
                instance_count as u64,
                snapshot.custom_params.block_bytes_of(true),
            );
            queue.write_buffer(
                &self.resources.sg_surface_params_buffer,
                0,
                cluster_bytes(&surface_words),
            );
        }
        // Материальный набор (42b) — зеркально, b10.
        let material_words = build_custom_param_blocks(
            &snapshot.instances,
            &snapshot.custom_params,
            instance_count,
            false,
        );
        if !material_words.is_empty() {
            self.resources.ensure_material_params_capacity(
                device,
                instance_count as u64,
                snapshot.custom_params.block_bytes_of(false),
            );
            queue.write_buffer(
                &self.resources.sg_material_params_buffer,
                0,
                cluster_bytes(&material_words),
            );
        }

        // Палитра скиннинга (этап 13c): joint-матрицы кадра, буфер растёт
        // с числом анимированных инстансов.
        if !snapshot.skin_palette.is_empty() {
            let mut flat = Vec::with_capacity(snapshot.skin_palette.len() * 16);
            for m in &snapshot.skin_palette {
                flat.extend_from_slice(&m.to_cols_array());
            }
            self.resources
                .ensure_skin_capacity(device, snapshot.skin_palette.len() as u64);
            queue.write_buffer(&self.resources.skin_palette_buffer, 0, f32_bytes(&flat));
        }

        // Частицы (этап 17): записи кадра + uniforms систем (слой текстуры,
        // глубина fade). Симуляция уже отработала в мире (World::update).
        let particle_records = snapshot.particles.records.len() as u64
            / crate::snapshot::PARTICLE_RECORD_FLOATS as u64;
        if particle_records > 0 {
            self.resources
                .ensure_particle_capacity(device, particle_records);
            queue.write_buffer(
                self.resources.particle_buffer(),
                0,
                f32_bytes(&snapshot.particles.records),
            );
            let mut params = vec![0.0f32; crate::snapshot::MAX_PARTICLE_SYSTEMS * 4];
            for (i, d) in snapshot
                .particles
                .draws
                .iter()
                .take(crate::snapshot::MAX_PARTICLE_SYSTEMS)
                .enumerate()
            {
                params[i * 4] = d.texture_layer as f32;
                params[i * 4 + 1] = d.soft;
                params[i * 4 + 2] = if d.additive { 1.0 } else { 0.0 };
            }
            queue.write_buffer(
                self.resources.particle_params_buffer(),
                0,
                f32_bytes(&params),
            );
        }

        // Сетка редактора (этап 24a): линии кадра строит CPU, буфер растёт
        // при необходимости. Нет сетки (Play, скрыта) — счётчик в 0, пасс
        // не рисует.
        self.resources.grid_vertex_count = 0;
        if let Some(grid) = snapshot.editor_grid {
            let mut lines = Vec::with_capacity(4096);
            crate::passes::grid::build_lines(&grid, &mut lines);
            self.resources
                .ensure_grid_capacity(device, lines.len() as u64);
            self.resources.grid_vertex_count = (lines.len() / 6) as u32;
            queue.write_buffer(&self.resources.grid_vertex_buffer, 0, f32_bytes(&lines));
        }

        // Вспышка поверхности (клик в «Поверхностях»): вершины льются один
        // раз на вспышку — тот же Arc даёт тот же адрес; матрица объекта и
        // затухание едут маленьким uniform каждый кадр.
        self.resources.surface_flash_vertex_count = 0;
        if let Some(flash) = snapshot
            .surface_flash
            .as_ref()
            .filter(|f| f.color[3] > 0.0 && f.verts.len() >= 9)
        {
            let addr = std::sync::Arc::as_ptr(&flash.verts) as usize;
            if addr != self.resources.surface_flash_verts_uploaded {
                self.resources
                    .ensure_surface_flash_capacity(device, flash.verts.len() as u64);
                queue.write_buffer(
                    &self.resources.surface_flash_vertex_buffer,
                    0,
                    f32_bytes(&flash.verts),
                );
                self.resources.surface_flash_verts_uploaded = addr;
            }
            let mut uniform = Vec::with_capacity(20);
            uniform.extend_from_slice(&flash.model.to_cols_array());
            uniform.extend_from_slice(&flash.color);
            queue.write_buffer(
                &self.resources.surface_flash_uniform_buffer,
                0,
                f32_bytes(&uniform),
            );
            self.resources.surface_flash_vertex_count = (flash.verts.len() / 3) as u32;
        }
    }

    /// Cull-буфер кадра: заголовок + indirect-аргументы, шейдер-графы
    /// (варианты SG2, бакеты SG8, страницы параметров) и слоты фильтра
    /// vs_shadow.
    fn write_cull_and_graph_data(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        csm: &[crate::csm::Cascade],
    ) {
        // Cull-буфер: заголовок (mesh_count) + indirect-аргументы каждый
        // кадр — indexCount статичен, instanceCount = 0 (обнуление счётчиков
        // компакции; cs_zero упразднён). Раскладка динамическая — при росте
        // библиотеки буфер и его группы пересоздаются (ensure_cull_capacity).
        let mesh_count = snapshot.meshes.len();
        self.resources
            .ensure_cull_capacity(device, mesh_count as u64);
        self.resources.set_frame_mesh_count(mesh_count);
        let mut args = vec![0u32; cull_header_args_words(mesh_count as u64) as usize];
        args[0] = mesh_count as u32;
        // Слово 1 — живое число инстансов: cs_cull охраняется им, а не
        // arrayLength (буфер всегда на полный пул, хвост — протухшие записи).
        args[1] = snapshot.instances.len().min(MAX_INSTANCES) as u32;
        // Слоты (меш, уровень) (49d): indexCount уровня из геометрии;
        // уровни сверх lod_count — 0 (пассы не диспетчат, кулл не пишет).
        let lod_max = resources::CULL_LOD_MAX as usize;
        for m in 0..mesh_count {
            let asset = snapshot.meshes.asset(MeshId(m as u32));
            for l in 0..lod_max {
                let count = asset.lod_index_count(l);
                let slot = resources::cull_args_slot(m as u64, l as u64) as usize;
                args[CULL_ARGS_BASE as usize + slot] = count;
                args[cull_trans_args_base(mesh_count as u64) as usize + slot] = count;
            }
        }
        queue.write_buffer(self.resources.cull_buffer(), 0, cluster_bytes(&args));

        // Окклюзионный куллинг (Hi-Z): настройки узла «Мир» → uniform cs_cull
        // (x = вкл, y = порог кадров, z = глубинный запас, w = mip-сдвиг;
        // зеркалит occl_params в cull.wgsl). Выключается, пока пирамида
        // глубины не валидна (первый кадр / кадр после ресайза): мусор в
        // неинициализированной пирамиде дал бы массовый ложный отсев.
        // Слова статистики обнуляются (шейдер инкрементирует по факту отсева;
        // слова 1–3 — DEBUG-счётчики cull.wgsl). Счётчики гистерезиса
        // НЕ трогаем: персистентны между кадрами, привязка к id объекта —
        // на стороне шейдера.
        let occl = &snapshot.occlusion;
        let occl_on = occl.enabled && self.pyramid_valid;
        let prev_cam = self.prev_camera_pos.unwrap_or(snapshot.camera.position);
        queue.write_buffer(
            self.resources.occl_params_buffer(),
            0,
            f32_bytes(&[
                if occl_on { 1.0 } else { 0.0 },
                occl.frames.max(1) as f32,
                occl.margin.max(0.0),
                occl.mip_bias,
                prev_cam.x,
                prev_cam.y,
                prev_cam.z,
                0.0,
            ]),
        );
        queue.write_buffer(self.resources.occl_stats_buffer(), 0, &[0u8; 16]);

        // Шейдер-графы (SG2): компиляция вариантов + CPU-списки граф-
        // инстансов в хвосте cull-буфера (кулл их пропустил, gbuffer-пасс
        // рисует по слотам с динамическим offset). Прозрачные с графом
        // остаются в glass-списках с дефолтной поверхностью (этап SG3).
        // SG16: записи с code — рукописные .wgsl, варианты по хэшу текста.
        let graph_variants: Vec<&crate::snapshot::SgFrameGraph> = {
            // Уникальность по (uid, стат-хэш): один uid — несколько вариантов.
            let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
            let mut out = Vec::new();
            for g in snapshot
                .surface_graphs
                .iter()
                .chain(snapshot.post_graphs.iter())
                .chain(snapshot.sky_graph.iter())
                .chain(snapshot.compute_graphs.iter())
            {
                let sk = if g.code.is_some() {
                    0
                } else {
                    crate::shader_graph::ShaderGraph::static_hash_of(&g.statics)
                };
                if seen.insert((g.uid, sk)) {
                    out.push(g);
                }
            }
            out
        };
        self.resources.ensure_surface_variants(
            device,
            &graph_variants,
            &snapshot.fn_graphs,
            &snapshot.custom_params.layout,
        );
        // Универсальный пасс (SG21c): свободный граф-замена deferred light.
        // Сначала — заливка пользовательских текстур свободных графов
        // (хвост SG24e): подмена заглушки изображением из библиотек снапшота.
        let mut user_graphs: Vec<&crate::shader_graph::ShaderGraph> = Vec::new();
        if let Some(f) = &snapshot.free_light {
            user_graphs.push(&f.graph);
        }
        user_graphs.extend(snapshot.free_compute.iter().map(|f| &f.graph));
        self.resources.ensure_sg_user_textures(&user_graphs);
        self.resources.ensure_free_light(
            device,
            queue,
            snapshot.free_light.as_ref(),
            &snapshot.textures,
            &snapshot.textures_data,
        );
        // Свободные compute-графы (SG21d): стек SG15-стиля.
        self.resources.ensure_free_compute(
            device,
            queue,
            &snapshot.free_compute,
            &snapshot.textures,
            &snapshot.textures_data,
        );
        let variant_of: HashMap<(u64, u64), usize> = self
            .resources
            .surface_variants
            .iter()
            .enumerate()
            .map(|(i, v)| ((v.uid, v.static_key), i))
            .collect();
        // SG8: третий ключ бакета — значения параметров (params_key):
        // одинаковые значения → один draw с одной uniform-страницей.
        // Секции (41c): секционные инстансы (в т.ч. с дефолтным PBR —
        // вариант-сентинел) попадают в бакеты по (вариант, меш, секция,
        // ключ значений материала); обычные PBR-инстансы рисует cull.
        // Окклюзия (Hi-Z): флаги readback'а — окклюдированные инстансы
        // просто не попадают в бакеты (не рисуются), но в снапшоте
        // остаются — флаги продолжают обновляться, без дребезга.
        let occluded_ids: std::collections::HashSet<u64> = if snapshot.occlusion.enabled {
            snapshot
                .occlusion_flags
                .as_ref()
                .map(|f| {
                    f.ids
                        .iter()
                        .zip(f.flags.iter())
                        .filter(|(_, flag)| **flag == 1)
                        .map(|(id, _)| *id)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            std::collections::HashSet::new()
        };
        self.occl_skipped = 0;
        let mut buckets: Vec<(usize, u32, u32, u64, u8, Vec<u32>)> = Vec::new();
        let mut glass_buckets: Vec<(usize, u32, u32, u64, u8, Vec<u32>)> = Vec::new();
        let mut bucket_of: HashMap<(usize, u32, u32, u64, u8), usize> = HashMap::new();
        let mut glass_bucket_of: HashMap<(usize, u32, u32, u64, u8), usize> = HashMap::new();
        for (i, inst) in snapshot.instances.iter().enumerate().take(MAX_INSTANCES) {
            // Уровень инстанса (49e): бакет ключуется им — дро рисует свой
            // диапазон (секция, уровень).
            let (lod, _) = self.frame_lods.get(i).copied().unwrap_or((0, false));
            let is_sg = inst.material.shader != 0;
            if !is_sg && !inst.sectioned {
                continue; // обычные PBR — indirect-путь cull'а
            }
            if occluded_ids.contains(&inst.object_id) {
                self.occl_skipped += 1;
                continue; // окклюзирован — бакет не собираем, дро нет
            }
            // SG11b: вариант выбирает стат-ключ инстанса; у секции с
            // дефолтным PBR варианта нет — рисует gbuffer/glass-пайплайн.
            let (vi, params_key) = if is_sg {
                let Some(&vi) =
                    variant_of.get(&(inst.material.shader, inst.material.sg_statics_key))
                else {
                    continue;
                };
                (vi, inst.material.sg_params_key)
            } else {
                (
                    resources::DEFAULT_PIPELINE_VARIANT,
                    pbr_bucket_key(&inst.material),
                )
            };
            // Класс графа делит бакеты: Surface — gbuffer-непрозрачные,
            // Glass — forward-прозрачные (extract не пускает граф не в свой
            // класс, здесь просто раскладываем по прозрачности).
            let (list, index_of, key) = if inst.transparent {
                (
                    &mut glass_buckets,
                    &mut glass_bucket_of,
                    (vi, inst.mesh.0, inst.section, params_key, lod),
                )
            } else {
                (
                    &mut buckets,
                    &mut bucket_of,
                    (vi, inst.mesh.0, inst.section, params_key, lod),
                )
            };
            let idx = match index_of.get(&key) {
                Some(&idx) => idx,
                None => {
                    list.push((vi, inst.mesh.0, inst.section, key.3, lod, Vec::new()));
                    index_of.insert(key, list.len() - 1);
                    list.len() - 1
                }
            };
            list[idx].5.push(i as u32);
        }
        if buckets.len() + glass_buckets.len() > resources::MAX_GRAPH_DRAWS {
            log::warn!(
                "граф-инстансов больше {} дро-бакетов — хвост кадра не нарисован",
                resources::MAX_GRAPH_DRAWS
            );
        }
        // Страницы параметров (SG8): слот k рисует страницу k; страницы
        // пост-цепочки — после слотов. Заполняются из снапшота по (uid, key).
        let page_floats = crate::shader_graph::SG_PARAMS_PAGE_FLOATS;
        let mut pages = vec![0.0f32; resources::SG_PARAMS_PAGES * page_floats];
        let page_of_entry: HashMap<(u64, u64), &[f32]> = snapshot
            .surface_graphs
            .iter()
            .map(|g| ((g.uid, g.params_key), &g.params_page[..]))
            .collect();
        let mut region =
            vec![0u32; resources::MAX_GRAPH_DRAWS * resources::GRAPH_SLOT_ENTRIES as usize];
        self.resources.graph_draws.clear();
        self.resources.glass_graph_draws.clear();
        let mut slot = 0usize;
        for (draws, list) in [
            (&mut self.resources.graph_draws, &buckets),
            (&mut self.resources.glass_graph_draws, &glass_buckets),
        ] {
            for (vi, mesh, section, key, lod, indices) in
                list.iter().take(resources::MAX_GRAPH_DRAWS - slot)
            {
                let n = indices.len().min(resources::GRAPH_SLOT_ENTRIES as usize);
                region[slot * resources::GRAPH_SLOT_ENTRIES as usize
                    ..slot * resources::GRAPH_SLOT_ENTRIES as usize + n]
                    .copy_from_slice(&indices[..n]);
                // Диапазон индексов (41c + 49e): (секция, уровень) из ассета,
                // АБСОЛЮТНЫЙ (объединённый буфер уровней); WHOLE_MESH — весь
                // буфер уровня (обычный SG-бакет).
                let asset = snapshot.meshes.asset(crate::mesh::MeshId(*mesh));
                let (first_index, index_count) = if *section == resources::WHOLE_MESH_SECTION {
                    asset.lod_absolute_range(*lod as usize).unwrap_or((0, 0))
                } else {
                    asset
                        .lod_absolute_surface_range(*lod as usize, *section as usize)
                        .unwrap_or((0, 0))
                };
                draws.push(resources::GraphDraw {
                    variant: *vi,
                    mesh: *mesh,
                    byte_offset: resources::cull_graph_slot_bytes(mesh_count as u64, slot),
                    params_offset: resources::sg_params_page_offset(slot),
                    count: n as u32,
                    first_index,
                    index_count,
                });
                // Содержимое страницы: (uid варианта, ключ значений) бакета.
                // Секции с дефолтным PBR (41c) страницу не читают — слот
                // остаётся нулевым, surface_variants по сентинелу не ищем.
                if *vi != resources::DEFAULT_PIPELINE_VARIANT {
                    let uid = self.resources.surface_variants[*vi].uid;
                    if let Some(src) = page_of_entry.get(&(uid, *key)) {
                        pages[slot * page_floats..slot * page_floats + page_floats]
                            .copy_from_slice(src);
                    }
                }
                slot += 1;
            }
        }
        for (i, g) in snapshot
            .post_graphs
            .iter()
            .enumerate()
            .take(resources::SG_POST_PARAM_PAGES)
        {
            let p = resources::MAX_GRAPH_DRAWS + i;
            pages[p * page_floats..p * page_floats + page_floats].copy_from_slice(&g.params_page);
        }
        // Sky-граф: последняя страница пост-региона (одна, оверрайдов нет).
        if let Some(g) = &snapshot.sky_graph {
            let p = resources::SG_SKY_PARAM_PAGE;
            pages[p * page_floats..p * page_floats + page_floats].copy_from_slice(&g.params_page);
        }
        // Стек compute-графов (SG15): страницы сразу за пост-цепочкой.
        for (i, g) in snapshot
            .compute_graphs
            .iter()
            .enumerate()
            .take(resources::MAX_SG_COMPUTE_STACK)
        {
            let p = resources::MAX_GRAPH_DRAWS + resources::SG_POST_PARAM_PAGES + i;
            pages[p * page_floats..p * page_floats + page_floats].copy_from_slice(&g.params_page);
        }
        queue.write_buffer(self.resources.graph_params_buffer(), 0, f32_bytes(&pages));
        queue.write_buffer(
            self.resources.cull_buffer(),
            (resources::cull_graph_words_base(mesh_count as u64) * 4) as u64,
            cluster_bytes(&region),
        );
        // Слоты фильтра vs_shadow: слот m = mesh m (identity), по 64 слова —
        // пишутся один раз на размер библиотеки.
        if self.shadow_ids_written < mesh_count {
            let mut ids = vec![0u32; mesh_count * 64];
            for (m, slot) in ids.chunks_exact_mut(64).enumerate() {
                slot[0] = m as u32;
            }
            queue.write_buffer(self.resources.shadow_mesh_ids(), 0, cluster_bytes(&ids));
            self.shadow_ids_written = mesh_count;
        }

        // Отсев кастеров теней (38c): VP объёмов + заголовок + indirect-
        // аргументы shadow_cull-буфера. Списки и instanceCount пишет
        // cs_shadow_cull (обнуление счётчиков — здесь, как у cull-буфера).
        // Объёмы: каскады CSM + грани точечных (38d), слоты подряд 0..N.
        self.resources
            .ensure_shadow_cull_capacity(device, mesh_count as u64);
        let cascade_count = csm.len().min(resources::MAX_SHADOW_VOLUMES as usize);
        // Отбор огней тот же, что в упаковке юниформа света (чистая функция).
        let shadow_sel = point_shadow_selection(snapshot);
        let face_count = shadow_sel.len() * POINT_FACE_FACES;
        let volumes = (cascade_count + face_count).min(resources::MAX_SHADOW_VOLUMES as usize);
        let mut vps = vec![0.0f32; (resources::MAX_SHADOW_VOLUMES * 16) as usize];
        for (v, c) in csm.iter().take(cascade_count).enumerate() {
            vps[v * 16..v * 16 + 16].copy_from_slice(&c.view_proj.to_cols_array());
        }
        // Матрицы граней и слоты огней — [позиция, 1/радиус]. Оба региона
        // заливаются ПО ОДНОЙ записи на буфер: каждый queue.write_buffer
        // стоит ~1 мс, 72 записи граней съедали ~90 мс/кадр (6 FPS при
        // ≥6 огнях с cast_shadows).
        // Слот VP — 256 Б (= 64 f32, шаг биндинга под-диапазонов), матрица
        // в начале слота; весь буфер заливается одной записью.
        let mut face_vps = vec![0.0f32; crate::csm::POINT_FACE_TOTAL * 64];
        let mut face_ids = vec![0u32; face_count * mesh_count * 64];
        for (k, &li) in shadow_sel.iter().enumerate() {
            let light = &snapshot.lights[li];
            let radius = light.radius.max(0.05);
            let words = [
                light.position.x.to_bits(),
                light.position.y.to_bits(),
                light.position.z.to_bits(),
                (1.0 / radius).to_bits(),
            ];
            for f in 0..POINT_FACE_FACES {
                let face = k * POINT_FACE_FACES + f;
                let vp = point_face_vp(light.position, f, radius);
                face_vps[face * 64..face * 64 + 16].copy_from_slice(&vp.to_cols_array());
                let slot = face * mesh_count * 64;
                for cell in face_ids[slot..slot + mesh_count * 64].chunks_exact_mut(64) {
                    cell[..4].copy_from_slice(&words);
                }
                let v = cascade_count + face;
                if v < resources::MAX_SHADOW_VOLUMES as usize {
                    vps[v * 16..v * 16 + 16].copy_from_slice(&vp.to_cols_array());
                }
            }
        }
        queue.write_buffer(
            self.resources.point_face_vp_buffer(),
            0,
            f32_bytes(&face_vps),
        );
        // Нет кастующих огней — ids-регион пуст, запись пропускается.
        if !face_ids.is_empty() {
            queue.write_buffer(self.resources.point_face_ids(), 0, cluster_bytes(&face_ids));
        }
        queue.write_buffer(self.resources.shadow_volume_vps(), 0, f32_bytes(&vps));
        // Теневые слоты (динамические, 41c без капа 4): по мешу реальные
        // секции (кап 128) + whole-слот; префикс section_base идёт в
        // заголовок буфера, тот же маппинг повторяют cs_shadow_cull и
        // теневые пассы. Кап общего числа слотов: меши сверх него
        // сжимаются до whole-слота (минимум один слот на меш гарантируем).
        let mut section_base = Vec::with_capacity(mesh_count as usize + 1);
        section_base.push(0u32);
        for m in 0..mesh_count {
            let asset = snapshot.meshes.asset(MeshId(m as u32));
            let prev = section_base.last().copied().unwrap_or(0);
            let next = prev + resources::shadow_mesh_slots(asset.surface_count()) as u32;
            section_base.push(next.min(resources::MAX_SHADOW_SLOTS as u32).max(prev + 1));
        }
        let total_slots = *section_base.last().expect("префикс не пуст");
        let mut shadow_args = vec![
            0u32;
            resources::shadow_args_base(mesh_count as u64) as usize
                + (resources::MAX_SHADOW_VOLUMES * total_slots.max(1) as u64
                    * resources::CULL_ARGS_STRIDE) as usize
        ];
        shadow_args[0] = volumes as u32;
        shadow_args[1] = snapshot.instances.len().min(MAX_INSTANCES) as u32;
        shadow_args[2] = mesh_count as u32;
        shadow_args[3] = total_slots;
        shadow_args[resources::shadow_section_base_word(0) as usize
            ..resources::shadow_section_base_word(mesh_count as u64) as usize + 1]
            .copy_from_slice(&section_base);
        // Аргументы per (объём, слот): АБСОЛЮТНЫЙ диапазон (секция, уровень)
        // (41c + 49f). Уровень per (объём, меш): каскад CSM — по дальней
        // границе (тени низкочастотны, коарс допустим), грани точечных —
        // LOD0 (объекты у огня близкие). Один диапазон на слот — все
        // инстансы слота рисуются одним уровнем. Секции без диапазона —
        // indexCount 0 (дро no-op); whole-слот — весь уровень меша.
        let tan_half_fov = 1.0 / snapshot.camera.proj.to_cols_array()[5];
        for v in 0..volumes {
            let split_far = csm.get(v).map(|c| c.split_far);
            for m in 0..mesh_count {
                let asset = snapshot.meshes.asset(MeshId(m as u32));
                let count = asset.lod_count();
                let lod = if !snapshot.lod_enabled || count <= 1 {
                    0
                } else if let Some(far) = split_far {
                    // Оценка экранного радиуса по радиусу сферы ассета
                    // (масштаб инстансов неизвестен на CPU — берём радиус
                    // как есть; коарс тени на дальних каскадах приемлем).
                    let r_screen = asset.bounds_radius / (far * tan_half_fov + 1e-6);
                    select_lod_level(r_screen, count, snapshot.lod_bias, 0)
                } else {
                    0
                };
                let base = section_base[m as usize];
                // Реальные секции меша в слотах base..whole, whole-слот —
                // весь уровень (whole-mesh кастеры и секции сверх капа).
                let real = section_base[m as usize + 1] - base - 1;
                for s in 0..real {
                    let slot = resources::shadow_args_slot(
                        v as u64,
                        (base + s) as u64,
                        mesh_count as u64,
                        total_slots as u64,
                    ) as usize;
                    if let Some((first, count)) = asset.lod_absolute_surface_range(lod, s as usize)
                    {
                        shadow_args[slot] = count;
                        shadow_args[slot + 2] = first;
                    }
                }
                let whole = resources::shadow_args_slot(
                    v as u64,
                    (base + real) as u64,
                    mesh_count as u64,
                    total_slots as u64,
                ) as usize;
                if let Some((first, count)) = asset.lod_absolute_range(lod) {
                    shadow_args[whole] = count;
                    shadow_args[whole + 2] = first;
                }
            }
        }
        queue.write_buffer(
            self.resources.shadow_cull_buffer(),
            0,
            cluster_bytes(&shadow_args),
        );
        self.resources
            .set_frame_shadow_slots(section_base, total_slots as u64);
    }

    /// Кодирование стадий кадра (self.stages) в командный буфер.
    fn encode_stages(
        &mut self,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        internal_size: (u32, u32),
        encoder: &mut CommandEncoder,
        scene_changed: bool,
    ) {
        // Число граней считает та же чистая функция, что и CPU-запись кадра.
        self.shadow_point_faces = point_shadow_selection(snapshot).len() * POINT_FACE_FACES;
        // GPU-таймер (этап 3): активен только при поддержке устройства
        // (поле Some) и включённой галке «Профайлера». Слоты кадра
        // раздаются пассам через ctx.gpu_stamp() в порядке создания.
        let gpu_active = self.gpu_timer.is_some() && crate::gpu_timer::gpu_timing_enabled();
        let mut ctx = FrameContext {
            encoder,
            resources: &mut self.resources,
            snapshot,
            target,
            target_size: internal_size,
            render_scale: self.render_scale,
            frame_index: self.frame_index,
            shadow_point_faces: self.shadow_point_faces,
            shadow_cascade_count: self.shadow_cascade_count,
            scene_changed,
            report: crate::render_graph::FrameReport::new(
                self.frame_index,
                self.render_scale,
                self.stages.len(),
            ),
            gpu_timer: if gpu_active {
                self.gpu_timer.as_ref().map(|t| t.frame_view())
            } else {
                None
            },
        };

        for (stage_idx, stage) in self.stages.iter().enumerate() {
            ctx.report.begin_stage(stage_idx);
            // Debug-гейтинг (этапы 34b/34c/34f): light_complexity показывает
            // сырой счёт источников из deferred_light, override-режимы
            // (материал 27–30 и позиции 22/34–38) — атрибут, записанный
            // gbuffer-пассом прямо в LightBuffer (позиции — из
            // интерполированного вариинга: глубинная реконструкция
            // давала швы). Стадиям, пишущим в LightBuffer и его наследников
            // (вплоть до TAA), делать нечего; композит читает light_buffer
            // напрямую (bgl_composite b20).
            if matches!(
                snapshot.debug_view,
                DebugView::LightComplexity
                    | DebugView::WorldPos
                    | DebugView::NormalWorld
                    | DebugView::NormalTangent
                    | DebugView::Texcoord0
                    | DebugView::Emission
                    | DebugView::PosCameraWorld
                    | DebugView::PosObject
                    | DebugView::PosView
                    | DebugView::PosAbsWorld
                    | DebugView::TangentBasis
                    | DebugView::Wireframe
                    | DebugView::OverdrawOpaque
                    | DebugView::OverdrawTransparent
            ) && matches!(
                stage.name,
                "indirect_apply"
                    | "sky"
                    | "ssr"
                    | "gi_trace"
                    | "gi_apply"
                    | "particles"
                    | "volumetric_fog"
                    | "forward_transparent"
                    | "editor_grid"
                    | "editor_outline"
                    | "taa"
                    | "path_trace"
                    | "shader_post"
                    | "dof"
                    | "bloom_down"
                    | "bloom_up"
                    | "exposure"
                    | "lens_flares"
            ) {
                ctx.report.note_skip("debug-режим: стадия не участвует");
                continue;
            }
            // Wireframe (34d): LightBuffer уже нарисован линиями — и
            // подготовительные стадии (глубина готова после gbuffer), и
            // свет ему не нужны. Overdraw (34e): LightBuffer — счётчик
            // слоёв, геометрию рисует сам пасс (даже gbuffer не нужен).
            if matches!(
                snapshot.debug_view,
                DebugView::Wireframe | DebugView::OverdrawOpaque | DebugView::OverdrawTransparent
            ) && matches!(
                stage.name,
                "decals" | "ssao" | "shadow_taa" | "deferred_light"
            ) {
                ctx.report.note_skip("debug-режим: стадия не участвует");
                continue;
            }
            if matches!(
                snapshot.debug_view,
                DebugView::OverdrawOpaque | DebugView::OverdrawTransparent
            ) && stage.name == "gbuffer"
            {
                ctx.report.note_skip("debug-режим: стадия не участвует");
                continue;
            }
            // Диагностика (41c): GRAPHON_SG_SKIP=dof,bloom_down,... — пропуск стадий.
            if let Ok(skip) = std::env::var("GRAPHON_SG_SKIP") {
                if skip.split(',').any(|n| n.trim() == stage.name) {
                    ctx.report.note_skip("41c: стадия отключена вручную");
                    continue;
                }
            }
            let started = Instant::now();
            (stage.run)(&mut ctx);
            let stage_ms = started.elapsed().as_secs_f32() * 1000.0;
            ctx.report.end_stage(stage_ms);
            if self.frame_index < LOG_FIRST_FRAMES {
                log::info!(
                    "frame {}: stage {} — {:.3} ms",
                    self.frame_index,
                    stage.name,
                    stage_ms
                );
            }
        }

        // Отчёт кадра — в ячейку для UI-потока (RG-a): реентерабельный
        // мини-Renderer превью имеет hook = None и отчёт не перезаписывает.
        // Дальше ctx не используется — заимствования self (resources и
        // gpu_timer) мертвы, таймерный хвост кадра идёт напрямую.
        let mut report =
            std::mem::replace(&mut ctx.report, crate::render_graph::FrameReport::empty());

        // GPU-тайминги прошлого кадра → стадии отчёта (спаривание по
        // порядку записи); resolve текущего кадра в encoder (маппинг — на
        // следующем кадре).
        let last_pass_ms: &[f32] = self
            .gpu_timer
            .as_ref()
            .map(|t| t.last_pass_ms.as_slice())
            .unwrap_or(&[]);
        if gpu_active && !last_pass_ms.is_empty() {
            report.assign_gpu_ms(last_pass_ms);
        }
        if gpu_active {
            if let Some(timer) = self.gpu_timer.as_mut() {
                timer.finish_frame(encoder);
            }
        }
        if let Some(hook) = &self.report_hook {
            if let Ok(mut slot) = hook.lock() {
                *slot = Some(report);
            }
        }
    }

    /// Текущий номер кадра (для логов снаружи).
    pub fn frame_index(&self) -> u64 {
        self.frame_index
    }

    /// Теневой атлас (диагностика: дамп содержимого).
    pub fn shadow_atlas(&self) -> &wgpu::Texture {
        self.resources.shadow_atlas_texture()
    }

    /// Главная глубина (диагностика: CPU-реплей SSAO).
    pub fn main_depth(&self) -> &wgpu::Texture {
        &self.resources.rt.depth_tex
    }

    /// GBuffer1 (нормали, диагностика CPU-реплея).
    pub fn main_gbuffer1(&self) -> &wgpu::Texture {
        &self.resources.rt.gbuffer1_tex
    }
}

/// &[f32] → &[u8] (plain f32, без зависимостей).
fn frame_uniform_as_bytes(data: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// &[u32] → &[u8] (битмаски кластеров).
fn cluster_bytes(data: &[u32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// &[f32] → &[u8] (прокси сцены).
fn f32_bytes(data: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// Ключ ПОЛНОГО сброса накопителя SSRTGI.
///
/// Накопление статичное (¼-буфер, без репроекции — движение кадра держит
/// TAA): камера входит в ключ ВСЕГДА, любое её движение обнуляет историю,
/// в динамике остаётся прежнее поведение (свежий 1-spp за кадр). Дебаг-вью
/// gi_hits/gi_rays/gi_scene пишут в ¼-таргет визуализацию — смена режима
/// рвёт историю. Переключение GI-режима и сам тогл накопления — тоже.
/// Огни и солнце — без тогла (в отличие от pt_reset_lights): gi_trace
/// считает по ним proxy_direct_light, анимация огней сжирает накопление
/// (1 кадр истории) вместо шлейфа чужого радианса. Анимация объектов в
/// ключ не входит — как у path tracer'а.
fn gi_scene_key(snapshot: &RenderSnapshot) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    fn mix(h: &mut u64, v: u64) {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn mix3(h: &mut u64, v: Vec3) {
        for c in v.to_array() {
            mix(h, c.to_bits() as u64);
        }
    }
    mix(&mut h, snapshot.debug_view.mode() as u64);
    mix(&mut h, snapshot.scene_version);
    mix(&mut h, snapshot.gi_enabled as u64);
    mix(&mut h, snapshot.indirect_enabled as u64);
    mix(&mut h, snapshot.gi_accum_enabled as u64);
    // Объёмы проб (APV этап 2): перезапекание/загрузка ставят новые Arc —
    // указатели как идентичность (содержимое не хэшируем: ~МБ SH на кадр).
    for volume in &snapshot.probe_volumes {
        mix(&mut h, std::sync::Arc::as_ptr(volume) as u64);
    }
    mix(&mut h, snapshot.probe_gi as u64);
    if let Some(sun) = &snapshot.sun {
        mix3(&mut h, sun.dir_to_light);
        mix3(&mut h, sun.color);
        mix(&mut h, sun.intensity.to_bits() as u64);
    }
    for l in &snapshot.lights {
        mix3(&mut h, l.position);
        mix3(&mut h, l.color);
        mix(&mut h, l.radius.to_bits() as u64);
        if let Some(spot) = &l.spot {
            mix3(&mut h, spot.dir);
            mix(&mut h, spot.angle_deg.to_bits() as u64);
            mix(&mut h, spot.softness.to_bits() as u64);
        }
    }
    for col in snapshot.camera.view.to_cols_array() {
        mix(&mut h, col.to_bits() as u64);
    }
    for col in snapshot.camera.proj.to_cols_array() {
        mix(&mut h, col.to_bits() as u64);
    }
    h
}

/// Ключ ПОЛНОГО сброса накопителя webray.
///
/// Смена режима просмотра сбрасывает всегда (плюс первый кадр). Движение
/// камеры сбрасывает накопитель в двух случаях:
///   1) temporal выключен — история накапливается «на месте», без
///      репроекции, поэтому смена ракурса обязана её обесценивать;
///   2) режим `PathTrace` — там накапливается значение, зависящее от
///      камеры (радианс вдоль луча камеры). Усреднять его между разными
///      ракурсами физически неверно: это не денойз, а смаз (у Unigine так же:
///      динамические отражения рендерятся «missing TAA»).
/// В режиме `Indirect` (webray-непрямое) накапливается ИРРАДИАНС приёмника —
/// величина от ракурса не зависит, поэтому движение камеры историю не рвёт,
/// а temporal её репроецирует (структура Unigine: у эффекта свой фильтр).
/// Анимация объектов не входит в ключ ни в одном режиме: на уровне пикселя
/// это решает velocity (disocclusion сбрасывает конкретный пиксель).
fn pt_scene_key(snapshot: &RenderSnapshot, temporal: bool) -> u64 {
    // FNV-1a по режиму (и по матрице камеры, если temporal выключен).
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    fn mix(h: &mut u64, v: u64) {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn mix3(h: &mut u64, v: Vec3) {
        for c in v.to_array() {
            mix(h, c.to_bits() as u64);
        }
    }
    mix(&mut h, snapshot.debug_view.mode() as u64);
    // Мутация контента (редактор, этап 3): правка трансформа/материала
    // инстанса инвалидирует накопитель во всех режимах — старая история
    // описывает другую геометрию/радианс. База счётчика — серийник мира
    // (from_scene_in): загрузка другой сцены меняет ключ даже без правок
    // (аудит смены сцен №3 — раньше version 0 ≡ version 0).
    mix(&mut h, snapshot.scene_version);
    // Радиансные источники без scene_version: переключатели диагностики
    // остаточного изображения (см. поля pt_reset_* в snapshot.rs).
    if snapshot.pt_reset_gi_switch {
        mix(&mut h, snapshot.indirect_enabled as u64);
    }
    if snapshot.pt_reset_lights {
        // Солнце + точечные огни: позиция/цвет/интенсивность. Анимация огней
        // меняет ключ каждый кадр — накопление живёт 1 кадр (шум вместо шлейфа).
        mix(&mut h, snapshot.sun.is_some() as u64);
        if let Some(sun) = snapshot.sun {
            mix3(&mut h, sun.dir_to_light);
            mix3(&mut h, sun.color);
            mix(&mut h, sun.intensity.to_bits() as u64);
        }
        for l in &snapshot.lights {
            mix3(&mut h, l.position);
            mix3(&mut h, l.color);
            mix(&mut h, l.radius.to_bits() as u64);
            if let Some(spot) = &l.spot {
                mix3(&mut h, spot.dir);
                mix(&mut h, spot.angle_deg.to_bits() as u64);
                mix(&mut h, spot.softness.to_bits() as u64);
            }
        }
    }
    if !temporal || snapshot.pt_reset_camera || snapshot.debug_view == DebugView::PathTrace {
        for col in snapshot.camera.view.to_cols_array() {
            mix(&mut h, col.to_bits() as u64);
        }
    }
    h
}

#[cfg(test)]
mod pt_scene_tests {
    use crate::debug_view::DebugView;
    use crate::snapshot::{CameraSnapshot, InstanceSnapshot, MaterialSnapshot, RenderSnapshot};
    use glam::{Mat4, Vec3};

    fn snap_with_cube(model: Mat4) -> RenderSnapshot {
        snap_with(
            std::sync::Arc::new(crate::mesh::MeshLibrary::procedural()),
            crate::mesh::MeshId::CUBE,
            model,
        )
    }

    /// Тот же снапшот, но с произвольной библиотекой/мешем (тесты k-OBB).
    fn snap_with(
        meshes: std::sync::Arc<crate::mesh::MeshLibrary>,
        mesh: crate::mesh::MeshId,
        model: Mat4,
    ) -> RenderSnapshot {
        let material = MaterialSnapshot {
            albedo: Vec3::ONE,
            roughness: 1.0,
            metalness: 0.0,
            emissive_intensity: 0.0,
            checker: false,
            ..Default::default()
        };
        RenderSnapshot {
            reset_history: false,
            time_s: 0.0,
            compute_graphs: Vec::new(),
            sky_graph: None,
            fn_graphs: Vec::new(),
            free_light: None,
            free_compute: Vec::new(),
            custom_params: Default::default(),
            meshes,
            textures: std::sync::Arc::new(crate::textures::TextureLibrary::with_white_layer()),
            textures_data: std::sync::Arc::new(crate::textures::TextureLibrary::with_white_layer()),
            camera: CameraSnapshot {
                position: Vec3::ZERO,
                view: Mat4::IDENTITY,
                inv_view: Mat4::IDENTITY,
                proj: Mat4::IDENTITY,
                view_proj: Mat4::IDENTITY,
                inv_view_proj: Mat4::IDENTITY,
                near: 0.1,
                far: 100.0,
            },
            instances: vec![InstanceSnapshot {
                mesh,
                model,
                prev_model: model,
                material,
                transparent: false,
                cast_shadows: true,
                skin_base: 0,
                section: 0,
                sectioned: false,
                object_id: 0,
                lod_override: None,
                morph_weights: Vec::new(),
            }],
            skin_palette: vec![],
            particles: Default::default(),
            particles_enabled: true,
            decals: vec![],
            sun: None,
            ambient_sky: Vec3::ZERO,
            ambient_ground: Vec3::ZERO,
            lights: vec![],
            debug_view: DebugView::Final,
            shadow_debug: false,
            shadow_debug_level: 0.0,
            shadows_enabled: true,
            lod_enabled: true,
            lod_bias: 0.0,
            taa_enabled: true,
            fog_enabled: false,
            ssr_enabled: true,
            cas_enabled: true,
            shadow_taa_enabled: true,
            shadow_cascades: crate::snapshot::DEFAULT_SHADOW_CASCADES,
            shadow_max_distance: crate::snapshot::DEFAULT_SHADOW_MAX_DISTANCE,
            shadow_blur_enabled: false,
            shadow_blur_radius: 2.0,
            ssao: crate::snapshot::SsaoSettings::default(),
            occlusion: crate::snapshot::OcclusionSettings::default(),
            occlusion_flags: None,
            gi_enabled: true,
            probe_volumes: Vec::new(),
            probe_gi: false,
            indirect_enabled: true,
            glass_enabled: true,
            pt_temporal_enabled: true,
            pt_denoise_enabled: true,
            pt_accum_enabled: true,
            gi_accum_enabled: true,
            pt_reset_gi_switch: false,
            pt_reset_lights: false,
            pt_reset_camera: false,
            taa_history_alpha: crate::stage::TAA_HISTORY_ALPHA,
            pt_temporal_max_frames: crate::stage::PT_TEMPORAL_MAX_FRAMES,
            pt_outlier_sigmas: crate::stage::PT_TEMPORAL_OUTLIER_K,
            sky_env: None,
            sg_envs: Vec::new(),
            sky_env_intensity: 1.0,
            scene_version: 0,
            scene_serial: 0,
            selected: Vec::new(),
            editor_grid: None,
            surface_flash: None,
            exposure: 1.0,
            post: Default::default(),
            fog_volumes: Vec::new(),
            fog: crate::snapshot::FogSettingsSnapshot::default(),
            fog_noise: None,
            fog_heightmap: None,
            surface_graphs: Vec::new(),
            post_graphs: Vec::new(),
        }
    }

    /// Ключ полного сброса temporal-накопителя webray: движение камеры его
    /// НЕ меняет (иначе история обнулялась бы в 1 spp шум при каждом повороте),
    /// а смена режима просмотра — меняет.
    #[test]
    fn pt_scene_key_ignores_camera_motion() {
        use crate::debug_view::DebugView;
        let mut a = snap_with_cube(Mat4::IDENTITY);
        a.camera.view = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        let mut b = snap_with_cube(Mat4::IDENTITY);
        b.camera.view = Mat4::from_translation(Vec3::new(-4.0, 0.5, 9.0));
        assert_eq!(
            super::pt_scene_key(&a, true),
            super::pt_scene_key(&b, true),
            "с temporal движение камеры не должно сбрасывать историю"
        );
        // Без temporal — прежнее поведение: смена ракурса обесценивает историю.
        assert_ne!(
            super::pt_scene_key(&a, false),
            super::pt_scene_key(&b, false),
            "без temporal смена ракурса обязана сбрасывать накопитель"
        );

        let mut c = snap_with_cube(Mat4::IDENTITY);
        c.debug_view = DebugView::PathTrace;
        assert_ne!(
            super::pt_scene_key(&a, true),
            super::pt_scene_key(&c, true),
            "смена режима обязана сбросить накопитель"
        );

        // PathTrace усредняет зависящее от камеры значение (радианс луча):
        // движение камеры там сбрасывает накопитель даже с temporal.
        let mut d = snap_with_cube(Mat4::IDENTITY);
        d.debug_view = DebugView::PathTrace;
        d.camera.view = Mat4::from_translation(Vec3::new(3.0, 1.0, -2.0));
        assert_ne!(
            super::pt_scene_key(&c, true),
            super::pt_scene_key(&d, true),
            "в режиме PathTrace смена ракурса обязана сбрасывать"
        );

        // Indirect (иррадианс приёмника) — не сбрасывает: ракурс не важен.
        let mut e = snap_with_cube(Mat4::IDENTITY);
        e.debug_view = DebugView::Indirect;
        let mut f = snap_with_cube(Mat4::IDENTITY);
        f.debug_view = DebugView::Indirect;
        f.camera.view = Mat4::from_translation(Vec3::new(-2.0, 0.0, 5.0));
        assert_eq!(
            super::pt_scene_key(&e, true),
            super::pt_scene_key(&f, true),
            "в режиме Indirect ракурс историю не рвёт"
        );
    }

    /// Переключатели инвалидации радианса (pt_reset_*): смена GI, движение
    /// света и камеры меняют ключ только при включённом флаге.
    #[test]
    fn pt_scene_key_radiance_reset_switches() {
        use crate::snapshot::{DirectionalSnapshot, LightSnapshot};
        // Смена GI: флаг выкл (текущее поведение) — ключ тот же, остаточное
        // изображение тает через EMA; флаг вкл (дефолт редактора) — сброс.
        let mut a = snap_with_cube(Mat4::IDENTITY);
        let mut b = snap_with_cube(Mat4::IDENTITY);
        b.indirect_enabled = false;
        assert_eq!(
            super::pt_scene_key(&a, true),
            super::pt_scene_key(&b, true),
            "без флага смена GI ключ не меняет (прежнее поведение)"
        );
        a.pt_reset_gi_switch = true;
        b.pt_reset_gi_switch = true;
        assert_ne!(
            super::pt_scene_key(&a, true),
            super::pt_scene_key(&b, true),
            "с флагом смена GI обязана сбрасывать накопитель"
        );

        // Движение света: флаг выкл — ключ (и сходимость) не трогается.
        let sun = DirectionalSnapshot {
            dir_to_light: Vec3::new(0.4, 0.8, 0.3).normalize(),
            color: Vec3::ONE,
            intensity: super::PREVIEW_SUN_INTENSITY,
            sun_size: super::PREVIEW_SUN_SIZE,
        };
        let mut c = snap_with_cube(Mat4::IDENTITY);
        c.sun = Some(sun);
        let mut d = snap_with_cube(Mat4::IDENTITY);
        d.sun = Some(DirectionalSnapshot {
            dir_to_light: Vec3::new(-0.5, 0.7, 0.4).normalize(),
            ..sun
        });
        assert_eq!(
            super::pt_scene_key(&c, true),
            super::pt_scene_key(&d, true),
            "без флага движение солнца ключ не меняет"
        );
        c.pt_reset_lights = true;
        d.pt_reset_lights = true;
        assert_ne!(
            super::pt_scene_key(&c, true),
            super::pt_scene_key(&d, true),
            "с флагом движение солнца обязано сбрасывать"
        );
        // Точечный огонь — тоже свет.
        let mut e = snap_with_cube(Mat4::IDENTITY);
        e.lights = vec![LightSnapshot {
            position: Vec3::ONE,
            color: Vec3::splat(2.0),
            radius: 0.3,
            spot: None,
            cast_shadows: true,
        }];
        let mut f = snap_with_cube(Mat4::IDENTITY);
        f.lights = vec![LightSnapshot {
            position: Vec3::new(2.0, 1.0, 3.0),
            ..e.lights[0].clone()
        }];
        e.pt_reset_lights = true;
        f.pt_reset_lights = true;
        assert_ne!(
            super::pt_scene_key(&e, true),
            super::pt_scene_key(&f, true),
            "с флагом движение точечного огня обязано сбрасывать"
        );

        // Движение камеры в Final: флаг вкл делает поведение как в PathTrace.
        let mut g = snap_with_cube(Mat4::IDENTITY);
        let mut h = snap_with_cube(Mat4::IDENTITY);
        h.camera.view = Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0));
        assert_eq!(
            super::pt_scene_key(&g, true),
            super::pt_scene_key(&h, true),
            "без флага камера в Final ключ не меняет"
        );
        g.pt_reset_camera = true;
        h.pt_reset_camera = true;
        assert_ne!(
            super::pt_scene_key(&g, true),
            super::pt_scene_key(&h, true),
            "с флагом движение камеры обязано сбрасывать"
        );
    }

    /// Мутация контента (этап 3, scene_version) инвалидирует ключ сброса
    /// во всех режимах: старая история описывает другую сцену.
    #[test]
    fn scene_version_busts_reset_key() {
        let a = snap_with_cube(Mat4::IDENTITY);
        let mut b = snap_with_cube(Mat4::IDENTITY);
        b.scene_version = 7;
        assert_ne!(
            super::pt_scene_key(&a, true),
            super::pt_scene_key(&b, true),
            "temporal: правка сцены обязана сбросить накопитель"
        );
        assert_ne!(
            super::pt_scene_key(&a, false),
            super::pt_scene_key(&b, false),
            "без temporal: правка сцены обязана сбросить накопитель"
        );
    }

    /// Ключ накопителя SSRTGI: камера входит ВСЕГДА (накопление статичное,
    /// без репроекции), свет/сцена/режимы — тоже; только полностью
    /// одинаковые снапшоты дают один ключ.
    #[test]
    fn gi_scene_key_resets_on_camera_and_scene_changes() {
        use crate::debug_view::DebugView;
        use crate::snapshot::{DirectionalSnapshot, LightSnapshot};

        let a = snap_with_cube(Mat4::IDENTITY);
        let mut b = snap_with_cube(Mat4::IDENTITY);
        b.camera.view = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0));
        assert_ne!(
            super::gi_scene_key(&a),
            super::gi_scene_key(&b),
            "движение камеры обязано сбрасывать накопитель SSRTGI"
        );

        let mut c = snap_with_cube(Mat4::IDENTITY);
        c.debug_view = DebugView::GiHits;
        assert_ne!(
            super::gi_scene_key(&a),
            super::gi_scene_key(&c),
            "смена дебаг-вью обязана сбрасывать (viz пишется в ¼-таргет)"
        );

        let mut d = snap_with_cube(Mat4::IDENTITY);
        d.gi_enabled = false;
        assert_ne!(
            super::gi_scene_key(&a),
            super::gi_scene_key(&d),
            "переключение GI-режима обязано сбрасывать"
        );

        let mut e = snap_with_cube(Mat4::IDENTITY);
        e.gi_accum_enabled = false;
        assert_ne!(
            super::gi_scene_key(&a),
            super::gi_scene_key(&e),
            "тогл накопления обязан менять ключ (включение — с чистой историей)"
        );

        let mut f = snap_with_cube(Mat4::IDENTITY);
        f.lights = vec![LightSnapshot {
            position: Vec3::ONE,
            color: Vec3::splat(2.0),
            radius: 0.3,
            spot: None,
            cast_shadows: true,
        }];
        let mut g = snap_with_cube(Mat4::IDENTITY);
        g.lights = vec![LightSnapshot {
            position: Vec3::new(2.0, 1.0, 3.0),
            ..f.lights[0].clone()
        }];
        assert_ne!(
            super::gi_scene_key(&f),
            super::gi_scene_key(&g),
            "движение огня обязано сбрасывать (proxy_direct_light)"
        );

        let sun = DirectionalSnapshot {
            dir_to_light: Vec3::new(0.4, 0.8, 0.3).normalize(),
            color: Vec3::ONE,
            intensity: super::PREVIEW_SUN_INTENSITY,
            sun_size: super::PREVIEW_SUN_SIZE,
        };
        let mut h = snap_with_cube(Mat4::IDENTITY);
        h.sun = Some(sun);
        let mut i = snap_with_cube(Mat4::IDENTITY);
        i.sun = Some(DirectionalSnapshot {
            dir_to_light: Vec3::new(-0.5, 0.7, 0.4).normalize(),
            ..sun
        });
        assert_ne!(
            super::gi_scene_key(&h),
            super::gi_scene_key(&i),
            "движение солнца обязано сбрасывать"
        );

        // Тот же снапшот — тот же ключ (иначе накопление не сходилось бы).
        let j = snap_with_cube(Mat4::IDENTITY);
        let k = snap_with_cube(Mat4::IDENTITY);
        assert_eq!(super::gi_scene_key(&j), super::gi_scene_key(&k));
    }

    /// Кластеры света (38b): индексированные списки — счётчик + индексы
    /// огней; огонь за far-планом не попадает ни в один кластер;
    /// переполнение капится ёмкостью списка.
    #[test]
    fn light_clusters_build_indexed_lists() {
        use crate::resources::{CLUSTER_LIST_CAP, CLUSTER_STRIDE};
        use crate::snapshot::LightSnapshot;
        let mut snap = snap_with_cube(Mat4::IDENTITY);
        let proj = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            100.0,
        );
        snap.camera.proj = proj;
        snap.camera.view_proj = proj;
        let light = |p: Vec3, r: f32| LightSnapshot {
            position: p,
            color: Vec3::ONE,
            radius: r,
            spot: None,
            cast_shadows: true,
        };
        // Два огня у центра экрана с близкой глубиной + один за far-планом.
        snap.lights = vec![
            light(Vec3::new(0.0, 0.0, -10.0), 1.0),
            light(Vec3::new(0.0, 0.0, -10.5), 1.0),
            light(Vec3::new(0.0, 0.0, -200.0), 1.0),
        ];
        let clusters = super::build_light_clusters(&snap, 16.0 / 9.0, (30f32).to_radians().tan());
        let cell = |clusters: &[u32], s: u32, x: u32, y: u32| -> (u32, Vec<u32>) {
            let base = ((s * 16 + y) * 16 + x) as usize * CLUSTER_STRIDE as usize;
            let count = clusters[base];
            (
                count,
                clusters[base + 1..base + 1 + count as usize].to_vec(),
            )
        };
        // Слайс огня: nd = (10 − 0.1)/(100 − 0.1) ≈ 0.099 → слайсы 1..2.
        let (count, list) = cell(&clusters, 1, 8, 8);
        assert_eq!(count, 2, "оба огня в центральном кластере: {list:?}");
        assert!(
            list.contains(&0) && list.contains(&1),
            "индексы обоих огней: {list:?}"
        );
        // Огонь за far-планом (индекс 2) не встречается ни в одном списке.
        for c in 0..(16 * 16 * 16) as usize {
            let base = c * CLUSTER_STRIDE as usize;
            let n = clusters[base] as usize;
            for k in 0..n {
                assert!(
                    clusters[base + 1 + k] < 2,
                    "огонь за far-планом попал в кластер {c}"
                );
            }
        }
        // Огонь за спиной камеры: центр в +z, но сфера достаёт в кадр —
        // обязан остаться в кластерах (ранний выход по w≤0 центра гасил
        // его целиком); короткодействующий сосед за спиной не долетает.
        snap.lights = vec![
            light(Vec3::new(0.0, 0.0, 5.0), 6.0),
            light(Vec3::new(0.0, 0.0, 5.0), 2.0),
        ];
        let clusters = super::build_light_clusters(&snap, 16.0 / 9.0, (30f32).to_radians().tan());
        let (count, list) = cell(&clusters, 0, 8, 8);
        assert_eq!(count, 1, "огонь за спиной досвечивает в кадр: {list:?}");
        assert_eq!(list[0], 0, "остался только дальнобойный (индекс 0): {list:?}");
        // Переполнение: 17 огней в одной точке — счётчик капится 16,
        // раскладка не ломается (все записи в границах stride).
        snap.lights = (0..17)
            .map(|i| light(Vec3::new(0.0, 0.0, -10.0 - i as f32 * 0.001), 0.1))
            .collect();
        let clusters = super::build_light_clusters(&snap, 16.0 / 9.0, (30f32).to_radians().tan());
        let (count, list) = cell(&clusters, 1, 8, 8);
        assert_eq!(
            count, CLUSTER_LIST_CAP,
            "переполнение капится ёмкостью: {list:?}"
        );
    }

    /// Поле pt_temporal в uniform: temporal вкл → кап истории и пороги из
    /// констант Unigine; выкл → нули (x <= 0 выключает накопитель в шейдере).
    #[test]
    fn frame_uniform_pt_temporal_reflects_flag() {
        let snap = snap_with_cube(Mat4::IDENTITY);
        let csm = crate::csm::fit_cascades(
            snap.camera.inv_view_proj,
            Vec3::Y,
            snap.camera.near,
            snap.camera.far,
            2.0,
            crate::draw_list::SHADOW_CASCADES,
        );
        let base = |pt_temporal: bool, pt_denoise: bool| {
            super::build_frame_uniform(
                &snap,
                &csm,
                0,
                1.0,
                &snap.camera.view_proj,
                &snap.camera.inv_view_proj,
                &snap.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                pt_temporal,
                pt_denoise,
                false,
            )
        };
        // pt_temporal — последний vec4 (после shadows): 196..200 флоаты;
        // shadows.w = 199 — флаг денойза.
        let idx = 4 * 16 + 9 * 4 + 4 * 16 + 16 + 4 + 4 + 4 + 4;
        let shadows_w = idx - 1;
        let on = base(true, true);
        let off = base(false, false);
        let temporal_no_denoise = base(true, false);
        assert_eq!(on[idx], super::PT_TEMPORAL_MAX_FRAMES);
        assert_eq!(on[idx + 1], super::PT_TEMPORAL_DEPTH_THRESHOLD);
        assert_eq!(on[idx + 2], super::PT_TEMPORAL_VELOCITY_PX);
        assert_eq!(on[idx + 3], super::PT_TEMPORAL_OUTLIER_K);
        assert_eq!(on[shadows_w], 1.0, "денойз вкл → флаг в shadows.w");
        // Детектор активен ТОЛЬКО с денойзом (измерение фазы 5g).
        assert_eq!(
            temporal_no_denoise[idx + 3],
            0.0,
            "temporal без денойза → σ-детектор выключен"
        );
        assert_eq!(temporal_no_denoise[shadows_w], 0.0);
        assert_eq!(off[idx], 0.0, "temporal выкл → кап истории 0");
        assert_eq!(off[idx + 3], 0.0, "temporal выкл → σ-тест выключен");
        assert_eq!(off[idx + 1], 0.0);
    }

    /// gi_accum — последний vec4 uniform (после sky): x = вкл (SSRTGI
    /// активен И тогл накопления), y = сброс; не зависит от webray-флагов.
    #[test]
    fn frame_uniform_gi_accum_reflects_flags() {
        let snap = snap_with_cube(Mat4::IDENTITY);
        let csm = crate::csm::fit_cascades(
            snap.camera.inv_view_proj,
            Vec3::Y,
            snap.camera.near,
            snap.camera.far,
            2.0,
            crate::draw_list::SHADOW_CASCADES,
        );
        let base = |gi_enabled: bool, accum: bool, reset: bool| {
            let mut s = snap_with_cube(Mat4::IDENTITY);
            s.gi_enabled = gi_enabled;
            s.gi_accum_enabled = accum;
            super::build_frame_uniform(
                &s,
                &csm,
                0,
                1.0,
                &s.camera.view_proj,
                &s.camera.inv_view_proj,
                &s.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                false,
                false,
                reset,
            )
        };
        // Смещение gi_accum: pt_temporal (196) + sky (200) → 204.
        let idx = 4 * 16 + 9 * 4 + 4 * 16 + 16 + 4 + 4 + 4 + 4 + 4 + 4;
        let on = base(true, true, false);
        assert_eq!(on[idx], 1.0, "SSRTGI + тогл → накопление включено");
        assert_eq!(on[idx + 1], 0.0, "ключ стабилен → без сброса");
        let reset = base(true, true, true);
        assert_eq!(reset[idx + 1], 1.0, "смена ключа → флаг сброса");
        let no_ssrtgi = base(false, true, false);
        assert_eq!(
            no_ssrtgi[idx], 0.0,
            "webray-режим (gi_enabled=false) → накопление выключено"
        );
        let toggled_off = base(true, false, false);
        assert_eq!(
            toggled_off[idx], 0.0,
            "тогл выключен → накопление выключено"
        );
    }

    /// gtao — последний vec4 uniform (после shadow_params): настройки SSAO
    /// узла «Мир» доходят до шейдера как есть (дефолт = прежние константы
    /// gtao.wgsl: 0.5 м / сила 4 / степень 2.2).
    #[test]
    fn frame_uniform_gtao_reflects_settings() {
        let mut snap = snap_with_cube(Mat4::IDENTITY);
        let csm = crate::csm::fit_cascades(
            snap.camera.inv_view_proj,
            Vec3::Y,
            snap.camera.near,
            snap.camera.far,
            2.0,
            crate::draw_list::SHADOW_CASCADES,
        );
        let uniform_of = |s: &mut crate::snapshot::RenderSnapshot| {
            super::build_frame_uniform(
                s,
                &csm,
                0,
                1.0,
                &s.camera.view_proj,
                &s.camera.inv_view_proj,
                &s.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                false,
                false,
                false,
            )
        };
        // Смещение gtao: gi_accum (204) + shadow_params (208) → 212.
        let idx = 4 * 16 + 9 * 4 + 4 * 16 + 16 + 4 + 4 + 4 + 4 + 4 + 4 + 4 + 4;
        let on = uniform_of(&mut snap);
        assert_eq!((on[idx], on[idx + 1], on[idx + 2], on[idx + 3]), (1.0, 0.5, 4.0, 2.2));
        snap.ssao = crate::snapshot::SsaoSettings {
            enabled: false,
            radius: 1.5,
            intensity: 2.0,
            power: 1.0,
        };
        let off = uniform_of(&mut snap);
        assert_eq!(
            (off[idx], off[idx + 1], off[idx + 2], off[idx + 3]),
            (0.0, 1.5, 2.0, 1.0)
        );
    }

    /// params.y собранного Frame-uniform равен `DebugView::mode()` — это
    /// контракт с ветками composite/gi/pathtrace (номер приходит ТОЛЬКО из
    /// debug_view.rs; раньше дублировался таблицей в stage.rs).
    #[test]
    fn frame_uniform_params_y_is_debug_mode() {
        use crate::debug_view::DebugView;
        // Смещение params: 4 mat4 (64 f32) + camera_pos (4) → params at 68,
        // params.y = 69-й флоат.
        let params_y = 4 * 16 + 4 + 1;
        for view in DebugView::ALL {
            let mut snap = snap_with_cube(Mat4::IDENTITY);
            snap.debug_view = view;
            let csm = crate::csm::fit_cascades(
                snap.camera.inv_view_proj,
                Vec3::Y,
                snap.camera.near,
                snap.camera.far,
                2.0,
                crate::draw_list::SHADOW_CASCADES,
            );
            let u = super::build_frame_uniform(
                &snap,
                &csm,
                0,
                1.0,
                &snap.camera.view_proj,
                &snap.camera.inv_view_proj,
                &snap.camera.view_proj,
                1.0,
                (64, 64),
                (64, 64),
                true,
                false,
                0,
                false,
                true,
                true,
                false,
            );
            assert_eq!(
                u[params_y] as u32,
                view.mode(),
                "{}: params.y ≠ mode",
                view.as_str()
            );
        }
    }

    /// AABB куба в BVH обязан содержать реальный куб в мире: центр (0,0.8,0),

    /// полуразмер 0.8. Луч сверху вниз в куб не должен промахиваться по узлу.
    #[test]
    fn cube_proxy_aabb_contains_actual_cube() {
        let model =
            Mat4::from_translation(Vec3::new(0.0, 0.8, 0.0)) * Mat4::from_scale(Vec3::splat(1.6));
        let scene = super::build_gi_scene(&snap_with_cube(model));
        // Заголовок: ns=0, nb=1 (бокс), nodes≥1, mat_base.
        let mat_base = scene[3] as usize;
        assert_eq!(scene[1], 1.0, "nb = 1 бокс");
        // Первый узел — корень (лист): v0 = [min, -1], v1 = [max, count].
        // scene — плоский f32; слот k = f32 [k*4 .. k*4+4).
        let node_base = 1 + 0 + 4;
        let s0 = node_base * 4;
        let s1 = (node_base + 1) * 4;
        let min = [scene[s0], scene[s0 + 1], scene[s0 + 2]];
        let max = [scene[s1], scene[s1 + 1], scene[s1 + 2]];
        // Куб: x,z ∈ [−0.8, 0.8], y ∈ [0, 1.6] — AABB обязан совпасть.
        let expect_min = [-0.8, 0.0, -0.8];
        let expect_max = [0.8, 1.6, 0.8];
        for a in 0..3 {
            assert!(
                (min[a] - expect_min[a]).abs() < 1e-4,
                "axis {a}: min {} ≠ {}",
                min[a],
                expect_min[a]
            );
            assert!(
                (max[a] - expect_max[a]).abs() < 1e-4,
                "axis {a}: max {} ≠ {}",
                max[a],
                expect_max[a]
            );
        }
        // Раскладка точна: 1 слот заголовка + 0 сфер + 4 слота бокса +
        // 1 лист (4 слота) = mat_base 9; материалы — 1 тройка = 12 f32 в хвосте.
        assert_eq!(mat_base, 9, "база материалов в vec4-слотах");
        assert_eq!(
            scene.len(),
            mat_base * 4 + 12,
            "3 мат. vec4 = 12 f32 в хвосте"
        );
    }

    /// k-OBB: файловый меш с TriBvh (здесь — сфера 16×16, 512 треуг. → k=3
    /// по K_TRIS_PER_BOX) разворачивается в 3 бокса; заголовок считает все,
    /// материальная тройка идёт на КАЖДУЮ коробку, повторный прогон идентичен.
    /// Процедурная сфера отдельно (MeshId::SPHERE уходит в сферный проход),
    /// поэтому меш пушится под своим id.
    #[test]
    fn k_obb_proxy_scene_layout() {
        let cpu = crate::mesh::sphere(16, 16);
        let tri_count = cpu.indices.len() / 3;
        assert_eq!(tri_count, 512, "предусловие теста: 512 треугольников");
        let bvh = crate::tri_bvh::TriBvh::build(&cpu);
        let mut lib = crate::mesh::MeshLibrary::procedural();
        let id = lib.push("kobb".into(), cpu.clone());
        lib.replace_full(id, cpu, None, None, Some(bvh), Vec::new(), Vec::new(), Vec::new());
        assert_eq!(
            lib.asset(id).obb_k.len(),
            3,
            "k = tri_count/K_TRIS_PER_BOX + 1 = 3 коробки"
        );

        let model = Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0));
        let scene = super::build_gi_scene(&snap_with(std::sync::Arc::new(lib), id, model));
        let mat_base = scene[3] as usize;
        assert_eq!(scene[0], 0.0, "ns = 0 сфер");
        assert_eq!(scene[1], 3.0, "nb = 3 бокса (k-OBB)");
        // Хвост — материалы: 3 vec4 на каждый бокс, порядок = порядок боксов.
        assert_eq!(
            scene.len(),
            mat_base * 4 + 3 * 12,
            "материалы = nb × 3 vec4 = 36 f32"
        );
        // Детерминизм: повторный прогон побайтово тот же буфер.
        let lib2 = {
            let cpu = crate::mesh::sphere(16, 16);
            let bvh = crate::tri_bvh::TriBvh::build(&cpu);
            let mut lib = crate::mesh::MeshLibrary::procedural();
            let id = lib.push("kobb".into(), cpu.clone());
            lib.replace_full(id, cpu, None, None, Some(bvh), Vec::new(), Vec::new(), Vec::new());
            (lib, id)
        };
        let scene2 = super::build_gi_scene(&snap_with(
            std::sync::Arc::new(lib2.0),
            lib2.1,
            model,
        ));
        assert_eq!(scene, scene2, "детерминизм прокси-сцены");
    }
}

#[cfg(test)]
mod tests_41c {
    use super::*;

    /// 42a: блоки кастомных параметров — built-in (object_id, surface_index,
    /// instance, material_slot) + упакованные по типу слова дефолты, хвост
    /// блока — паддинг; порядок блоков = порядок инстансов.
    #[test]
    fn surface_param_blocks_pack_layout_words() {
        use crate::shader_graph::{SgCustomKind, SgCustomParam, SgCustomParams};
        let frame = crate::snapshot::SgCustomParamsFrame {
            layout: SgCustomParams {
                surface: vec![
                    SgCustomParam {
                        name: "wipe".into(),
                        kind: SgCustomKind::F32,
                    },
                    SgCustomParam {
                        name: "count".into(),
                        kind: SgCustomKind::I32,
                    },
                ],
                material: vec![SgCustomParam {
                    name: "mat_g".into(),
                    kind: SgCustomKind::F32,
                }],
            },
            surface_defaults: vec![0.75, -3.0],
            material_defaults: vec![0.6],
            // 42c: оверрайд wipe первого снапшота; count — дефолт.
            surface_values: vec![0.9f32.to_bits()],
            // 42d: оверрайд mat_g первого снапшота; второй — дефолт.
            material_values: vec![0.95f32.to_bits()],
        };
        let plain = || InstanceSnapshot {
            mesh: crate::mesh::MeshId::CUBE,
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            material: crate::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: 0,
            sectioned: false,
            object_id: 0,
            lod_override: None,
            morph_weights: Vec::new(),
        };
        let mut second = plain();
        second.section = 2;
        let instances = vec![second, plain()];
        let words = build_custom_param_blocks(&instances, &frame, 2, true);
        // Блок: 4 built-in + 2 параметра → 6 слов → 2 строки vec4 → 8 слов.
        assert_eq!(words.len(), 16);
        assert_eq!(
            &words[0..8],
            &[
                0,                       // object_id (придёт с per-surface, 42c)
                2,                       // surface_index = section
                0,                       // instance = obj
                2,                       // material_slot = section
                0.9f32.to_bits(),        // 42c: оверрайд из surface_values
                (-3.0f32 as i32) as u32, // i32 — усечение (дефолт)
                0,
                0, // паддинг до кратности 16 Б
            ]
        );
        assert_eq!(
            &words[8..12],
            &[0, 0, 1, 0],
            "второй блок: section 0, obj 1"
        );
        assert_eq!(
            words[12],
            0.75f32.to_bits(),
            "второй инстанс без оверрайда — дефолт"
        );
        // Материальный набор (42b): те же built-in, слова — из material;
        // 42d: первый инстанс — оверрайд из material_values, второй — дефолт.
        let mat = build_custom_param_blocks(&instances, &frame, 2, false);
        assert_eq!(mat.len(), 16, "5 слов → 2 строки vec4 → 8 слов на блок");
        assert_eq!(
            &mat[0..6],
            &[
                0,
                2,
                0,
                2,
                0.95f32.to_bits(), // 42d: оверрайд из material_values
                0,                 // паддинг
            ]
        );
        assert_eq!(
            mat[8 + 4],
            0.6f32.to_bits(),
            "второй инстанс без значения — материальный дефолт"
        );
        // Нет инстансов — нет записи в буфер (быстрый путь).
        assert!(build_custom_param_blocks(&instances, &frame, 0, true).is_empty());
        assert!(build_custom_param_blocks(&instances, &frame, 0, false).is_empty());
    }

    /// Секции (41c): params2.z — «рисуется из CPU-бакетов» — взводится и
    /// шейдер-графом, и секционностью; раскладка записи не изменилась.
    #[test]
    fn sectioned_instance_flags_custom_draw_path() {
        let library = MeshLibrary::procedural();
        let material = crate::snapshot::MaterialSnapshot::default();
        let inst = |shader, sectioned| crate::snapshot::InstanceSnapshot {
            mesh: crate::mesh::MeshId::CUBE,
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            material: crate::snapshot::MaterialSnapshot { shader, ..material },
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: 0,
            sectioned,
            object_id: 0,
            lod_override: None,
            morph_weights: Vec::new(),
        };
        let read_params2_z = |r: &[f32]| r[48 + 4 + 4 + 2]; // 3×mat4 + albedo + params → z
        let build =
            |i: crate::snapshot::InstanceSnapshot| build_instance_record(&i, &library, 0, false, false);
        assert_eq!(read_params2_z(&build(inst(0, false))), 0.0);
        assert_eq!(read_params2_z(&build(inst(7, false))), 1.0);
        assert_eq!(read_params2_z(&build(inst(0, true))), 1.0);
    }

    /// Сила просвета: params2.x = «Пропускание» × «Сила просвета» (маска
    /// SSS); webray-стекло не задето — снапшот transmission не меняется.
    #[test]
    fn sss_gain_folds_into_translucency_mask() {
        let library = MeshLibrary::procedural();
        let base = crate::snapshot::MaterialSnapshot::default();
        let inst = |transmission, sss_gain| crate::snapshot::InstanceSnapshot {
            mesh: crate::mesh::MeshId::CUBE,
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            material: crate::snapshot::MaterialSnapshot {
                transmission,
                sss_gain,
                ..base
            },
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: 0,
            sectioned: false,
            object_id: 0,
            lod_override: None,
            morph_weights: Vec::new(),
        };
        let read_params2_x = |r: &[f32]| r[48 + 4 + 4]; // 3×mat4 + albedo + params → x
        let build =
            |i: crate::snapshot::InstanceSnapshot| build_instance_record(&i, &library, 0, false, false);
        // Дефолт силы 1.0 — маска равна «Пропусканию» (прежний вид).
        assert_eq!(read_params2_x(&build(inst(0.4, 1.0))), 0.4);
        assert_eq!(read_params2_x(&build(inst(0.4, 0.5))), 0.2);
        assert_eq!(read_params2_x(&build(inst(0.0, 1.0))), 0.0);
    }

    /// 49c: выбор уровня по экранному радиусу — пороги, гистерезис, bias,
    /// одноуровневые ассеты; prev сверх числа уровней игнорируется.
    #[test]
    fn lod_selection_thresholds_and_hysteresis() {
        // count = 4: пороги 0.35 / 0.15 / 0.06.
        assert_eq!(select_lod_level(1.0, 4, 0.0, 0), 0);
        assert_eq!(select_lod_level(0.4, 4, 0.0, 0), 0);
        assert_eq!(select_lod_level(0.3, 4, 0.0, 0), 1);
        assert_eq!(select_lod_level(0.1, 4, 0.0, 0), 2);
        assert_eq!(select_lod_level(0.05, 4, 0.0, 0), 3);
        // Гистерезис: возврат наверх только за порогом ×1.15 (0.15 → 0.1725).
        assert_eq!(select_lod_level(0.16, 4, 0.0, 2), 2);
        assert_eq!(select_lod_level(0.18, 4, 0.0, 2), 1);
        // Одноуровневый ассет — всегда 0; bias +1 — детальнее (порог 0.175).
        assert_eq!(select_lod_level(0.1, 1, 0.0, 0), 0);
        assert_eq!(select_lod_level(0.3, 4, 1.0, 0), 0);
        assert_eq!(select_lod_level(0.17, 4, 1.0, 0), 1);
        // prev сверх числа уровней (ассет подменён) — не мешает выбору.
        assert_eq!(select_lod_level(0.01, 2, 0.0, 5), 1);
    }

    /// Ключ значений PBR-материала (41c): одинаковые материалы — один ключ
    /// (бакет сливается), отличие в любом поле — разные.
    #[test]
    fn pbr_bucket_key_groups_identical_materials() {
        let mut a = crate::snapshot::MaterialSnapshot::default();
        let b = a;
        assert_eq!(pbr_bucket_key(&a), pbr_bucket_key(&b));
        a.albedo.x += 0.1;
        assert_ne!(pbr_bucket_key(&a), pbr_bucket_key(&b));
        let mut c = b;
        c.texture = 3;
        assert_ne!(pbr_bucket_key(&c), pbr_bucket_key(&b));
    }
}
