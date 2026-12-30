//! `depth_prepass`, `gbuffer` — заполнение GBuffer.
//!
//! Раскладка — docs/RENDER_PIPELINE.md §5 (константы ниже). Ход основного
//! пасса (фаза 1): отсортированный список `Opaque`; декали — фаза 2.

use wgpu::TextureFormat;

use crate::resources::{self, CullRegion};
use crate::stage::FrameContext;

/// LightBuffer — MRT0, сюда же аддитивно копится свет.
///
/// Раньше была константой RGBA16F; теперь значение выбирается на старте
/// (`init_light_buffer_format`, выбор — `graphon_gfx::pick_light_buffer_format`
/// по капам адаптера): R11G11B10 — 4 Б/пкс против 8 у RGBA16F на всей
/// HDR-цепочке (light buffer, TAA ping-pong, пост-ping-pong, блум-пирамида,
/// SSR), фолбэк RGBA16F, если адаптер не умеет render+blend+filter. Альфа
/// буфера не используется (write_mask аддитивного света RGB-only, пост-
/// шейдеры читают .rgb) — формат без альфы встаёт без переписывания.
/// Точность: 5-битная мантисса (~0.3% относительной ошибки) — TAA-история
/// и блум чуть шумнее, осознанный трейдофф экономии памяти/бандвичта.
/// Читается только при создании таргетов/пайплайнов — смена на живом
/// устройстве не предусмотрена (как target_format). До init — RGBA16F
/// (смоуки/тесты без полного Gfx).
static LIGHT_BUFFER_FORMAT: std::sync::OnceLock<TextureFormat> = std::sync::OnceLock::new();

/// Фиксация формата HDR-цепочки на старте процесса (до первого Renderer::new).
/// Повторный вызов — panic: смена формата на лету не предусмотрена.
pub fn init_light_buffer_format(format: TextureFormat) {
    LIGHT_BUFFER_FORMAT
        .set(format)
        .expect("init_light_buffer_format: уже инициализирован");
}

/// Формат HDR-цепочки сцены (см. static выше). До init — RGBA16F.
pub fn light_buffer_format() -> TextureFormat {
    *LIGHT_BUFFER_FORMAT
        .get()
        .unwrap_or(&TextureFormat::Rgba16Float)
}
/// Глубина основного прохода.
pub const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;
/// RGB GI history needs alpha for its sample count, even with packed HDR scene color.
pub const GI_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Velocity-буфер — отключаемый, включается с TAA (Unigine).
pub const VELOCITY_FORMAT: TextureFormat = TextureFormat::Rg16Float;

/// Режим кодирования нормалей GBuffer1. Выбор — настройка редактора
/// (RenderPrefs.gbuffer_normals), для игры значение константно на сессию.
/// Численное значение варианта уходит в `frame.normals.x` (WGSL-ветвление
/// в common.wgsl: g1_normal/g1_rough/pack_gbuffer1). В режимах 1/2 у
/// GBuffer1 нет 8-битного канала под шероховатость (у Rg16 нет b/a, у
/// RGB10A2 канал b занят z) — она пишется в GBuffer0.a (g0.a в режиме 0
/// зарезервирован под запечённый AO). NB: Rg16Unorm как render-таргет в
/// wgpu недоступен (RENDER_ATTACHMENT запрещён даже с TEXTURE_FORMAT_
/// 16BIT_NORM) — режим 1 использует Rg16Float. Смена режима в рантайме —
/// `FrameResources::ensure_gbuffer_normals_mode` (ребилд таргетов/пайплайнов
/// по образцу ensure_shadow_atlas).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NormalsMode {
    /// RGBA8 Unorm: oct RG + rough B (~0.9° у полюса). Дёшево по bandwidth
    /// (4 байта/пикс), дизер ±½LSB обязателен — без него видны ступени
    /// квантования на гладком GGX. Легаси-режим / слабые GPU.
    Rgba8Oct,
    /// RG16 Float: oct RG (16+16 бит half-float, ~0.05°) — rough в GBuffer0.a.
    /// Дефолт (решение 11-11, переключён 11-18): убирает бэндинг нормалей
    /// без дизер-компромиссов; цена GBuffer1 4→8 байт/пикс.
    /// NB: Rg16Unorm в wgpu не renderable по умолчанию (RENDER_ATTACHMENT
    /// запрещён даже с фичей TEXTURE_FORMAT_16BIT_NORM). Обход из
    /// Ahjo-Wgpu#15 (обе фичи: TEXTURE_FORMAT_16BIT_NORM +
    /// TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES — тогда капы берутся из
    /// backend'а) на нашем Vulkan-адаптере ПРОВЕРЕН и работает, но не
    /// применён: фича глобально отключает портативную таблицу валидации
    /// форматов ради ~10× worst-case нормалей, которые и так в 18 раз
    /// точнее RGBA8. Менять только если замер покажет видимую разницу.
    #[default]
    Rg16Oct,
    /// RGB10A2 Unorm: XYZ·0.5+0.5 (10 бит/канал, ~0.36°) — rough в GBuffer0.a.
    Rgb10a2Xyz,
}

impl NormalsMode {
    /// Значение для `frame.normals.x` (WGSL сравнивает с 0.5/1.5).
    pub fn frame_value(self) -> f32 {
        match self {
            NormalsMode::Rgba8Oct => 0.0,
            NormalsMode::Rg16Oct => 1.0,
            NormalsMode::Rgb10a2Xyz => 2.0,
        }
    }

    /// Строковый ключ (editor_settings.yaml / RenderPrefs.gbuffer_normals).
    pub fn as_key(self) -> &'static str {
        match self {
            NormalsMode::Rgba8Oct => "rgba8_oct",
            NormalsMode::Rg16Oct => "rg16_oct",
            NormalsMode::Rgb10a2Xyz => "rgb10a2_xyz",
        }
    }

    /// Разбор ключа; неизвестная строка — None (преф не трогаем).
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "rgba8_oct" => Some(NormalsMode::Rgba8Oct),
            "rg16_oct" => Some(NormalsMode::Rg16Oct),
            "rgb10a2_xyz" => Some(NormalsMode::Rgb10a2Xyz),
            _ => None,
        }
    }
}

/// GBuffer0..2 — форматы по режиму нормалей (GBuffer0/2 неизменны).
pub fn gbuffer_formats(mode: NormalsMode) -> [TextureFormat; 3] {
    let g1 = match mode {
        NormalsMode::Rgba8Oct => TextureFormat::Rgba8Unorm,
        NormalsMode::Rg16Oct => TextureFormat::Rg16Float,
        NormalsMode::Rgb10a2Xyz => TextureFormat::Rgb10a2Unorm,
    };
    [TextureFormat::Rgba8Unorm, g1, TextureFormat::Rgba8Unorm]
}

/// Z-prepass (depth_prepass) рисуется в этом кадре по обычной настройке
/// либо принудительно, если активный particle ShadowCaster использует
/// DepthFade. Во втором случае depth нужен ДО теней: shadow shader читает
/// main-camera g_depth, а не depth прошлого кадра.
///
/// Единственная точка решения для prepass и gbuffer: если prepass положил
/// глубину, gbuffer ниже берёт Load вместо Clear. Mesh blend (has_fade)
/// по-прежнему форсирует prepass для своей scene-z копии.
pub(crate) fn prepass_active(ctx: &FrameContext) -> bool {
    let shadow_depth = crate::passes::particles::shadow_depth_fade_required(ctx);
    shadow_depth
        || early_prepass_active(ctx)
        || ((ctx.snapshot.has_fade || (ctx.snapshot.z_prepass_enabled && ctx.snapshot.has_opaque))
            && !override_mode(ctx.snapshot.debug_view.mode()))
}

fn early_prepass_active(ctx: &FrameContext) -> bool {
    (ctx.snapshot.occlusion.early_prepass || ctx.resources.frame_two_phase)
        && ctx.snapshot.occlusion.active(ctx.snapshot.instances.len())
        && !override_mode(ctx.snapshot.debug_view.mode())
}

/// Нужна ли копия main-camera depth в rt.depth_fade. Помимо mesh fade её
/// теперь читает particle shadow DepthFade; в этом случае копия выполняется
/// до CSM/point-shadow и содержит глубину текущего кадра.
pub(crate) fn fade_copy_active(ctx: &FrameContext) -> bool {
    (ctx.snapshot.has_fade || crate::passes::particles::shadow_depth_fade_required(ctx))
        && prepass_active(ctx)
}

/// Z-prepass: depth-only проход по списку `Opaque` — силуэт gbuffer без
/// MRT-записей (fs_prepass, общие хелперы альфы — бит-в-бит паритет).
/// Глубина чистая — Less; gbuffer ниже перезаписывает равную глубину
/// (LessEqual) той же величиной. Выигрыш — ранний z-reject по overdraw
/// gbuffer (6 MRT-таргетов). SG-инстансов в Opaque-списках нет (cull.wgsl
/// исключает кастомные поверхности) — их глубину кладут вариантные дро
/// gbuffer-пасса.
pub fn run_depth_prepass(ctx: &mut FrameContext) {
    depth_prepass(ctx, false);
}

pub fn run_late_depth(ctx: &mut FrameContext) {
    if !ctx.resources.frame_two_phase || ctx.snapshot.instances.is_empty() {
        ctx.note_skip("two-phase disabled / empty scene");
        return;
    }
    depth_prepass(ctx, true);
}

/// One-phase early culling has already consumed the previous pyramid. The
/// later history pass rewrites every mip, so only two-phase late culling
/// (or a plan without history) needs the early pyramid.
fn needs_current_occlusion_hiz(
    early_prepass: bool,
    late_prepass: bool,
    two_phase: bool,
    history_scheduled: bool,
) -> bool {
    early_prepass && !late_prepass && (two_phase || !history_scheduled)
}

fn depth_prepass(ctx: &mut FrameContext, late: bool) {
    let shadow_depth_fade = crate::passes::particles::shadow_depth_fade_required(ctx);
    let early = early_prepass_active(ctx);
    let include_forward = early || ctx.snapshot.has_fade;
    if !prepass_active(ctx) {
        ctx.note_skip("выкл тогглом / нет opaque / shadow DepthFade не нужен");
        return;
    }
    let stamp = ctx.gpu_stamp(if late {
        "depth_prepass_late"
    } else {
        "depth_prepass"
    });
    let rt = &ctx.resources.rt;
    let (prepass, prepass_skinned) = if ctx.resources.frame_two_phase {
        (
            &ctx.resources.occlusion_prepass_pipeline,
            &ctx.resources.occlusion_prepass_skinned_pipeline,
        )
    } else {
        (
            &ctx.resources.prepass_pipeline,
            &ctx.resources.prepass_skinned_pipeline,
        )
    };
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("depth_prepass"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &rt.depth,
            depth_ops: Some(wgpu::Operations {
                load: if late {
                    wgpu::LoadOp::Load
                } else {
                    wgpu::LoadOp::Clear(1.0)
                },
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    // Тот же GPU-driven indirect-дро, что у gbuffer: списки `Opaque`
    // (gpu_cull), тот же geometry-биндинг с динамическим offset региона
    // (меш, уровень). Скин-меши — skinned-пайплайном со второй записью.
    for m in 0..ctx.snapshot.meshes.len() {
        let mesh_id = crate::mesh::MeshId(m as u32);
        let lod_count = ctx.snapshot.meshes.asset(mesh_id).lod_count();
        let mut draws = (0..lod_count.min(resources::CULL_LOD_MAX as usize))
            .map(|lod| {
                (
                    lod,
                    ctx.resources
                        .cull_bucket_populated(m, lod, CullRegion::Opaque),
                    include_forward
                        && ctx
                            .resources
                            .cull_bucket_populated(m, lod, CullRegion::Forward),
                )
            })
            .filter(|&(_, opaque, forward)| opaque || forward)
            .peekable();
        if draws.peek().is_none() {
            continue;
        }
        let gpu = ctx.resources.mesh(mesh_id);
        let tess = ctx.resources.tess_state(mesh_id);
        let (geometry, _) = ctx.resources.geometry(m, 0);
        match &gpu.skin_buffer {
            Some(_) => pass.set_pipeline(prepass_skinned),
            None => pass.set_pipeline(prepass),
        }
        for (l, opaque, forward) in draws {
            if let Some(skin) = &gpu.skin_buffer {
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            } else {
                set_mesh_buffers(&mut pass, gpu, tess, l);
            }
            if opaque {
                pass.set_bind_group(
                    1,
                    geometry,
                    &[if late {
                        ctx.resources.late_geometry_offset(m, l, CullRegion::Opaque)
                    } else {
                        ctx.resources.geometry(m, l).1
                    }],
                );
                pass.draw_indexed_indirect(
                    ctx.resources.cull_buffer(),
                    if late {
                        ctx.resources.late_draw_args(m, l, CullRegion::Opaque)
                    } else {
                        ctx.resources.indirect_args_offset(m, l, CullRegion::Opaque)
                    },
                );
            }
            if forward {
                pass.set_bind_group(
                    1,
                    geometry,
                    &[if late {
                        ctx.resources
                            .late_geometry_offset(m, l, CullRegion::Forward)
                    } else {
                        ctx.resources.forward_geometry_offset(m, l)
                    }],
                );
                pass.draw_indexed_indirect(
                    ctx.resources.cull_buffer(),
                    if late {
                        ctx.resources.late_draw_args(m, l, CullRegion::Forward)
                    } else {
                        ctx.resources
                            .indirect_args_offset(m, l, CullRegion::Forward)
                    },
                );
            }
        }
    }

    // Mesh blend: копия prepass-глубины (стадия fade_depth_copy) — источник
    // scene-z для fade, и она обязана содержать ВСЮ не-fade геометрию. Но
    // секционированные объекты (materialize_surface_materials при загрузке
    // сцены — фактически всё содержимое .ges) в GPU-регион Opaque не
    // попадают (params2.z, cull.wgsl) и рисуются gbuffer'ом по CPU-бакетам
    // — без них копия пуста. Дорисовываем бакеты дефолтных секций тем же
    // fs_prepass: fade-инстансы сами discard'ятся по params6.z (см. выше),
    // Для графов используем только проверенный early-depth вариант. Без
    // fade-материалов копия не снимается и полный проход не нужен (prepass
    // остаётся дешёвым GPU-region-only).
    let regular_sections = early || ctx.snapshot.has_fade || shadow_depth_fade;
    if regular_sections || ctx.resources.frame_has_sided_pbr {
        // Unsupported graph variants stay in GBuffer.
        for (gd, is_forward) in ctx
            .resources
            .graph_draws()
            .iter()
            .map(|gd| (gd, false))
            .chain(
                ctx.resources
                    .forward_graph_draws()
                    .iter()
                    .filter(|_| include_forward)
                    .map(|gd| (gd, true)),
            )
        {
            if gd.depth_faded
                || (!regular_sections
                    && !matches!(
                        gd.pbr_cull(),
                        Some(
                            crate::shader_graph::SgCull::Back | crate::shader_graph::SgCull::Front
                        )
                    ))
            {
                continue;
            }
            let default_section = gd.pbr_cull().is_some();
            let sg_depth = if !default_section && include_forward {
                let variant = ctx.resources.surface_variant(gd.variant);
                if is_forward {
                    variant
                        .forward
                        .as_ref()
                        .and_then(|p| p.early_depth.as_ref())
                } else {
                    variant.early_depth.as_ref()
                }
            } else {
                None
            };
            if !default_section && sg_depth.is_none() {
                continue;
            }
            let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
            let (geometry, _) = ctx.resources.geometry(0, 0);
            let tess = (gd.lod == 0)
                .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
                .flatten();
            match (&gpu.skin_buffer, tess) {
                (Some(skin), _) => {
                    pass.set_pipeline(
                        sg_depth.map_or_else(|| prepass_skinned.for_draw(gd, false), |p| &p.1),
                    );
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, skin.slice(..));
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                }
                (None, Some(st)) => {
                    pass.set_pipeline(
                        sg_depth.map_or_else(|| prepass.for_draw(gd, false), |p| &p.0),
                    );
                    let (vb, ib) = if st.stage2_active {
                        (
                            st.vertex_buffer2
                                .as_ref()
                                .expect("stage2_active — буферы есть"),
                            st.index_buffer2
                                .as_ref()
                                .expect("stage2_active — буферы есть"),
                        )
                    } else {
                        (&st.vertex_buffer, &st.index_buffer)
                    };
                    pass.set_vertex_buffer(0, vb.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                }
                (None, None) => {
                    pass.set_pipeline(
                        sg_depth.map_or_else(|| prepass.for_draw(gd, false), |p| &p.0),
                    );
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                }
            }
            if sg_depth.is_some() {
                let offsets = [
                    ctx.resources.camera_graph_offset(gd.byte_offset, late),
                    gd.params_offset,
                ];
                if is_forward {
                    pass.set_bind_group(
                        1,
                        ctx.resources.fwd_light_group((ctx.frame_index % 2) as u32),
                        &[],
                    );
                    pass.set_bind_group(2, ctx.resources.geometry_sg(), &offsets);
                } else {
                    pass.set_bind_group(1, ctx.resources.geometry_sg(), &offsets);
                    pass.set_bind_group(2, ctx.resources.fade_group(), &[]);
                }
            } else {
                pass.set_bind_group(
                    1,
                    geometry,
                    &[ctx.resources.camera_graph_offset(gd.byte_offset, late)],
                );
            }
            ctx.resources.draw_camera_graph(&mut pass, gd, late);
        }
    }
    drop(pass);
    if needs_current_occlusion_hiz(
        early,
        late,
        ctx.resources.frame_two_phase,
        ctx.resources.frame_history_hiz_scheduled,
    ) {
        super::depth_pyramid::build_occlusion_hiz(ctx, "current MAX Hi-Z");
    } else if late {
        // Only the stable early/late depth contract contributes to history.
        // Final shading may add hashed, fade or unsupported raw surfaces.
        super::depth_pyramid::build_occlusion_hiz(ctx, "history MAX Hi-Z");
    }
}

/// Material override (этапы 34c/34f): режимы, в которых gbuffer рисуется
/// debug-пайплайном (атрибут в MRT0), а не материалом. 27–30 — атрибуты
/// материала; 22 и 34–38 — позиции и тангент-базис: позиции считаются из
/// интерполированного вариинга (глубинная реконструкция давала швы),
/// TBN и локальной позиции в композите нет.
pub(crate) fn override_mode(mode: u32) -> bool {
    matches!(mode, 22 | 27..=30 | 34..=38 | 39..=42 | 44..=45)
}

/// Установка vertex/index-буферов слота (меш, уровень) с учётом тесселяции
/// (общая логика opaque-цикла и masked-заливки forward-региона).
fn set_mesh_buffers<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    gpu: &'a crate::mesh::GpuMesh,
    tess: Option<&'a crate::resources::TessGpuState>,
    l: usize,
) {
    match (l, tess) {
        (0, Some(st)) => {
            // Effective-буферы активной стадии (2 — цепная).
            let (vb, ib) = if st.stage2_active {
                (
                    st.vertex_buffer2
                        .as_ref()
                        .expect("stage2_active — буферы есть"),
                    st.index_buffer2
                        .as_ref()
                        .expect("stage2_active — буферы есть"),
                )
            } else {
                (&st.vertex_buffer, &st.index_buffer)
            };
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
        }
        _ => {
            pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
            pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        }
    }
}

/// Only prune proven empty regions. Visibility and selected LOD remain GPU
/// results; two-phase reserves an upper bound for every live LOD.
pub(super) fn canonical_draw_lods(
    resources: &resources::FrameResources,
    mesh: usize,
    lod_count: usize,
    region: CullRegion,
) -> impl Iterator<Item = usize> + '_ {
    (0..lod_count.min(resources::CULL_LOD_MAX as usize))
        .filter(move |&lod| resources.cull_bucket_populated(mesh, lod, region))
}

/// Заполнение GBuffer списком `Opaque`.
pub fn run(ctx: &mut FrameContext) {
    draw_gbuffer(ctx, None);
    crate::deformable_gpu::draw_motion(ctx, None);
    if ctx
        .resources
        .rt
        .dither_camera
        .as_ref()
        .is_some_and(|camera| camera.full_coverage())
    {
        draw_gbuffer(ctx, Some(0));
        crate::deformable_gpu::draw_motion(ctx, Some(0));
        draw_gbuffer(ctx, Some(1));
        crate::deformable_gpu::draw_motion(ctx, Some(1));
    }
}

fn draw_gbuffer(ctx: &mut FrameContext, guide: Option<usize>) {
    let label = match guide {
        None => "gbuffer",
        Some(0) => "dither foreground guide",
        Some(_) => "dither background guide",
    };
    let stamp = ctx.gpu_stamp(label);
    let rt = &ctx.resources.rt;
    let camera = rt.dither_camera.as_ref();
    let replay = guide.map(|layer| {
        camera
            .expect("guide allocation")
            .replay(ctx.frame_index, layer)
    });
    let overriding = override_mode(ctx.snapshot.debug_view.mode());
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("gbuffer"),
        color_attachments: &[
            Some(wgpu::RenderPassColorAttachment {
                view: replay.as_ref().map_or(&rt.light_buffer, |r| r.colors[0]),
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: replay.as_ref().map_or(&rt.gbuffer0, |r| r.colors[1]),
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: replay.as_ref().map_or(&rt.gbuffer1, |r| r.colors[2]),
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: replay.as_ref().map_or(&rt.gbuffer2, |r| r.colors[3]),
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: replay.as_ref().map_or(&rt.velocity, |r| r.colors[4]),
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: replay.as_ref().map_or(&rt.mask, |r| r.colors[5]),
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
            Some(wgpu::RenderPassColorAttachment {
                view: replay.as_ref().map_or(&rt.sss_profile, |r| r.colors[6]),
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            }),
        ],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: replay.as_ref().map_or(&rt.depth, |r| r.depth),
            depth_ops: Some(wgpu::Operations {
                // Load: глубину уже положил Z-prepass (равную перезапишем
                // той же величиной — LessEqual). Clear: prepass не рисовался.
                load: if guide.is_none() && prepass_active(ctx) {
                    wgpu::LoadOp::Load
                } else {
                    wgpu::LoadOp::Clear(1.0)
                },
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    pass.set_bind_group(
        0,
        replay
            .as_ref()
            .map_or(ctx.resources.frame_group(), |r| r.frame),
        &[],
    );
    // Mesh blend: копия prepass-глубины (группа 2 gbuffer-пайплайнов) —
    // scene-z для depth-fade в fs_gbuffer. Лишняя привязанная группа для
    // 2-групповых пайплайнов (debug override, fill) легальна.
    pass.set_bind_group(2, ctx.resources.fade_group(), &[]);
    // GPU-driven (фаза 5): один indirect-дро на меш; instanceCount и список
    // видимых подготовила стадия gpu_cull. Динамический offset ведёт биндинг
    // на регион списка своего меша. Число мешей — из библиотеки, капа нет.
    // Скин-меши (этап 13c) идут skinned-пайплайном со второй записью.
    // Material override (34c): вместо материалов — debug-пайплайн (атрибут
    // в MRT0), SG-варианты тоже рисуются им же (см. цикл ниже).
    for m in 0..ctx.snapshot.meshes.len() {
        let mesh_id = crate::mesh::MeshId(m as u32);
        let mut lods = canonical_draw_lods(
            &ctx.resources,
            m,
            ctx.snapshot.meshes.asset(mesh_id).lod_count(),
            CullRegion::Opaque,
        )
        .peekable();
        if lods.peek().is_none() {
            continue;
        }
        let gpu = ctx.resources.mesh(mesh_id);
        // Тесселяция: слот 0 меша с состоянием — тесселированные буферы;
        // слоты 1.. — запечённые уровни 0.. в базовых буферах. Прозрачные
        // (forward) тесселяцию v1 не используют — их аргументы базовые.
        let tess = ctx.resources.tess_state(mesh_id);
        let (geometry, _) = ctx.resources.geometry(m, 0);
        // Скин-меши (этап 13c) — skinned-пайплайн + вторая vertex-запись
        // (JOINTS/WEIGHTS); палитра кадра в geometry-биндгруппе (b2).
        // Скины не теселируются (гард плана) — буферы всегда базовые.
        match &gpu.skin_buffer {
            Some(_) => {
                pass.set_pipeline(if overriding {
                    &ctx.resources.debug_override_skinned_pipeline
                } else {
                    &ctx.resources.gbuffer_skinned_pipeline
                });
            }
            None => {
                pass.set_pipeline(if overriding {
                    &ctx.resources.debug_override_pipeline
                } else {
                    &ctx.resources.gbuffer_pipeline
                });
            }
        }
        for l in lods {
            if let Some(skin) = &gpu.skin_buffer {
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            } else {
                set_mesh_buffers(&mut pass, gpu, tess, l);
            }
            pass.set_bind_group(1, geometry, &[ctx.resources.geometry(m, l).1]);
            pass.draw_indexed_indirect(
                ctx.resources.cull_buffer(),
                ctx.resources.indirect_args_offset(m, l, CullRegion::Opaque),
            );
        }
    }

    // Непрозрачный forward (регион Forward, 2026-11-11): инстансы
    // render_path=Forward gbuffer цветом НЕ рисует — только заливка глубины/
    // velocity/mask masked-пайплайнами (write_mask пуст на цветных таргетах,
    // gbuffer1 writable с Э2 v2). Гейт has_forward (Э3 v2): без forward-
    // инстансов списки региона пусты — пропускаем цикл пустых indirect-дро.
    // Глубина обязана лечь в этом же пассе: shadow_march/GTAO/TAA читают её
    // до пасса forward_lit. Цветной мусор под ними (deferred посчитает фоновый
    // gbuffer) перезапишется forward_lit поверх gi_applied. Скип debug-
    // override режимов: там весь пасс — debug-пайплайн.
    if !overriding && ctx.snapshot.has_forward {
        for m in 0..ctx.snapshot.meshes.len() {
            let mesh_id = crate::mesh::MeshId(m as u32);
            let mut lods = canonical_draw_lods(
                &ctx.resources,
                m,
                ctx.snapshot.meshes.asset(mesh_id).lod_count(),
                CullRegion::Forward,
            )
            .peekable();
            if lods.peek().is_none() {
                continue;
            }
            let gpu = ctx.resources.mesh(mesh_id);
            let tess = ctx.resources.tess_state(mesh_id);
            let (geometry, _) = ctx.resources.geometry(m, 0);
            match &gpu.skin_buffer {
                Some(skin) => {
                    pass.set_pipeline(&ctx.resources.gbuffer_fill_skinned_pipeline);
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                    pass.set_vertex_buffer(1, skin.slice(..));
                    pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                }
                None => {
                    pass.set_pipeline(&ctx.resources.gbuffer_fill_pipeline);
                }
            }
            for l in lods {
                if gpu.skin_buffer.is_none() {
                    set_mesh_buffers(&mut pass, gpu, tess, l);
                }
                pass.set_bind_group(1, geometry, &[ctx.resources.forward_geometry_offset(m, l)]);
                pass.draw_indexed_indirect(
                    ctx.resources.cull_buffer(),
                    ctx.resources
                        .indirect_args_offset(m, l, CullRegion::Forward),
                );
            }
        }
    }

    // Непрозрачный forward, SG/секции (2026-11-11): те же CPU-бакеты,
    // что у gbuffer, но из списка forward_graph_draws и fill-пайплайнами
    // варианта (masked-заливка: depth/velocity/mask). Нет варианта/пайплайн
    // не собрался — дефолтная fill-заливка (контур глубины дефолтным
    // материалом; forward_lit ниже всё равно перекроет цвет).
    // Вариантные fill-пайплайны собраны на [frame, fwd_light, geometry_sg, fade]
    // (Э4 v2: fill-шаблон импортирует shading.wgsl — её декларации входят
    // в интерфейс и требуют светового набора на группе 1). Группу 1 биндит
    // КАЖДАЯ итерация: fwd_light для live_sg, geometry для дефолтных fill-
    // дро — иначе дефолтная итерация оставляет geometry-группу на группе 1
    // и следующий SG-дро падает в валидации (несовместимость лейаутов).
    let parity = (ctx.frame_index % 2) as u32;
    for gd in ctx.resources.forward_graph_draws() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        let (geometry, _) = ctx.resources.geometry(0, 0);
        let default_section = gd.pbr_cull().is_some();
        let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
        let pipes = variant.and_then(|v| v.forward.as_ref());
        let (pipeline, pipeline_skinned): (&wgpu::RenderPipeline, &wgpu::RenderPipeline) =
            if default_section {
                ctx.resources.gbuffer_fill_pipeline.draw_pair(
                    &ctx.resources.gbuffer_fill_skinned_pipeline,
                    gd,
                    false,
                    gpu.skin_buffer.is_some(),
                )
            } else {
                match pipes {
                    Some(p) if ctx.resources.frame_forward_fill_reuse =>
                        p.prelit_fill.as_ref().map(|(a, b)| (a,b))
                            .expect("frame certified every Forward draw"),
                    Some(p) => (&p.fill, &p.fill_skinned),
                    None => ctx.resources.gbuffer_fill_pipeline.draw_pair(
                        &ctx.resources.gbuffer_fill_skinned_pipeline,
                        gd,
                        false,
                        gpu.skin_buffer.is_some(),
                    ),
                }
            };
        let tess = (gd.lod == 0)
            .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
            .flatten();
        match (&gpu.skin_buffer, tess) {
            (Some(skin), _) => {
                pass.set_pipeline(pipeline_skinned);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, Some(st)) => {
                pass.set_pipeline(pipeline);
                let (vb, ib) = if st.stage2_active {
                    (
                        st.vertex_buffer2
                            .as_ref()
                            .expect("stage2_active — буферы есть"),
                        st.index_buffer2
                            .as_ref()
                            .expect("stage2_active — буферы есть"),
                    )
                } else {
                    (&st.vertex_buffer, &st.index_buffer)
                };
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, None) => {
                pass.set_pipeline(pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }
        // Графовые ресурсы варианта — на geometry_sg (group 2 пайплайна
        // forward-пути); дефолтные fill-пайплайны собраны на
        // [frame, geometry] — та же группа под номером 1.
        let live_sg = !default_section && pipes.is_some();
        if live_sg {
            pass.set_bind_group(1, ctx.resources.fwd_light_group(parity), &[]);
            pass.set_bind_group(3, ctx.resources.fade_group(), &[]);
            pass.set_bind_group(
                2,
                ctx.resources.geometry_sg(),
                &[
                    ctx.resources.camera_graph_offset(gd.byte_offset, false),
                    gd.params_offset,
                ],
            );
        } else {
            pass.set_bind_group(
                1,
                geometry,
                &[ctx.resources.camera_graph_offset(gd.byte_offset, false)],
            );
            // Дефолтный fill собран на [frame, geometry, fade] (fs_gbuffer
            // сэмплирует fade_depth): группу 2 биндим КАЖДУЮ дефолтную
            // итерацию — live_sg выше оставляет на группе 2 geometry_sg
            // (несовместимый лейаут, та же ловушка, что у группы 1).
            pass.set_bind_group(2, ctx.resources.fade_group(), &[]);
        }
        ctx.resources.draw_camera_graph(&mut pass, gd, false);
    }

    // Шейдер-графы (SG2) и секции мешей (41c): инстансы, которые кулл
    // пропустил (params2.z), рисуем здесь по CPU-спискам в хвосте cull-
    // буфера. SG-инстансы — вариантом пайплайна своего графа (ошибка
    // компиляции — дефолтный пайплайн), секции с дефолтным PBR — дефолтным
    // пайплайном на обычной geometry-группе; обе рисуют только свой
    // диапазон индексов (SURF), WHOLE_MESH — весь меш.
    // Material override (34c): вариант не важен — рисуем debug-пайплайном
    // на дефолтной geometry-группе (данные инстанса в cull-списке те же,
    // страница sg_params override-шейдеру не нужна).
    for gd in ctx.resources.graph_draws() {
        let gpu = ctx.resources.mesh(crate::mesh::MeshId(gd.mesh));
        // Тесселяция: уровень 0 тесс-меша — тесселированные буферы (диапазон
        // GraphDraw уже масштабирован под них); прочие уровни и прочие меши —
        // базовая геометрия. Прозрачные секции тесс-меша рисует forward с
        // базовыми буферами (план их не теселирует) — здесь не трогаем.
        let tess0 = gd.lod == 0;
        let (geometry, _) = ctx.resources.geometry(0, 0);
        let default_section = gd.pbr_cull().is_some();
        let variant = (!default_section).then(|| ctx.resources.surface_variant(gd.variant));
        let (pipeline, pipeline_skinned): (&wgpu::RenderPipeline, &wgpu::RenderPipeline) =
            if overriding {
                ctx.resources.debug_override_pipeline.draw_pair(
                    &ctx.resources.debug_override_skinned_pipeline,
                    gd,
                    false,
                    gpu.skin_buffer.is_some(),
                )
            } else if default_section {
                ctx.resources.gbuffer_pipeline.draw_pair(
                    &ctx.resources.gbuffer_skinned_pipeline,
                    gd,
                    false,
                    gpu.skin_buffer.is_some(),
                )
            } else {
                let v = variant
                    .as_ref()
                    .expect("у не-секционного бакета есть вариант");
                match &v.error {
                    Some(_) => ctx.resources.gbuffer_pipeline.draw_pair(
                        &ctx.resources.gbuffer_skinned_pipeline,
                        gd,
                        false,
                        gpu.skin_buffer.is_some(),
                    ),
                    None => match (&v.gbuffer, &v.gbuffer_skinned) {
                        (Some(p), Some(ps)) => (p, ps),
                        _ => ctx.resources.gbuffer_pipeline.draw_pair(
                            &ctx.resources.gbuffer_skinned_pipeline,
                            gd,
                            false,
                            gpu.skin_buffer.is_some(),
                        ),
                    },
                }
            };
        let tess = tess0
            .then(|| ctx.resources.tess_state(crate::mesh::MeshId(gd.mesh)))
            .flatten();
        match (&gpu.skin_buffer, tess) {
            (Some(skin), _) => {
                pass.set_pipeline(pipeline_skinned);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_vertex_buffer(1, skin.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, Some(st)) => {
                pass.set_pipeline(pipeline);
                let (vb, ib) = if st.stage2_active {
                    (
                        st.vertex_buffer2
                            .as_ref()
                            .expect("stage2_active — буферы есть"),
                        st.index_buffer2
                            .as_ref()
                            .expect("stage2_active — буферы есть"),
                    )
                } else {
                    (&st.vertex_buffer, &st.index_buffer)
                };
                pass.set_vertex_buffer(0, vb.slice(..));
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            }
            (None, None) => {
                pass.set_pipeline(pipeline);
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(..));
                pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            }
        }
        // SG8: живой вариант собран на bgl_geometry_sg (+ страница параметров
        // вторым динамическим offset'ом); фолбэк на дефолтный пайплайн —
        // дефолтная группа (лейауты разные, группы не взаимозаменяемы).
        // Override-пайплайн и секции 41c собраны на дефолтном лейауте —
        // всегда она.
        let live_sg = !overriding
            && !default_section
            && variant.as_ref().expect("вариант есть").error.is_none()
            && variant.as_ref().expect("вариант есть").gbuffer.is_some();
        if live_sg {
            pass.set_bind_group(
                1,
                ctx.resources.geometry_sg(),
                &[
                    ctx.resources.camera_graph_offset(gd.byte_offset, false),
                    gd.params_offset,
                ],
            );
            // SG gbuffer-пайплайн собран на [frame, geometry_sg, fade]:
            // шаблон mesh.wgsl сэмплирует fade_depth (mesh blend).
            pass.set_bind_group(2, ctx.resources.fade_group(), &[]);
        } else {
            pass.set_bind_group(
                1,
                geometry,
                &[ctx.resources.camera_graph_offset(gd.byte_offset, false)],
            );
            // Группа 2 (fade) — дефолтный gbuffer-пайплайн собран на
            // [frame, geometry, fade]; после live_sg forward-цикла выше на
            // группе 2 могла остаться geometry_sg — перебиваем каждый раз.
            pass.set_bind_group(2, ctx.resources.fade_group(), &[]);
        }
        // Диапазон (секция, уровень) посчитан в GraphDraw (49e) —
        // абсолютный по объединённому буферу уровней.
        ctx.resources.draw_camera_graph(&mut pass, gd, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_occlusion_hiz_keeps_only_the_needed_early_build() {
        // Normal one-phase: history is rebuilt from G-buffer depth.
        assert!(!needs_current_occlusion_hiz(true, false, false, true));
        // Explicit GRAPHON_SG_SKIP=depth_pyramid or another partial plan.
        assert!(needs_current_occlusion_hiz(true, false, false, false));
        // The second culler needs current depth in two-phase mode.
        assert!(needs_current_occlusion_hiz(true, false, true, true));
        assert!(needs_current_occlusion_hiz(true, false, true, false));
        // No early pyramid in late depth (it builds history instead).
        assert!(!needs_current_occlusion_hiz(true, true, true, true));
        // A non-occlusion depth-only prepass must not build current Hi-Z.
        assert!(!needs_current_occlusion_hiz(false, false, false, false));
    }

    /// Раскладка GBuffer — часть спецификации (§5). Дефолтный режим совпадает
    /// с таблицей доки; режимы 1/2 меняют только формат GBuffer1 (кодировка
    /// нормали) и уносят шероховатость в GBuffer0.a.
    #[test]
    fn gbuffer_layout_matches_spec() {
        // HDR-формат рантайм-выбор (R11G11B10/RGBA16F) — здесь только
        // инвариант «один из двух»; без init — RGBA16F.
        assert!(matches!(
            light_buffer_format(),
            TextureFormat::Rgba16Float | TextureFormat::Rg11b10Ufloat
        ));
        assert_eq!(DEPTH_FORMAT, TextureFormat::Depth32Float);
        assert_eq!(VELOCITY_FORMAT, TextureFormat::Rg16Float);
        let d = gbuffer_formats(NormalsMode::Rgba8Oct);
        assert_eq!(d.len(), 3);
        assert!(d.iter().all(|f| *f == TextureFormat::Rgba8Unorm));
        assert_eq!(
            gbuffer_formats(NormalsMode::Rg16Oct)[1],
            TextureFormat::Rg16Float
        );
        assert_eq!(
            gbuffer_formats(NormalsMode::Rgb10a2Xyz)[1],
            TextureFormat::Rgb10a2Unorm
        );
        // GBuffer0/2 и roughness-релокация: в не-дефолтных режимах шероховатость
        // пишется в g0.a (у GBuffer1 нет канала) — форматы 0/2 неизменны.
        for mode in [NormalsMode::Rg16Oct, NormalsMode::Rgb10a2Xyz] {
            let f = gbuffer_formats(mode);
            assert_eq!(f[0], TextureFormat::Rgba8Unorm);
            assert_eq!(f[2], TextureFormat::Rgba8Unorm);
        }
        assert_eq!(NormalsMode::default(), NormalsMode::Rg16Oct);
    }
}
