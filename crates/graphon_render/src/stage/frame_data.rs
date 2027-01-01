//! Кадровые данные: FrameContext, Stage/default_stages, билдеры uniform-параметров, инстансов, LOD, кластеров света (этап R6: механический вынос из stage.rs без изменения логики).
use super::*;
use graphon_runtime_config::Key as RuntimeKey;

pub const CULL_WORKGROUP: u32 = 64;

/// Число кадров, для которых печатается построчный лог стадий.
pub(crate) const LOG_FIRST_FRAMES: u64 = 10;

/// Сайд-эффекты одного диапазона стадий (этап 4: параллельный энкод).
/// Пассы пишут сюда вместо мутации `FrameResources` (ресурсы в кадре общие
/// и только для чтения); владелец применяет накопленное после join в
/// каноническом порядке диапазонов — ровно один раз за кадр.
#[derive(Default)]
pub struct RangeSideEffects {
    /// Меши, чей Static-слой тесселяции залит в буферы этим диапазоном:
    /// после join снимаем `pending` (стадия dynamic-режима pending не
    /// трогает, но снятие идемпотентно).
    pub(crate) tess_done: Vec<MeshId>,
    /// Новый хэш параметров неба (env_spec): перебейк в следующем кадре
    /// пропустится, пока небо не изменится.
    pub(crate) env_spec_hash: Option<u64>,
    pub(crate) captured_probe: Option<(usize, u64)>,
    pub(crate) indirect_frame_sky: Option<(u64, u64)>,
    pub(crate) brdf_lut_ready: bool,
    pub(crate) sky_bake_hash: Option<u64>,
    pub(crate) cloud_trace_ran: bool,
    pub(crate) cloud_shadow_ran: bool,
    /// Новое состояние «в overlay-таргете есть контент» (стадия ui_overlay):
    /// без него кадр без UI не погасил бы протухшее меню.
    pub(crate) ui_overlay_content: Option<bool>,
}

/// Итог сайл-эффектов всех диапазонов кадра, свёрнутый в каноническом
/// порядке. Владелец применяет его к `FrameResources` ровно один раз после
/// join — независимо от того, сколько диапазонов и в каком порядке кодировались.
#[derive(Default)]
pub struct FrameSideEffects {
    /// Меши, чей Static-слой тесселяции залит кадром (порядок диапазонов).
    pub(crate) tess_done: Vec<MeshId>,
    /// Хэш параметров неба от стадии env_spec (она одна в кадре).
    pub(crate) env_spec_hash: Option<u64>,
    pub(crate) captured_probe: Option<(usize, u64)>,
    pub(crate) indirect_frame_sky: Option<(u64, u64)>,
    pub(crate) brdf_lut_ready: bool,
    pub(crate) sky_bake_hash: Option<u64>,
    pub(crate) cloud_trace_ran: bool,
    pub(crate) cloud_shadow_ran: bool,
    /// Состояние overlay-таргета от стадии ui_overlay (она одна в кадре).
    pub(crate) ui_overlay_content: Option<bool>,
}

impl FrameSideEffects {
    /// Свернуть эффекты диапазонов в каноническом порядке: список мешей
    /// конкатенируется (порядок диапазонов сохраняется), одиночные поля берут
    /// последнее непустое значение (поздний диапазон — единственный писатель).
    pub fn merge<'a>(parts: impl IntoIterator<Item = &'a RangeSideEffects>) -> Self {
        let mut out = FrameSideEffects::default();
        for part in parts {
            out.tess_done.extend(part.tess_done.iter().copied());
            out.brdf_lut_ready |= part.brdf_lut_ready;
            out.cloud_trace_ran |= part.cloud_trace_ran;
            out.cloud_shadow_ran |= part.cloud_shadow_ran;
            if part.sky_bake_hash.is_some() {
                out.sky_bake_hash = part.sky_bake_hash;
            }
            if part.indirect_frame_sky.is_some() {
                out.indirect_frame_sky = part.indirect_frame_sky;
            }
            if part.captured_probe.is_some() {
                out.captured_probe = part.captured_probe;
            }
            if part.env_spec_hash.is_some() {
                out.env_spec_hash = part.env_spec_hash;
            }
            if part.ui_overlay_content.is_some() {
                out.ui_overlay_content = part.ui_overlay_content;
            }
        }
        out
    }
}

/// Минимальный интерфейс энкодера, общий для sync-пути (`wgpu::CommandEncoder`)
/// и native async compute (`wgpu::ComputeCommandEncoder`). Позволяет гонять один
/// и тот же built-in GTAO / фиксированный стек SG через оба типа энкодера без
/// дублирования пассов.
pub trait ComputeEncoder {
    fn clear_buffer(&mut self, buffer: &wgpu::Buffer, offset: u64, size: Option<u64>);
    fn copy_buffer_to_buffer(
        &mut self,
        source: &wgpu::Buffer,
        source_offset: u64,
        destination: &wgpu::Buffer,
        destination_offset: u64,
        size: u64,
    );

    fn begin_compute_pass<'encoder>(
        &'encoder mut self,
        desc: &wgpu::ComputePassDescriptor<'_>,
    ) -> wgpu::ComputePass<'encoder>;

    /// Явный перевод состояний ресурсов (тот же контракт, что у
    /// [`wgpu::CommandEncoder::transition_resources`]). Нужен native async
    /// пути, чтобы C0 и D1 видели одинаковый read-only layout.
    fn transition_resources<'a>(
        &mut self,
        buffer_transitions: impl Iterator<Item = wgpu::BufferTransition<&'a wgpu::Buffer>>,
        texture_transitions: impl Iterator<Item = wgpu::TextureTransition<&'a wgpu::Texture>>,
    );
}

impl ComputeEncoder for CommandEncoder {
    fn clear_buffer(&mut self, buffer: &wgpu::Buffer, offset: u64, size: Option<u64>) {
        CommandEncoder::clear_buffer(self, buffer, offset, size);
    }

    fn copy_buffer_to_buffer(
        &mut self,
        source: &wgpu::Buffer,
        source_offset: u64,
        destination: &wgpu::Buffer,
        destination_offset: u64,
        size: u64,
    ) {
        CommandEncoder::copy_buffer_to_buffer(
            self,
            source,
            source_offset,
            destination,
            destination_offset,
            size,
        );
    }

    fn begin_compute_pass<'encoder>(
        &'encoder mut self,
        desc: &wgpu::ComputePassDescriptor<'_>,
    ) -> wgpu::ComputePass<'encoder> {
        CommandEncoder::begin_compute_pass(self, desc)
    }

    fn transition_resources<'a>(
        &mut self,
        buffer_transitions: impl Iterator<Item = wgpu::BufferTransition<&'a wgpu::Buffer>>,
        texture_transitions: impl Iterator<Item = wgpu::TextureTransition<&'a wgpu::Texture>>,
    ) {
        CommandEncoder::transition_resources(self, buffer_transitions, texture_transitions);
    }
}

impl ComputeEncoder for wgpu::ComputeCommandEncoder {
    fn clear_buffer(&mut self, buffer: &wgpu::Buffer, offset: u64, size: Option<u64>) {
        wgpu::ComputeCommandEncoder::clear_buffer(self, buffer, offset, size);
    }

    fn copy_buffer_to_buffer(
        &mut self,
        source: &wgpu::Buffer,
        source_offset: u64,
        destination: &wgpu::Buffer,
        destination_offset: u64,
        size: u64,
    ) {
        wgpu::ComputeCommandEncoder::copy_buffer_to_buffer(
            self,
            source,
            source_offset,
            destination,
            destination_offset,
            size,
        );
    }

    fn begin_compute_pass<'encoder>(
        &'encoder mut self,
        desc: &wgpu::ComputePassDescriptor<'_>,
    ) -> wgpu::ComputePass<'encoder> {
        wgpu::ComputeCommandEncoder::begin_compute_pass(self, desc)
    }

    fn transition_resources<'a>(
        &mut self,
        buffer_transitions: impl Iterator<Item = wgpu::BufferTransition<&'a wgpu::Buffer>>,
        texture_transitions: impl Iterator<Item = wgpu::TextureTransition<&'a wgpu::Texture>>,
    ) {
        wgpu::ComputeCommandEncoder::transition_resources(
            self,
            buffer_transitions,
            texture_transitions,
        );
    }
}

/// Всё, что пассу может понадобиться в кадре.
///
/// `E` — тип энкодера: по умолчанию `wgpu::CommandEncoder` (все графические
/// пассы и прежние сигнатуры `&mut FrameContext` не меняются); compute-сегмент
/// native async пути использует `FrameContext<ComputeCommandEncoder>`.
pub struct FrameContext<'a, E = CommandEncoder> {
    pub encoder: &'a mut E,
    /// Ресурсы кадра — только для чтения: при параллельном энкоде диапазоны
    /// стадий делят один `FrameResources`. Мутации — через
    /// [`RangeSideEffects`] (применяются владельцем после join).
    pub resources: &'a FrameResources,
    /// Сайд-эффекты диапазона (см. [`RangeSideEffects`]).
    pub(crate) side_effects: RangeSideEffects,
    pub snapshot: &'a RenderSnapshot,
    pub(crate) post_plan: &'a crate::post_chain::PostFramePlan,
    /// Очередь устройства: пасс ui_overlay пишет дельты атласа и VB/IB
    /// (write_texture/write_buffer вне render-pass'а).
    pub queue: &'a wgpu::Queue,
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

impl<E> FrameContext<'_, E> {
    /// Отметка GPU-пасса стадии без пары таймстампов (copy/uninstrumented
    /// метка). Instrumented-пассы метят сами `gpu_stamp`/`gpu_stamp_compute`.
    pub fn note_pass(&mut self, label: impl Into<String>) {
        self.report.note_pass(label);
    }

    /// Ранний выход стадии с причиной (выключенный эффект, пустой вход).
    pub fn note_skip(&mut self, reason: &'static str) {
        self.report.note_skip(reason);
    }
}

impl<'a, E> FrameContext<'a, E> {
    /// Свободная пара query-слотов кадра (индекс пары = `last_pass_ms`):
    /// &self — двигается только атомарный курсор таймера, заимствование
    /// ресурсов ctx у вызывающего не конфликтует; параллельные диапазоны
    /// стадий берут пары из общего курсора. None — тайминги выключены, не
    /// поддержаны устройством или слоты кадра кончились.
    fn take_gpu_pair(&self) -> Option<(u32, &'a wgpu::QuerySet)> {
        let timer = self.gpu_timer.as_ref()?;
        let pair = crate::gpu_timer::alloc_pair(timer.cursor, timer.capacity)?;
        Some((pair, timer.query_set))
    }

    /// Таймстампы render-пасса (этап 3): следующая пара слотов общего
    /// query-set кадра для `timestamp_writes` дескриптора пасса. `label` —
    /// метка пасса в отчёте: метод сам пишет её в `sub_passes` и привязывает
    /// пару слотов к ней (`note_pass_gpu`), в том числе когда тайминга нет
    /// (None — пасс всё равно в отчёте, но без GPU-мс). Порядок вызовов на
    /// привязку больше не влияет. Возвращаемая ссылка живёт 'a контекста
    /// (query-set), а не заимствование &mut self — заимствование self
    /// кончается на вызове, дальнейший код снова занимает поля ctx.
    pub fn gpu_stamp(
        &mut self,
        label: impl Into<String>,
    ) -> Option<wgpu::RenderPassTimestampWrites<'a>> {
        let pair = self.take_gpu_pair();
        self.report.note_pass_gpu(label, pair.map(|(pair, _)| pair));
        let (pair, query_set) = pair?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(pair * 2),
            end_of_pass_write_index: Some(pair * 2 + 1),
        })
    }

    /// То же для compute-пасса (тип таймстампов в wgpu 30 раздельный).
    pub fn gpu_stamp_compute(
        &mut self,
        label: impl Into<String>,
    ) -> Option<wgpu::ComputePassTimestampWrites<'a>> {
        let pair = self.take_gpu_pair();
        self.report.note_pass_gpu(label, pair.map(|(pair, _)| pair));
        let (pair, query_set) = pair?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(pair * 2),
            end_of_pass_write_index: Some(pair * 2 + 1),
        })
    }
}

impl FrameContext<'_> {
    /// Measure a command region using empty pass boundaries, without requiring
    /// the optional encoder timestamp feature. Do not nest timed passes here.
    pub(crate) fn gpu_region(&mut self, label: &str, encode: impl FnOnce(&mut CommandEncoder)) {
        let stamp = self.gpu_stamp_compute(label);
        let Some(stamp) = stamp else {
            encode(self.encoder);
            return;
        };
        {
            let _pass = self
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some(label),
                    timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                        query_set: stamp.query_set,
                        beginning_of_pass_write_index: stamp.beginning_of_pass_write_index,
                        end_of_pass_write_index: None,
                    }),
                });
        }
        encode(self.encoder);
        {
            let _pass = self
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some(label),
                    timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                        query_set: stamp.query_set,
                        beginning_of_pass_write_index: None,
                        end_of_pass_write_index: stamp.end_of_pass_write_index,
                    }),
                });
        }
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
        // Тесселяция (compute) теперь до main shadow: и Z-prepass, и
        // теневые SG-бакеты читают тот же актуальный LOD0.
        Stage {
            name: "tessellate",
            run: crate::passes::tessellate::run,
        },
        // Main-camera depth готовим до теней. Обычно стадии пропускаются
        // по прежним гейтам; particle ShadowCaster с DepthFade форсирует
        // prepass + копию в rt.depth_fade, которую читает bgl_particles b2.
        Stage {
            name: "depth_prepass",
            run: crate::passes::gbuffer::run_depth_prepass,
        },
        Stage {
            name: "gpu_cull_late",
            run: crate::passes::cull::run_late,
        },
        Stage {
            name: "depth_prepass_late",
            run: crate::passes::gbuffer::run_late_depth,
        },
        Stage {
            name: "fade_depth_copy",
            run: crate::passes::fade_depth_copy::run,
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
        // Тени солнца в зеркале (Э4 плана снятия ограничений): мини-CSM
        // зеркальной камеры (2 каскада по 1024², верхний ряд своего атласа)
        // ПЕРЕД planar_reflection — шейдинг зеркала маршит его же кадр.
        // Гейт кадра — snapshot.planar.shadows (+ enabled + солнце); vp/
        // списки пишет prepare (тот же гейт — менять синхронно). Стадия
        // после gpu_cull: списки инстансов — свои CPU (prepare), буферы
        // куллера не читает; общий geometry-набор берёт instances-buffer.
        Stage {
            name: "cloud_shadow",
            run: crate::passes::clouds::run_shadow,
        },
        Stage {
            name: "planar_shadow",
            run: crate::passes::planar_shadow::run,
        },
        // Planar reflections (Этап 5): зеркальный рендер для воды. Стадия
        // ДО gbuffer: вода — opaque surface-граф и сэмплит таргет зеркала
        // фрагментом gbuffer-пасса (позже — отражение прошлого кадра).
        // К этому моменту готово: cull-списки (gpu_cull), тесселяция
        // (stage2-буферы дро), frame-группа зеркала (prepare, CPU),
        // мини-атлас теней зеркала (planar_shadow, Э4).
        // Тени/AO зеркалу не нужны — атлас солнца зависимостью не является;
        // IBL зеркала (env-куб/LUT в planar_fwd_group) читает контент
        // прошлого кадра (env_spec ниже); чужая история при смене сцены выключена.
        Stage {
            name: "planar_reflection",
            run: crate::passes::planar::run,
        },
        // Даунсэмпл мип-цепочки зеркала (Э5): сразу после planar_reflection
        // (уровень 0 готов) и до gbuffer — вода сэмплит таргет с LOD по
        // шероховатости ноды «Планарное отражение». Гейт общий с пассом
        // отражения; одноуровневая цепочка — skip.
        Stage {
            name: "planar_mips",
            run: crate::passes::planar_mips::run,
        },
        Stage {
            name: "gbuffer",
            run: crate::passes::gbuffer::run,
        },
        // Многопроходные материалы: pre-lighting pass-list (GBuffer,
        // LightBuffer, depth/velocity/mask); декали применяются поверх.
        Stage {
            name: "material_passes_pre_light",
            run: crate::passes::material_passes::run_pre_light,
        },
        Stage {
            name: "decals",
            run: crate::passes::decals::run,
        },
        // TransparentDepth is independent of opaque RT depth. A subsequent
        // fullscreen min-depth resolve produces CompositeDepth for DoF,
        // outlines and transparent consumers. Opaque HiZ/AO/SSR/GI keep
        // reading only the GBuffer-matched OpaqueDepth.
        Stage {
            name: "glass_depth",
            run: crate::passes::glass_depth::run,
        },
        Stage {
            name: "composite_depth",
            run: crate::passes::composite_depth::run,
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
        // SAO (порт GShade AO_SAO): независимый второй AO поверх GTAO;
        // до deferred_light — свет-пасс ест rt.sao.
        Stage {
            name: "sao",
            run: crate::passes::sao::run,
        },
        Stage {
            name: "shadow_taa",
            run: crate::passes::shadow_taa::run,
        },
        // A graph-backed environment must exist before its first IBL convolution.
        Stage {
            name: "sky_bake",
            run: crate::passes::sky::run_bake,
        },
        Stage {
            name: "env_spec",
            run: crate::passes::env_spec::run,
        },
        // Reflection-пробы (Этап 4 плана «аналог HDRP»): захват шести
        // граней rolling-слота в слот cube-array (бюджет — одна проба за
        // кадр; слот ставит prepare) и сразу GGX-конволюция мипов 1.. —
        // потребители (gi_apply/ssr_fallback) идут позже в кадре. После
        // env_spec: шейдинг захвата сэмплит env-куб/LUT этого же кадра.
        Stage {
            name: "probe_capture",
            run: crate::passes::probe_capture::run,
        },
        Stage {
            name: "probe_prefilter",
            run: crate::passes::probe_prefilter::run,
        },
        Stage {
            name: "deferred_light",
            run: crate::passes::light::run,
        },
        Stage {
            name: "sky",
            run: crate::passes::sky::run,
        },
        // Forward's current-frame HDR radiance is ready before the screen
        // space ray traversal. The GBuffer fill supplied material metadata,
        // depth, velocity and identity; no duplicated opaque geometry draw.
        Stage {
            name: "forward_opaque_base",
            run: crate::passes::forward_lit::run,
        },
        // Accumulated indirect lighting must be added after Forward's base
        // shading, or the Forward surface would overwrite its contribution.
        Stage {
            name: "indirect_apply",
            run: crate::passes::indirect::run,
        },
        Stage {
            name: "ssr",
            run: crate::passes::ssr::run,
        },
        // Темпоральный накопитель SSR (план «аналог HDRP», Этап 3): между
        // ssr (включая BVH-фолбэк — он дописывает reflect) и gi_trace:
        // GI-экранные попадания и дебаг-вью 48 читают НАКОПЛЕННЫЙ вклад.
        // Накапливается только ДЕЛЬТА отражения (reflect − light_buffer,
        // история ssr_delta) — полный кадр накапливать нельзя: слабый
        // фильтр без валидации давал шлейфы сцены (баг 2026-11-24);
        // потребителям пишется композит scene + дельта (ssr_hist).
        // Temporal ограничен тремя сэмплами (alpha history = N); при
        // выключенном накоплении — однокадровый 3×3-денойз без истории.
        Stage {
            name: "ssr_accumulate",
            run: crate::passes::ssr_accumulate::run,
        },
        Stage {
            name: "gi_trace",
            run: crate::passes::gi::run_trace,
        },
        Stage {
            name: "gi_apply",
            run: crate::passes::gi::run_apply,
        },
        // Поздний custom-lighting проход (план «GI/SSR-ноды поздним pass»):
        // redraw deferred surface-графов с экранными нодами поверх готовых
        // gi/ssr текущего кадра, replace в gi_applied. См. passes/custom_indirect.rs.
        Stage {
            name: "custom_indirect",
            run: crate::passes::custom_indirect::run,
        },
        Stage {
            name: "forward_opaque_resolve",
            run: crate::passes::forward_lit::run_resolve,
        },
        // Многопроходные материалы: post-lighting pass-list поверх готового
        // света/GI/SSR (gi_applied), до частиц и тумана.
        Stage {
            name: "material_passes_post_light",
            run: crate::passes::material_passes::run_post_light,
        },
        // Частицы (этап 17): до тумана — попадают в него и в scene_color
        // стекла; см. passes/particles.rs.
        Stage {
            name: "particles",
            run: crate::passes::particles::run,
        },
        Stage {
            name: "composite_depth_late",
            run: crate::passes::composite_depth::run_late,
        },
        // Volumetric cloud raymarch: after opaque/particle depth is complete,
        // before froxel integration in volumetric_fog (fog_apply composes it).
        Stage {
            name: "cloud_trace",
            run: crate::passes::clouds::run_trace,
        },
        Stage {
            name: "volumetric_fog",
            run: crate::passes::volumetric_fog::run,
        },
        // Hot-air читает grab готового тумана и частиц; следующее стекло
        // повторно копирует уже искажённый fogged в scene_color.
        Stage {
            name: "particles_distortion",
            run: crate::passes::particles::run_distortion,
        },
        // Многопроходные материалы: post-fog pass-list (fogged), до стекла.
        Stage {
            name: "material_passes_post_fog",
            run: crate::passes::material_passes::run_post_fog,
        },
        // Immutable HDR grab + mips: after all fog/distortion/post-fog
        // writers, before refractive transparent draw. This resource producer
        // is independently visible to scheduling and GPU profiling.
        Stage {
            name: "forward_scene_color_pyramid",
            run: crate::passes::forward::prepare_scene_color,
        },
        Stage {
            name: "forward_transparent",
            run: crate::passes::forward::run_transparent,
        },
        Stage {
            name: "forward_refraction",
            run: crate::passes::forward::run_refraction,
        },
        Stage {
            name: "forward_transparency_resolve",
            run: crate::passes::forward::run_resolve,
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
        Stage {
            name: "motion_blur",
            run: crate::advanced_post::run_motion_blur,
        },
        // Stable profiler IDs/default order; PostFramePlan permutes these HDR slots.
        Stage {
            name: "shader_post",
            run: crate::passes::post::run_shader_post,
        },
        // CoC blur writes the next HDR scratch surface, never temporal history.
        Stage {
            name: "dof",
            run: crate::passes::dof::run,
        },
        // The down/up pyramid is one movable tap; additive composition is deferred.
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
            name: "local_exposure",
            run: crate::advanced_post::run_local_exposure,
        },
        Stage {
            name: "post_composite",
            run: crate::passes::post::run_composite,
        },
        // DLAA (порт GShade DLAA.fx): edge — копия с силой края в альфе,
        // fuse — сглаживание обратно в intermediate. До CAS: шарпенинг
        // после AA возвращает резкость сглаженным рёбрам.
        Stage {
            name: "dlaa_edge",
            run: crate::passes::dlaa::run_edge,
        },
        Stage {
            name: "dlaa_fuse",
            run: crate::passes::dlaa::run_fuse,
        },
        // SMAA 1x (порт SMAA.h v2.8): edge — luma-детекция рёбер в
        // smaa_edges, weights — площади паттернов (area/search LUT) в
        // smaa_weights, blend — субпиксельный бленд в smaa_output. До CAS:
        // шарпенинг после AA возвращает резкость сглаженным рёбрам.
        Stage {
            name: "smaa_edge",
            run: crate::passes::smaa::run_edge,
        },
        Stage {
            name: "smaa_weights",
            run: crate::passes::smaa::run_weights,
        },
        Stage {
            name: "smaa_blend",
            run: crate::passes::smaa::run_blend,
        },
        Stage {
            name: "cas_sharpen",
            run: crate::passes::post::run_cas,
        },
        // Игровой UI (спайк Этапа 0, docs/ui.md): тестовые квады →
        // rt.ui_overlay; финальный блит блендит текстуру в вывод.
        Stage {
            name: "ui_overlay",
            run: crate::passes::ui::run,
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
/// Вес НОВОГО кадра в EMA-истории froxel-тумана (окно ~16 кадров; 0.06 —
/// компромисс: шум свежего кадра 5–7% против шлейфа ~17 кадров у движущихся
/// источников; шлейф при движении глаз маскирует, мерцание — нет; 1.0 —
/// первый кадр/сброс, см. fog_params.info.w и fog_scatter.wgsl).
pub(crate) const FOG_TEMPORAL_ALPHA: f32 = 0.06;
/// Зеркало FOG_STATIC_EPS в fog_scatter.wgsl: скорость камеры ниже порога
/// (1 мм/кадр; у неподвижной камеры метрика ровно 0) замораживает фазу
/// субвоксельного джиттера и сиды интерлива god rays — EMA сходится к
/// неподвижной точке без кадрового шума.
pub(crate) const FOG_STATIC_EPS: f32 = 0.001;
/// Число фаз Гальтона джиттера TAA (Гальтон 2/3, 8 фаз).
pub(crate) const TAA_JITTER_PHASES: u64 = 8;
/// Темпоральный накопитель SSR (Этап 3 плана «аналог HDRP»): базовый вес
/// текущего кадра (паритет веса истории TAA при α 0.1).
pub(crate) const SSR_ACC_ALPHA: f32 = 0.1;
/// Speed rejection накопителя SSR: α += vel_px·k (px/кадр, кламп 32 —
/// паритет капа fs_taa). Быстрый пиксель быстрее забывает историю.
pub(crate) const SSR_ACC_VEL_K: f32 = 0.15;
/// Порог roughness, выше которого SSR/BVH-трассировка не выполняется:
/// остаются префильтрованное окружение и reflection-пробы. 1.0 не отключает
/// даже максимально шероховатые материалы.
pub const DEFAULT_SSR_ROUGHNESS_THRESHOLD: f32 = 0.5;
/// Радиус диагностики каскадов (level ≥ 3.5: каскад = матрица камеры).
pub(crate) const SHADOW_DEBUG_CASCADE_RADIUS: f32 = 20.0;
/// Раскладка lights-uniform (этап 36): 16 f32 на огонь — vec4(position,
/// radius) + vec4(color, contact_strength) + vec4(dir, kind) + vec4(cos_outer, cos_inner,
/// shadow_tile, contact_length_scale). kind = 0 точечный / 1 прожектор. Зеркалит PointLight в
/// shaders/common.wgsl.
pub(crate) const LIGHT_UNIFORM_STRIDE_F32: usize = 16;
/// Слоты frame-uniform (в f32-элементах) для однокадрового DBG-дампа
/// первого кадра ниже: 72..76 — near/far/aspect/shadow_debug (метка
/// «misc» историческая), 76..80 — sun dir+intensity.
pub(crate) const DBG_UNIFORM_RANGE: std::ops::Range<usize> = 72..80;
pub(crate) const DBG_UNIFORM_SUN_RANGE: std::ops::Range<usize> = 76..80;

/// Собирает Frame-uniform в f32-массив (побайтно зеркалит Frame в shaders/*.wgsl;
/// Размер — см. resources::FRAME_UNIFORM_SIZE).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_frame_uniform(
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
    forward_mask_debug: bool,
    manual_srgb: bool,
    photo: bool,
    // Planar reflections (Этап 5; Этап 7): Some(зеркальная камера) — сборка
    // uniform для зеркального рендера: флаги post/теней/GI/AO гасятся
    // (один отскок, без накоплений). Клип за плоскостью — oblique
    // near-plane зеркальной проекции, плоскость здесь не нужна.
    mirror: Option<&crate::snapshot::CameraSnapshot>,
) -> Vec<f32> {
    let mut u = Vec::with_capacity((crate::resources::FRAME_UNIFORM_SIZE / 4) as usize);
    pub(crate) fn mat(u: &mut Vec<f32>, m: &Mat4) {
        u.extend_from_slice(&m.to_cols_array());
    }
    pub(crate) fn v4(u: &mut Vec<f32>, x: f32, y: f32, z: f32, w: f32) {
        u.extend_from_slice(&[x, y, z, w]);
    }

    let cam = mirror.unwrap_or(&snapshot.camera);
    mat(&mut u, view_proj);
    mat(&mut u, inv_view_proj);
    mat(&mut u, &cam.view);
    mat(&mut u, &cam.inv_view);

    // camera_pos.w was zero padding (all camera consumers read xyz). The
    // main SSR fragment and indirect fallback both read this same frame UBO.
    v4(
        &mut u,
        cam.position.x,
        cam.position.y,
        cam.position.z,
        if mirror.is_none() {
            snapshot.ssr_trace_distance()
        } else {
            0.0
        },
    );
    // params: time, debug_view, exposure, num_point_lights
    v4(
        &mut u,
        snapshot.time_s,
        snapshot.debug_view.scene_view().mode() as f32,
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
        if snapshot.celestial.automatic && sun.dir_to_light.y <= 0. {
            0.
        } else {
            sun.intensity
        },
    );
    let mut horizon = 0.;
    let color = if let Some(a) = snapshot.sky_source.atmosphere() {
        let height = (snapshot.camera.position.y - a.sea_level_m).max(0.) * 0.001;
        horizon = -(height * (12720. + height)).sqrt() / (6360. + height);
        let y = sun.dir_to_light.y;
        // Allow a partial disk while the upper limb is above the planet.
        let mu = if y < horizon && y + sun.sun_size > horizon {
            horizon + 1e-6
        } else {
            y
        };
        sun.color * a.transmittance(height, mu)
    } else {
        sun.color
    };
    v4(&mut u, color.x, color.y, color.z, sun.sun_size);
    v4(
        &mut u,
        snapshot.ambient_sky.x,
        snapshot.ambient_sky.y,
        snapshot.ambient_sky.z,
        horizon,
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
    let strict = snapshot.shadows.dithering.strict_camera();
    let shadow_alpha =
        if !strict && snapshot.taa_enabled && shadow_history && snapshot.shadow_taa_enabled {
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
    // Зеркальный кадр (planar): без тумана — буфер отражения pre-fog.
    let planar = mirror.is_some();
    let fog_density = if snapshot.fog_enabled && !planar {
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
    // Зеркалу SSR/GI не нужны (один отскок, свой буфер без цепочки).
    let ssr_on = if snapshot.ssr_enabled && !planar {
        1.0
    } else {
        0.0
    };
    let gi_on = if snapshot.gi_enabled && !planar {
        1.0
    } else {
        0.0
    };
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
    // Зеркалу накопленная видимость теней главной камеры недоступна —
    // солнце в отражении без теней (полный свет); с planar.shadows (Э4)
    // зеркальный кадр маршит СВОЙ мини-атлас (каскады/тайл — зеркальные,
    // см. shadow_params/shadow_extra выше; подготовка — planar_shadow).
    // Probe faces also use an auxiliary camera, but never receive mirror cascades.
    let mirror_shadows = planar && !csm.is_empty();
    let shadow_strength = if snapshot.shadows_enabled && (!planar || mirror_shadows) {
        1.0
    } else {
        0.0
    };
    // Выключенное накопление кадров (pt_accum_enabled) форсит reset каждый
    // кадр: обе ветки resolve (pathtrace.wgsl 645/795) дают sum = cur, count
    // = 1 — pt_display всегда свежий 1-spp.
    v4(
        &mut u,
        shadow_strength,
        frame_index as f32,
        if strict || pt_reset || !snapshot.pt_accum_enabled {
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
    let outlier_on = !strict && pt_temporal && pt_denoise;
    let (pt_max_frames, pt_depth_thr, pt_vel_px, pt_outlier_k) = if pt_temporal && !strict {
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
    // 0 = процедурный градиент), y = множитель яркости,
    // z = подсветка forward-пикселей в композите (Э3 v2: чекбокс ленты
    // «Вид»; маркер — бит 31 mask), w = спекулярный IBL окружения
    // (1/0 — гейт env_specular в shading.wgsl).
    v4(
        &mut u,
        if snapshot
            .sky_source
            .atmosphere()
            .is_some_and(|a| a.parameters(snapshot)[5][3] > 0.)
        {
            3.
        } else {
            snapshot.sky_source.shader_mode()
        },
        snapshot.sky_env_intensity,
        // sky.z is the positive debug flag in the main view. Only auxiliary
        // captures mark reversed screen winding for fs_forward_planar. Mirrors
        // flip the view, probe faces flip projection X; oblique Z is irrelevant.
        if mirror.is_some_and(|cam| {
            let xy = cam.proj.x_axis.x * cam.proj.y_axis.y - cam.proj.x_axis.y * cam.proj.y_axis.x;
            xy * cam.view.determinant() < 0.0
        }) {
            -1.0
        } else if forward_mask_debug {
            1.0
        } else {
            0.0
        },
        if snapshot.env_spec_enabled { 1.0 } else { 0.0 },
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
        if !strict && snapshot.gi_accum_enabled && snapshot.gi_enabled && !planar {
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
    // Зеркальный кадр: число каскадов — своё (мини-CSM плана снятия
    // ограничений Э4), не настройка главного атласа.
    let shadows = snapshot.shadows.validated();
    v4(
        &mut u,
        if planar {
            csm.len().max(1) as f32
        } else {
            shadows.cascades as f32
        },
        if snapshot.celestial.automatic && sun.dir_to_light.y <= 0. {
            0.
        } else {
            shadows.max_distance
        },
        sun.sun_size,
        if shadows.blur_enabled {
            shadows.blur_radius
        } else {
            0.0
        },
    );
    // gtao: настройки SSAO узла «Мир» (radius/strength/power = прежние
    // константы gtao.wgsl). x = 0 — ранний выход cs_main (rt.ssao = 1);
    // радиус/степень зажимаются снизу: нулевые дают NaN в falloff/pow.
    v4(
        &mut u,
        if snapshot.ssao.enabled && !planar {
            if needs_rtao(snapshot) {
                2.0
            } else {
                1.0
            }
        } else {
            0.0
        },
        snapshot.ssao.radius.max(0.01),
        snapshot.ssao.intensity.max(0.0),
        snapshot.ssao.power.max(0.1),
    );
    // sao: настройки SAO узла «Мир» (порт GShade AO_SAO). x = 0 — ранний
    // выход fs_main (rt.sao = 1); радиус зажат снизу: ноль даёт NaN в rsqrt.
    v4(
        &mut u,
        if snapshot.sao.enabled && !planar {
            1.0
        } else {
            0.0
        },
        snapshot.sao.radius.max(0.01),
        snapshot.sao.bias.max(0.0),
        snapshot.sao.intensity.max(0.0),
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
    // globals (42e): глобальные параметры проекта — по слову на параметр;
    // i32/u32 едут битами (extract пакует, шейдер читает биткастом, как
    // 42a). Источник — global_words снапшота (v1: дефолт = значение).
    // Лимит 16 слов — array<vec4f, 4> в Frame; лишние не пишутся
    // (валидация мира).
    {
        let words = &snapshot.custom_params.global_words;
        for chunk in words.chunks(4) {
            let mut slot = [0.0f32; 4];
            slot[..chunk.len()].copy_from_slice(chunk);
            v4(&mut u, slot[0], slot[1], slot[2], slot[3]);
        }
        for _ in words.len().div_ceil(4)..4 {
            v4(&mut u, 0.0, 0.0, 0.0, 0.0);
        }
    }
    // shadow_extra (настройки теней узла «Мир»): x = normal-offset приёмника
    // в теневых текселях, y = slope-порог марша в текселях, z = мягкие тени
    // (1/0 — выкл даёт один центральный тап), w = сторона тайла-каскада, px
    // (тексель каскада = 2·radius/w; заменяет бывшую константу TILE).
    // Зеркальный кадр: сторона тайла — своего атласа зеркала (Э4), а не
    // настройки главного атласа: марч зеркала считает тексели по ней.
    v4(
        &mut u,
        shadows.normal_bias,
        shadows.depth_bias,
        if shadows.soft_shadows { 1.0 } else { 0.0 },
        if planar {
            crate::resources::PLANAR_SHADOW_TILE as f32
        } else {
            shadows.tile_size() as f32
        },
    );
    // debug_extra: x/y = диапазон глубины для вида атласа теней
    // (mode 47, Shadow Range Min/Max Unity). Растягивает контраст глубины
    // в интересующем диапазоне. z = флаг атлас-марша теней зеркала
    // (Э4: 1.0 — зеркальный кадр с planar.shadows читает выделенный атлас
    // мини-CSM вместо экранного shadow_vis главной камеры; shading.wgsl).
    // w = disable APV hybrid in directional GI.
    let mut range_min = snapshot.debug_shadow_range[0];
    let mut range_max = snapshot.debug_shadow_range[1];
    if !range_min.is_finite() {
        range_min = 0.0;
    }
    if !range_max.is_finite() || range_max <= range_min {
        range_max = range_min + 1.0;
    }
    v4(
        &mut u,
        range_min.clamp(0.0, 1.0),
        range_max.clamp(0.0, 1.0),
        if mirror_shadows { 1.0 } else { 0.0 },
        if snapshot.directional_gi.hybrid_apv {
            0.0
        } else {
            1.0
        },
    );
    // normals: x = режим кодирования нормалей GBuffer1 (0/1/2, см.
    // NormalsMode::frame_value) — WGSL хелперы common.wgsl ветвятся по нему.
    // y = GI rays per texel, z = max distance, w = intensity.
    let gi = snapshot.directional_gi.sanitized();
    v4(
        &mut u,
        snapshot.normals_mode.frame_value(),
        gi.rays_per_texel as f32,
        gi.trace_distance,
        gi.intensity,
    );
    // output: x = ручной sRGB-энкод финального блита — 1, когда свопчейн
    // не-sRGB (10-битный Rgb10a2Unorm; encode в fs_blit/fs_rcas), 0 у sRGB8
    // (аппаратный sRGB-view кодирует при записи). y = кадр фототеста:
    // финальный блит пропускает бленд egui-оверлея — фото без панелей.
    // z = порог roughness трассировки SSR/BVH (выше — только env/probes).
    // w = directional SH resolve, по умолчанию 0 для всех камер; main
    // uniform устанавливает его после успешного создания SH apply.
    let ssr_roughness_threshold = if snapshot.ssr_roughness_threshold.is_finite() {
        snapshot.ssr_roughness_threshold.clamp(0.0, 1.0)
    } else {
        DEFAULT_SSR_ROUGHNESS_THRESHOLD
    };
    v4(
        &mut u,
        if manual_srgb { 1.0 } else { 0.0 },
        if photo { 1.0 } else { 0.0 },
        ssr_roughness_threshold,
        0.0,
    );
    debug_assert_eq!(
        u.len() * 4,
        crate::resources::FRAME_BASE_UNIFORM_SIZE as usize
    );
    let complementary_alpha = snapshot.shadows.dithering.complementary_alpha;
    v4(
        &mut u,
        if snapshot.shadows.dithering.alternates_alpha() {
            (frame_index & 1) as f32
        } else {
            0.0
        },
        if strict {
            2.0
        } else if complementary_alpha {
            1.0
        } else {
            0.0
        },
        0.0,
        0.0,
    );
    if complementary_alpha {
        u.extend_from_slice(crate::resources::blue_noise::packed_blue_noise_words());
    } else {
        u.resize(
            (crate::resources::FRAME_DITHER_UNIFORM_SIZE / 4) as usize,
            0.0,
        );
    }
    let ssrtgi = snapshot.ssrtgi.sanitized();
    v4(
        &mut u,
        ssrtgi.screen_distance,
        ssrtgi.surface_thickness,
        ssrtgi.march_steps as f32,
        ssrtgi.refinement_steps as f32,
    );
    v4(
        &mut u,
        ssrtgi.rays_per_texel as f32,
        ssrtgi.fallback_limit(),
        ssrtgi.intensity,
        ssrtgi.filter_radius,
    );
    v4(
        &mut u,
        ssrtgi.depth_tolerance,
        ssrtgi.normal_sensitivity,
        if !planar && snapshot.ssrtgi_rgb_active() {
            if snapshot.ssrtgi_ycocg_enabled {
                if view_proj == prev_view_proj {
                    3.0
                } else {
                    2.0
                }
            } else {
                1.0
            }
        } else {
            0.0
        },
        if !planar && snapshot.ambient_cube_active() {
            if snapshot.world_cascade_active() {
                3.0
            } else {
                2.0
            }
        } else if !planar && snapshot.world_cascade_active() {
            1.0
        } else {
            0.0
        },
    );
    debug_assert_eq!(u.len() * 4, crate::resources::FRAME_UNIFORM_SIZE as usize);
    u
}

/// PostParams → плоский f32-массив (68 × f32 = 272 Б, побайтно зеркалит
/// struct PostParams в shaders/common.wgsl; 17 × vec4).
pub(crate) fn build_post_params(
    p: &crate::snapshot::PostSettingsSnapshot,
    dt: f32,
    fog_volume_count: usize,
) -> Vec<f32> {
    let mut u = Vec::with_capacity((crate::resources::POST_PARAMS_SIZE / 4) as usize);
    pub(crate) fn v4(u: &mut Vec<f32>, x: f32, y: f32, z: f32, w: f32) {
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
        u32::from(p.anamorphic_streaks.active()) as f32,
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
    // DLAA (порт GShade DLAA.fx): сила (0 = выкл, < 0 — debug-маска),
    // lambda/epsilon/порог маски — дефолты GShade (#define 3.0/0.1 + 0.2).
    v4(
        &mut u,
        p.dlaa_strength,
        crate::snapshot::DEFAULT_DLAA_LAMBDA,
        crate::snapshot::DEFAULT_DLAA_EPSILON,
        crate::snapshot::DEFAULT_DLAA_THRESHOLD,
    );
    // SMAA 1x (порт SMAA.h v2.8): порог (0 = выкл, < 0 — debug-визуализация
    // весов), corner rounding (0..100), не-каноническая сила бленда (0..2);
    // пресет Ultra — константы шейдера (поиск 32/16 шагов).
    v4(
        &mut u,
        p.smaa_threshold,
        crate::snapshot::DEFAULT_SMAA_CORNER_ROUNDING,
        p.smaa_strength,
        0.0,
    );
    u.extend_from_slice(&p.sharpen_deblur.uniform());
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
pub(crate) fn halton(mut index: u32, base: u32) -> f32 {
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
pub(crate) fn pbr_bucket_key(m: &crate::snapshot::MaterialSnapshot) -> u64 {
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

/// Запись плана тесселяции на меш (настройки материала первого
/// подходящего инстанса + ресолвнутый слой текстуры высот).
pub(crate) struct TessPlanEntry {
    pub settings: crate::tess::TessSettings,
    /// Слой текстуры высот в data-массиве; 0 — белый плейсхолдер (равномерное
    /// смещение height_scale + bias — легитимный режим).
    pub texture_height: u32,
    /// Амплитуда смещения для инфляции сферы границ инстанса: 2·|scale|
    /// (синус-волна режима Dynamic) + |bias|.
    pub inflate: f32,
}

/// План тесселяции кадра: меш → настройки из первого подходящего инстанса
/// (default-PBR: без шейдер-графа, не прозрачный; меш без скина/морфов —
/// гард v1). Секционные инстансы (41b — ими являются все объекты реальных
/// сцен, materialize_surface_materials) участвуют: их материал — материал
/// секции. Текстура высот не обязательна: слой 0 data-массива — белый
/// плейсхолдер, сэмпл даёт 1.0 → равномерное смещение (height_scale + bias).
/// Один меш — один вариант: смешанное использование (тесс+обычный материал
/// на одном меше) теселирует меш целиком — пер-материальные варианты (записи
/// библиотеки) за пределами v1.
pub(crate) fn build_tess_plan(
    snapshot: &RenderSnapshot,
) -> std::collections::HashMap<MeshId, TessPlanEntry> {
    let mut plan = std::collections::HashMap::new();
    for instance in &snapshot.instances {
        let Some(tess) = instance.material.tess else {
            continue;
        };
        // Прозрачные участвуют (v2: forward рисует тесселированные буферы).
        if instance.material.shader != 0 {
            continue;
        }
        let asset = snapshot.meshes.asset(instance.mesh);
        if asset.skin.is_some() || asset.morphs.is_some() {
            continue;
        }
        plan.entry(instance.mesh).or_insert_with(|| TessPlanEntry {
            settings: tess,
            texture_height: instance.material.texture_height,
            // Амплитуда обеих стадий — границы не знают о смещении.
            inflate: tess.total_amplitude(),
        });
    }
    plan
}

/// Выбор уровней всех инстансов кадра (49e): параллель snapshot.instances.
/// Пин инстанса сильнее авто-выбора; скины/морфы — только LOD0 (геометрия
/// уровней без SKNJ/морфов); выключенные LOD и одноуровневые ассеты — 0.
pub(crate) fn select_frame_lods(
    snapshot: &RenderSnapshot,
    lod_state: &mut std::collections::HashMap<u64, u8>,
) -> Vec<(u8, bool)> {
    let tan_half_fov = 1.0 / snapshot.camera.proj.to_cols_array()[5];
    snapshot
        .instances
        .iter()
        .map(|instance| {
            let asset = snapshot.meshes.asset(instance.mesh);
            let count = asset
                .lod_count()
                .min(crate::resources::CULL_LOD_MAX as usize);
            if asset.skin.is_some() || asset.morphs.is_some() {
                (0, false)
            } else if let Some(k) = instance.lod_override {
                (
                    crate::simulation_mesh_lod::explicit_mesh_lod(asset, k),
                    true,
                )
            } else if !snapshot.lod_enabled
                || count <= 1
                || asset.skin.is_some()
                || asset.morphs.is_some()
            {
                (0, false)
            } else {
                // Центр/радиус — те же границы, что в записи инстанса.
                let m = &instance.model;
                let scale = conservative_model_scale(*m);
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
pub(crate) use crate::mesh::LOD_HYSTERESIS;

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

/// Upper bound on the largest singular value of the linear transform.
/// Maximum column length alone underestimates sheared transforms.
pub(crate) fn conservative_model_scale(model: Mat4) -> f32 {
    let x = model.x_axis.truncate();
    let y = model.y_axis.truncate();
    let z = model.z_axis.truncate();
    let xy = x.dot(y).abs();
    let xz = x.dot(z).abs();
    let yz = y.dot(z).abs();
    (x.length_squared() + xy + xz)
        .max(y.length_squared() + xy + yz)
        .max(z.length_squared() + xz + yz)
        .sqrt()
}

/// World sphere containing the current skinned pose, including raster morph
/// expansion. Invalid palettes/weights must not become an occlusion reject.
pub(crate) fn skinned_world_sphere(
    asset: &crate::mesh::MeshAsset,
    instance: &InstanceSnapshot,
    palette: &[Mat4],
    morph_inflate: f32,
    tess_inflate: f32,
) -> Option<[f32; 4]> {
    let skin = asset.skin.as_ref()?;
    let expand = Vec3::splat(morph_inflate);
    let lo = Vec3::from(asset.aabb_min) - expand;
    let hi = Vec3::from(asset.aabb_max) + expand;
    // A skinned mesh used as a static prototype has no palette. The
    // vertex shader uses identity, so enclose its bind pose (plus morphs).
    let (lo, hi) = if instance.skin_base == crate::anim::SKIN_UNBOUND {
        (lo, hi)
    } else {
        let joints = crate::anim::SkinPaletteView::new(
            palette,
            instance.skin_base,
            skin.skeleton.num_joints(),
        )?;
        crate::raytracing::skin_bounds(&asset.cpu, skin, joints, (lo, hi))?
    };
    let (lo, hi) = crate::raytracing::world_bounds(instance.model, lo, hi)?;
    let center = (lo + hi) * 0.5;
    let radius = (hi - lo).length() * 0.5 * 1.05 + tess_inflate;
    (center.is_finite() && radius.is_finite() && radius >= 0.0)
        .then_some([center.x, center.y, center.z, radius])
}

#[cfg(test)]
mod conservative_scale_tests {
    use super::*;
    use glam::Vec4;

    #[test]
    fn shear_does_not_underestimate_radius() {
        let model = Mat4::from_cols(
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(1.0, 1.0, 0.0, 0.0),
            Vec4::Z,
            Vec4::W,
        );
        let direction = Vec3::new(1.0, 1.0, 0.0).normalize();
        assert!(conservative_model_scale(model) >= model.transform_vector3(direction).length());
        assert_eq!(
            conservative_model_scale(Mat4::from_scale(Vec3::new(1.0, 2.0, 3.0))),
            3.0
        );
    }
}

/// Все покадровые решения для записи инстанса вычислены заранее на потоке-
/// владельце Renderer. Сама упаковка не читает и не меняет историю кадра.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InstanceRecordInput {
    pub planar_slot: u32,
    pub lod: u8,
    pub forced: bool,
    pub moved: bool,
    pub bounds_inflate: f32,
    pub tess_stage2: bool,
    /// Main-camera-only conservative grass/scatter rejection; this must
    /// never affect shadow, reflection, GI or physics visibility.
    pub camera_rejected: bool,
    pub disable_sided_pbr: bool,
}

impl Default for InstanceRecordInput {
    fn default() -> Self {
        Self {
            planar_slot: 1,
            lod: 0,
            forced: false,
            moved: false,
            bounds_inflate: 0.0,
            tess_stage2: false,
            camera_rejected: false,
            disable_sided_pbr: false,
        }
    }
}

/// Camera-dependent LOD transitions are the only reason to rewrite an
/// otherwise immutable Object record when the view changes. The GPU culler
/// consumes the updated camera matrix without repacking the remaining slots.
pub(crate) fn camera_lod_dirty_slots<'a>(
    current_lods: &'a [(u8, bool)],
    previous: &'a [InstanceRecordInput],
) -> impl Iterator<Item = usize> + 'a {
    debug_assert_eq!(current_lods.len(), previous.len());
    current_lods
        .iter()
        .zip(previous)
        .enumerate()
        .filter_map(|(index, (&(lod, forced), old))| {
            (old.lod != lod || old.forced != forced).then_some(index)
        })
}

/// Упаковка записей в исходном порядке прямо в переиспользуемые буферы.
/// При неизменной длине resize не заполняет их повторно: writers перезаписывают
/// каждое слово, поэтому ежекадровый memset перед упаковкой не нужен.
/// Object.normal_mat[3].w: normal transforms always use (normal.xyz, 0). The
/// fourth column is not used by the normal transform, even for deformed meshes.
pub(crate) const PLANAR_SLOT_WORD: usize = 16 + 15;

pub(crate) fn write_instance_records(
    instances: &[InstanceSnapshot],
    library: &MeshLibrary,
    inputs: &[InstanceRecordInput],
    out: &mut Vec<f32>,
    bounds_out: &mut Vec<[f32; 4]>,
) {
    assert_eq!(instances.len(), inputs.len());
    let record_floats =
        crate::resources::INSTANCE_RECORD_SIZE as usize / std::mem::size_of::<f32>();
    out.resize(instances.len() * record_floats, 0.0);
    bounds_out.resize(instances.len(), [0.0; 4]);
    for (((instance, input), record), bounds) in instances
        .iter()
        .zip(inputs)
        .zip(out.chunks_exact_mut(record_floats))
        .zip(bounds_out)
    {
        *bounds = write_instance_record(
            instance,
            library,
            input.lod,
            input.forced,
            input.moved,
            input.bounds_inflate,
            input.tess_stage2,
            record,
        );
        // Object.params5.x is >0 for moving instances. Reserve -1 for
        // main-camera cluster rejection without expanding the 336B ABI.
        // Shadow and offscreen passes never consult this flag.
        record[PLANAR_SLOT_WORD] = input.planar_slot as f32;
        if input.disable_sided_pbr {
            use_legacy_pbr_routing(instance, record);
        }
        if input.camera_rejected {
            const PARAMS5_X: usize = 3 * 16 + 7 * 4;
            record[PARAMS5_X] = -1.0;
        }
    }
}

/// Запись инстанса в storage-буфер (336 байт, зеркалит Object в cull/mesh
/// шейдерах): model, normal_mat, prev_model, albedo, params, params2,
/// bounds, info, params3, params4, params5 (флаг moved окклюзии), params6
/// (render_path/alpha_mode — проброс настроек материала). Границы —
/// из библиотеки мешей (этап 7): сфера границ вокруг ЛОКАЛЬНОГО центра
/// описывающей сферы меша, радиус × максимальный масштаб модели.
/// Reuse immutable Object records when the complete snapshot, per-frame
/// record flags and mesh generation are unchanged. Dynamic/deformable objects
/// always go through the full writer to preserve motion and temporal history.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_instance_records_incremental(
    instances: &[InstanceSnapshot],
    library: &MeshLibrary,
    inputs: &[InstanceRecordInput],
    static_eligible: &[bool],
    previous_instances: &[InstanceSnapshot],
    previous_inputs: &[InstanceRecordInput],
    previous_mesh_generations: &[u64],
    out: &mut Vec<f32>,
    bounds_out: &mut Vec<[f32; 4]>,
    dirty_out: &mut Vec<bool>,
) -> usize {
    assert_eq!(instances.len(), inputs.len());
    assert_eq!(instances.len(), static_eligible.len());
    let stride = crate::resources::INSTANCE_RECORD_SIZE as usize / 4;
    let valid_cache = previous_instances.len() == instances.len()
        && previous_inputs.len() == instances.len()
        && previous_mesh_generations.len() == instances.len()
        && out.len() == instances.len() * stride;
    out.resize(instances.len() * stride, 0.0);
    bounds_out.resize(instances.len(), [0.0; 4]);
    dirty_out.resize(instances.len(), false);
    let mut repacked = 0;
    for (index, ((instance, input), record)) in instances
        .iter()
        .zip(inputs)
        .zip(out.chunks_exact_mut(stride))
        .enumerate()
    {
        let asset_generation = library.asset(instance.mesh).generation;
        let unchanged = valid_cache
            && static_eligible[index]
            && !input.moved
            && previous_instances[index] == *instance
            && previous_inputs[index] == *input
            && previous_mesh_generations[index] == asset_generation;
        dirty_out[index] = !unchanged;
        if unchanged {
            // In-place persistent record: no memcpy, no normal-matrix rebuild.
            bounds_out[index].copy_from_slice(&record[60..64]);
            continue;
        }
        repacked += 1;
        bounds_out[index] = write_instance_record(
            instance,
            library,
            input.lod,
            input.forced,
            input.moved,
            input.bounds_inflate,
            input.tess_stage2,
            record,
        );
        record[PLANAR_SLOT_WORD] = input.planar_slot as f32;
        if input.disable_sided_pbr {
            use_legacy_pbr_routing(instance, record);
        }
        if input.camera_rejected {
            const PARAMS5_X: usize = 3 * 16 + 7 * 4;
            record[PARAMS5_X] = -1.0;
        }
    }
    repacked
}

/// A capacity fallback (or a GPU-generated tile) has no dedicated stock draw slot.
/// Restore its original canonical camera and shadow classification, keeping SG intact.
pub(crate) fn use_legacy_pbr_routing(instance: &InstanceSnapshot, record: &mut [f32]) {
    if instance.uses_sided_pbr() {
        record[58] = u32::from(instance.sectioned || !instance.material.base_pass) as f32;
        record[79] = 0.0;
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn write_instance_record(
    instance: &InstanceSnapshot,
    library: &MeshLibrary,
    lod: u8,
    forced: bool,
    moved: bool,
    bounds_inflate: f32,
    // Стадия 2 цепной тесселяции активна в этом кадре (debug-вью 45).
    tess_stage2: bool,
    u: &mut [f32],
) -> [f32; 4] {
    assert_eq!(
        u.len() * std::mem::size_of::<f32>(),
        crate::resources::INSTANCE_RECORD_SIZE as usize
    );
    let mut cursor = 0usize;
    macro_rules! push {
        ($values:expr) => {{
            let values: &[f32] = $values;
            u[cursor..cursor + values.len()].copy_from_slice(values);
            cursor += values.len();
        }};
    }
    let mut normal = instance.model.inverse().transpose();
    if !normal.to_cols_array().iter().all(|v| v.is_finite()) {
        normal = Mat4::IDENTITY;
    }
    let m = &instance.model;
    let scale = conservative_model_scale(*m);
    let asset = library.asset(instance.mesh);
    let local_center = Vec3::from(asset.bounds_center);
    let center4 = *m * local_center.extend(1.0);
    let center = center4.truncate();
    // Тесселяция: смещение по нормали не знает границ ассета — раздуваем
    // сферу на амплитуду (2·|scale| — синус-волна режима Dynamic, |bias| —
    // постоянный офсет), иначе выдавленные вершины моргали бы на границе
    // фрустума/Hi-Z.
    let radius = asset.bounds_radius * scale * 1.05 + bounds_inflate;
    push!(&m.to_cols_array());
    // Exact legacy selector. An affine inverse computed with floating-point
    // arithmetic need not return exactly 1.0 in this repurposed ABI word.
    normal.w_axis.w = 1.0;
    push!(&normal.to_cols_array());
    push!(&instance.prev_model.to_cols_array());
    push!(&[
        instance.material.albedo.x,
        instance.material.albedo.y,
        instance.material.albedo.z,
        1.0,
    ]);
    push!(&[
        instance.material.roughness,
        instance.material.metalness,
        instance.material.emissive_intensity,
        if instance.material.checker { 1.0 } else { 0.0 },
    ]);
    // params2 (webray-материалы): transmission, ior; z — флаг «не рисуется
    // стандартным indirect-путём» (SG2 шейдер-графы + секции мешей 41c +
    // base_pass=false): cs_cull исключает такие из стандартных списков;
    // w — флаг cast_shadows базового прохода (этап 38a): cs_shadow_cull
    // пропускает прочих. x — маска SSS: «Пропускание» × «Сила просвета»;
    // на GPU её читает только backlight в light.wgsl (webray берёт
    // transmission из снапсота, стекло не задето).
    push!(&[
        instance.material.transmission * instance.material.sss_gain,
        instance.material.ior,
        if instance.material.shader != 0
            || instance.sectioned
            || instance.uses_sided_pbr()
            || !instance.material.base_pass
        {
            1.0
        } else {
            0.0
        },
        if instance.cast_shadows && instance.material.base_pass {
            1.0
        } else {
            0.0
        },
    ]);
    let bounds = [center.x, center.y, center.z, radius];
    push!(&bounds);
    push!(&[
        instance.mesh.0 as f32,
        // База палитры скиннинга (этап 13c): скин-шейдер берёт отсюда;
        // 0 у нескиновых безвреден — они идут статичным пайплайном.
        crate::anim::skin_gpu_base(instance.skin_base),
        if instance.transparent { 1.0 } else { 0.0 },
        instance.material.texture as f32,
    ]);
    // Слои карт (44b): normal/MR — data-массив (линейный), emissive —
    // material-массив (sRGB). Ноль = карты нет. w — порог среза альфы
    // (листва): 0 = выключен, discard в GBuffer/тенях.
    push!(&[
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
    push!(&[
        instance.section as f32,
        lod as f32,
        // Negative codes only occur on skinned draws locked to local LOD0.
        // [0,1] remains the original automatic/forced flag for static culling.
        if instance.lod_fade > 0. {
            -instance.lod_fade
        } else if instance.lod_fade < 0. {
            instance.lod_fade - 1.
        } else if forced {
            1.
        } else {
            0.
        },
        f32::from_bits(object_id_hash(instance.object_id)),
    ]);
    // params5: x — флаг moved для окклюзионного куллинга (трекинг рендерера
    // по object_id; мир-side prev_model не используем — см. upload в stage);
    // y — материал просит тесселяцию (default-PBR): debug-вью 44 красит
    // такие инстанцы; z > 0 — стадия 2 цепной активна (debug-вью 45),
    // z < 0 — skin/morph: GPU LOD обязан оставаться на уровне 0;
    // w — флаг «материал — шейдер-граф» (SG2): cs_shadow_cull отсекает такие
    // от теневых списков (их тень рисуют CPU-бакеты shadow_graph_draws), НЕ
    // путая с params2.z — тот взводится и у секционированных не-SG (41c),
    // которые в тенях кастуют обычным путём и должны остаться в списках.
    let tess_flag = if instance.material.tess.is_some() && instance.material.shader == 0 {
        1.0
    } else {
        0.0
    };
    // params5.z keeps the existing positive tess-stage2 debug flag.
    // Negative marks skin/morph geometry whose baked LOD levels do not carry
    // equivalent deformation data; GPU LOD must keep those instances at LOD0.
    let dynamic_lod0 = asset.skin.is_some() || asset.morphs.is_some();
    push!(&[
        if moved { 1.0 } else { 0.0 },
        tess_flag,
        if tess_stage2 {
            1.0
        } else if dynamic_lod0 {
            -1.0
        } else {
            0.0
        },
        if instance.material.shader != 0 || instance.uses_sided_pbr() {
            1.0
        } else {
            0.0
        },
    ]);
    // params6: x — render_path материала (0 = deferred/gbuffer, 1 = forward —
    // инстанс компактится cs_cull в третий регион списков; gbuffer рисует
    // его masked-заливкой depth/velocity/mask, shading — пасс forward_lit
    // поверх gi_applied). y — alpha_mode (0 = cutoff по params3.w, 1 = hashed
    // alpha test, Wyman'17). z — fade_distance mesh blend в метрах (0 = выкл;
    // fade-инстанс исключается из prepass — fs_prepass discard, gbuffer
    // сэмплирует копию prepass-глубины fade_depth). Источник значений — узел
    // материала объекта (дефолт 0/0/0 = прежнее поведение).
    push!(&[
        if instance.material.forward { 1.0 } else { 0.0 },
        if instance.material.alpha_hashed {
            1.0
        } else {
            0.0
        },
        instance.material.fade_distance,
        // w — код reflection-пробы (этап Г): mesh.wgsl/mesh_forward_fill
        // пишут его в mask биты 25..29 (0 Blend / 1 Off / 2+n Simple).
        f32::from_bits(instance.refl_probe as u32),
    ]);
    debug_assert_eq!(cursor, u.len());
    bounds
}

/// u32-хэш стабильного id объекта (splitmix64-финализация): ужимает u64 в
/// слово маски G-буфера. Этап Г («отражения объектами сцены»): биты 25..29
/// маски заняты кодом reflection-пробы — хэш урезан до 24 бит (в маске
/// лежит в битах 1..24; потребители сравнивают на равенство через >> 1 —
/// консистентность сохраняется, производитель один). Нулевой результат
/// запрещён (0/1 в mask — «нет объекта/декаль»), поэтому 0 → 1.
pub(crate) fn object_id_hash(id: u64) -> u32 {
    let mut z = id.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let h = (z ^ (z >> 31)) as u32 & 0x00FF_FFFF;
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
pub(crate) fn write_custom_param_block(
    instance: &InstanceSnapshot,
    frame: &crate::snapshot::SgCustomParamsFrame,
    instance_index: usize,
    surface: bool,
    out: &mut [u32],
) {
    let words_per_block = frame.block_bytes_of(surface) as usize / 4;
    assert_eq!(out.len(), words_per_block);
    let set = frame.layout.set_of(surface);
    let words_per_param = set.len();
    let values = if surface {
        &frame.surface_values
    } else {
        &frame.material_values
    };
    let defaults = if surface {
        &frame.surface_defaults
    } else {
        &frame.material_defaults
    };
    out.fill(0);
    out[0] = 0; // object_id: id сущности не нужен нодам (см. план 42)
    out[1] = instance.section;
    out[2] = instance_index as u32;
    out[3] = instance.section;
    for (w, p) in set.iter().enumerate() {
        out[4 + w] = values
            .get(instance_index * words_per_param + w)
            .copied()
            .unwrap_or_else(|| {
                crate::shader_graph::SgCustomParams::pack_custom_value(
                    p.kind,
                    defaults.get(w).copied().unwrap_or(0.0),
                )
            });
    }
}

pub(crate) fn write_custom_param_blocks(
    instances: &[InstanceSnapshot],
    frame: &crate::snapshot::SgCustomParamsFrame,
    instance_count: usize,
    surface: bool,
    out: &mut Vec<u32>,
) {
    if instance_count == 0 {
        out.clear();
        return;
    }
    let words_per_block = frame.block_bytes_of(surface) as usize / 4;
    out.resize(instance_count * words_per_block, 0);
    for (i, instance) in instances.iter().take(instance_count).enumerate() {
        write_custom_param_block(
            instance,
            frame,
            i,
            surface,
            &mut out[i * words_per_block..(i + 1) * words_per_block],
        );
    }
}

/// Содержимое прокси нужно не только SSRTGI: SSR fallback, Webray и ряд
/// debug-видов читают тот же BVH независимо от `gi_enabled`.
pub(crate) fn needs_rtao(snapshot: &RenderSnapshot) -> bool {
    snapshot.ssao.enabled && snapshot.ray_backend.uses_triangles() && RuntimeKey::Rtao.enabled()
}
/// Whether the RGB/SH GI pass can actually reach the triangle traversal.
/// The black-output and APV-only paths use the lightweight variant.
pub(crate) fn needs_gi_triangle_trace(snapshot: &RenderSnapshot) -> bool {
    use crate::debug_view::DebugView as V;
    snapshot.ray_backend.uses_triangles()
        && (matches!(
            snapshot.debug_view,
            V::GiProxy
                | V::RtTlasHeat
                | V::RtBlasHeat
                | V::RtTriangleHeat
                | V::RtTlasBounds
                | V::RtBlasBounds
        ) || (!snapshot.probe_gi
            && snapshot.debug_view != V::GiRays
            && (snapshot.gi_enabled
                || matches!(snapshot.debug_view, V::Gi | V::GiHits | V::GiScene))))
}

/// Do not build an RT scene for contact-only frames unless explicitly enabled.
pub(crate) fn needs_contact_hybrid(snapshot: &RenderSnapshot) -> bool {
    let c = snapshot.shadows.contact.sanitized();
    c.enabled
        && c.hybrid
        && c.intensity > 0.0
        && snapshot.shadows_enabled
        && snapshot.ray_backend.uses_triangles()
        && (snapshot.direct_sun().is_some()
            || (c.max_local_lights > 0 && snapshot.lights.iter().any(|l| l.contact[0] > 0.0)))
}

pub(crate) fn needs_gi_proxies(snapshot: &RenderSnapshot) -> bool {
    use crate::debug_view::DebugView as V;
    let forced = matches!(
        snapshot.debug_view,
        V::GiProxy
            | V::RtTlasHeat
            | V::RtBlasHeat
            | V::RtTriangleHeat
            | V::RtTlasBounds
            | V::RtBlasBounds
            | V::Indirect
            | V::PathTrace
    ) || (!snapshot.probe_gi
        && matches!(
            snapshot.debug_view,
            V::Gi | V::GiHits | V::GiRays | V::GiScene
        ));
    needs_rtao(snapshot)
        || needs_contact_hybrid(snapshot)
        || (snapshot.gi_enabled && !snapshot.probe_gi)
        || snapshot.indirect_enabled
        || snapshot.ssr_enabled
        || forced
}

fn gi_key_mix(key: &mut u64, value: u64) {
    *key ^= value;
    *key = key.wrapping_mul(0x0000_0100_0000_01B3);
}

/// Ключ по всем полям, которые реально читает `build_gi_scene`. В частности,
/// model хэшируется каждый кадр: Play-motion не увеличивает scene_version.
pub(crate) fn gi_proxy_key(snapshot: &RenderSnapshot) -> u64 {
    let mut key = 0xCBF2_9CE4_8422_2325u64;
    gi_key_mix(&mut key, snapshot.scene_serial);
    let count = snapshot.instances.len();
    gi_key_mix(&mut key, count as u64);
    for instance in snapshot.instances.iter().take(count) {
        if instance.lod_fade < 0.
            || !instance.material.base_pass
            || (instance.sectioned && instance.section != 0)
        {
            continue;
        }
        gi_key_mix(&mut key, instance.mesh.0 as u64);
        for value in instance.model.to_cols_array() {
            gi_key_mix(&mut key, value.to_bits() as u64);
        }
        let material = &instance.material;
        gi_key_mix(&mut key, material.forward as u64);
        for value in [
            material.albedo.x,
            material.albedo.y,
            material.albedo.z,
            material.metalness,
            material.emissive_intensity,
            material.transmission,
            material.roughness,
            material.ior,
        ] {
            gi_key_mix(&mut key, value.to_bits() as u64);
        }
        if instance.mesh != MeshId::SPHERE {
            let asset = snapshot.meshes.asset(instance.mesh);
            gi_key_mix(&mut key, asset.generation);
            if !material.forward && super::terrain_sdf::terrain_name(&asset.name) {
                for value in [
                    instance.object_id,
                    instance.transparent as u64,
                    material.shader,
                    material.sg_params_key,
                    material.sg_statics_key,
                    material.tess.is_some() as u64,
                    (!instance.morph_weights.is_empty()) as u64,
                    instance.lod_override.unwrap_or(0) as u64,
                ] {
                    gi_key_mix(&mut key, value);
                }
            }
        }
    }
    key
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
/// k боксов подряд с тройкой материалов на каждый. Процедурная плоскость
/// (земля) — обычный OBB-прокси с эпсилон-толщиной по нулевым осям
/// (PROXY_MIN_EXTENT): вырожденный AABB дал бы сингулярную матрицу,
/// инверсия inf/NaN убила бы трассировку. Неявной плоскости y=0 больше
/// нет нигде — земля сцены покрывается своим инстансом, сдвинутая ниже
/// нуля земля работает как есть (бывший фантомный пол на y=0 мешал GI).
/// Forward-геометрия (листва, render_path=Forward, Э6 v2) — сферная секция:
/// bounds-сфера инстанса (центр AABB меша × модель, радиус = полудиагональ
/// AABB × макс. масштаб оси) вместо k-OBB/AABB — SSR эту геометрию всё равно
/// не видит (masked fill), сфера — дешёвое присутствие кроны для лучей.
/// Раскладка зеркалится в shaders/gi_trace.wgsl и shaders/proxies.wgsl.
#[cfg(test)]
pub(crate) fn build_gi_scene(snapshot: &RenderSnapshot) -> Vec<f32> {
    build_gi_scene_with_options(snapshot, bvh::ProxyBvhOptions::default()).0
}

pub(crate) fn build_gi_scene_with_options(
    snapshot: &RenderSnapshot,
    options: bvh::ProxyBvhOptions,
) -> (Vec<f32>, bvh::ProxyBvhStats, f32) {
    build_gi_scene_with_terrain(snapshot, options, None)
}

/// Typed terrain is part of the same arena and draw-time BVH, not a second renderer.
pub(super) fn build_gi_scene_with_terrain(
    snapshot: &RenderSnapshot,
    options: bvh::ProxyBvhOptions,
    terrain: Option<&super::terrain_sdf::Prepared>,
) -> (Vec<f32>, bvh::ProxyBvhStats, f32) {
    build_gi_proxy_sections(snapshot, options, terrain, true)
}

/// When `inline` is false the returned prefix/suffix omit the immutable SDF payload,
/// while all pointers address its final resident position. No CPU copy on material rebuild.
pub(super) fn build_gi_proxy_sections(
    snapshot: &RenderSnapshot,
    options: bvh::ProxyBvhOptions,
    terrain: Option<&super::terrain_sdf::Prepared>,
    inline: bool,
) -> (Vec<f32>, bvh::ProxyBvhStats, f32) {
    pack_gi_proxies(snapshot, options, terrain, inline, None)
}

/// Attribution is emitted exactly where geometry is emitted, including multiple tiles/OBBs per object.
/// Do not encode identity in material floats: scene object IDs occupy all 64 bits.
pub(super) fn pack_gi_proxies(
    snapshot: &RenderSnapshot,
    options: bvh::ProxyBvhOptions,
    terrain: Option<&super::terrain_sdf::Prepared>,
    inline: bool,
    object_ids: Option<&mut Vec<[u32; 2]>>,
) -> (Vec<f32>, bvh::ProxyBvhStats, f32) {
    pack_proxy_range(
        snapshot,
        options,
        terrain,
        inline,
        object_ids,
        0..snapshot.instances.len(),
        None,
        true,
    )
}

/// Populated only by a consumer retaining independent static and dynamic records.
#[derive(Default)]
pub(super) struct ProxyPackingMetadata {
    pub bounds: Vec<Aabb>,
    pub owners: Vec<usize>,
}

/// Restrict packing to the requested source slots. A dynamic update of one instance
/// reuses the canonical packer and all its format/geometry rules, not a second ABI.
pub(super) fn pack_proxy_range(
    snapshot: &RenderSnapshot,
    options: bvh::ProxyBvhOptions,
    terrain: Option<&super::terrain_sdf::Prepared>,
    inline: bool,
    mut object_ids: Option<&mut Vec<[u32; 2]>>,
    source_range: std::ops::Range<usize>,
    mut metadata: Option<&mut ProxyPackingMetadata>,
    build_hierarchy: bool,
) -> (Vec<f32>, bvh::ProxyBvhStats, f32) {
    let mut box_ids = Vec::new();
    let mut box_owners = Vec::new();
    let object_words = |id: u64| [id as u32, (id >> 32) as u32];
    // ID прокси — индекс его AABB в BVH и записи в упакованном буфере.
    // Держим отдельные списки AABB: сферы (включая Forward) идут перед
    // боксами независимо от порядка инстансов в снимке сцены.
    let mut spheres: Vec<[f32; 4]> = Vec::new();
    let mut sphere_mats: Vec<[f32; 4]> = Vec::new();
    let mut boxes: Vec<[f32; 4]> = Vec::new();
    let mut box_mats: Vec<[f32; 4]> = Vec::new();
    let mut sphere_aabbs: Vec<Aabb> = Vec::new();
    let mut box_aabbs: Vec<Aabb> = Vec::new();
    let mut typed_offsets: Vec<(usize, u32)> = Vec::new();

    // Материальная тройка прокси (webray-материалы, 2026-09-24):
    // [albedo, metal], [albedo·emissive, transmission], [roughness, ior, 0, 0]
    // (emissive = albedo × интенсивность, как пишет GBuffer-пасс).
    for instance_index in source_range.clone() {
        let inst = &snapshot.instances[instance_index];
        // Секции (41c): прокси — один на объект, дубли секций пропускаются.
        if inst.lod_fade < 0. || !inst.material.base_pass || (inst.sectioned && inst.section != 0) {
            continue;
        }
        if inst.mesh != MeshId::SPHERE {
            continue;
        }
        let [mat, em, ext] = proxy_material_words(inst);
        let c = (inst.model.w_axis).truncate();
        let r = inst.model.x_axis.length();
        spheres.push([c.x, c.y, c.z, r]);
        if let Some(v) = metadata.as_deref_mut() {
            v.owners.push(instance_index);
        }
        if let Some(v) = object_ids.as_deref_mut() {
            v.push(object_words(inst.object_id));
        }
        sphere_mats.push(mat);
        sphere_mats.push(em);
        sphere_mats.push(ext);
        sphere_aabbs.push(Aabb {
            min: [c.x - r, c.y - r, c.z - r],
            max: [c.x + r, c.y + r, c.z + r],
        });
    }

    for instance_index in source_range {
        let inst = &snapshot.instances[instance_index];
        // Секции (41c): прокси — один на объект, дубли секций пропускаются.
        if inst.lod_fade < 0. || !inst.material.base_pass || (inst.sectioned && inst.section != 0) {
            continue;
        }
        // Сферы — в сферный проход. Всё остальное (плоскость-земля, куб,
        // файловые меши) — OBB; у плоскости AABB нулевой толщины по y —
        // толщину даёт PROXY_MIN_EXTENT (иначе сингулярная инверсия).
        if inst.mesh == MeshId::SPHERE {
            continue;
        }
        let [mat, em, ext] = proxy_material_words(inst);
        // Э6 v2: forward-геометрия (листва, render_path=Forward) — не набор
        // k-OBB/AABB, а одна bounds-сфера в сферной секции (приём существующего
        // proxies.wgsl): крона окклюдирует GI/PT-лучи аналитической сферой.
        // SSR эту геометрию всё равно не видит (masked fill в gbuffer пишет
        // глубину без цвета), честный SSR-по-forward — дорогой; сфера в
        // прокси — дешёвое присутствие листвы для лучей (1 vec4 на инстанс
        // против 4+ на коробку, тест дешевле OBB).
        if inst.material.forward {
            let asset = snapshot.meshes.asset(inst.mesh);
            let c_local = (Vec3::from(asset.aabb_min) + Vec3::from(asset.aabb_max)) * 0.5;
            let r_local = (Vec3::from(asset.aabb_max) - Vec3::from(asset.aabb_min)).length() * 0.5;
            let center = inst.model.transform_point3(c_local);
            let scale_max = inst
                .model
                .x_axis
                .length()
                .max(inst.model.y_axis.length())
                .max(inst.model.z_axis.length());
            let r = r_local * scale_max;
            spheres.push([center.x, center.y, center.z, r]);
            if let Some(v) = metadata.as_deref_mut() {
                v.owners.push(instance_index);
            }
            if let Some(v) = object_ids.as_deref_mut() {
                v.push(object_words(inst.object_id));
            }
            sphere_mats.push(mat);
            sphere_mats.push(em);
            sphere_mats.push(ext);
            sphere_aabbs.push(Aabb {
                min: [center.x - r, center.y - r, center.z - r],
                max: [center.x + r, center.y + r, center.z + r],
            });
            continue;
        }
        let asset = snapshot.meshes.asset(inst.mesh);
        if let Some((prepared, tiles)) = terrain.and_then(|p| {
            p.owners
                .get(&(instance_index as u32))
                .map(|tiles| (p, tiles))
        }) {
            for &tile_index in tiles {
                let tile = &prepared.field.tiles[tile_index];
                typed_offsets.push((boxes.len() + 1, tile.start));
                boxes.extend([
                    [tile.min[0], tile.min[1], tile.min[2], -1.0],
                    [tile.max[0], tile.max[1], tile.max[2], 0.0],
                    [0.; 4],
                    [0.; 4],
                ]);
                box_aabbs.push(Aabb {
                    min: tile.min,
                    max: tile.max,
                });
                box_mats.extend([mat, em, ext]);
                if metadata.is_some() {
                    box_owners.push(instance_index);
                }
                if object_ids.is_some() {
                    box_ids.push(object_words(inst.object_id));
                }
            }
            continue;
        }
        // k-OBB прокси (из TriBvh меша): инстанс разворачивается в k коробок
        // вместо одной. Пустой список — fallback на единый AABB меша
        // (процедурные меши без BVH) — тот же объём, что и раньше.
        let single;
        let boxes_src: &[[f32; 6]] = if asset.obb_k.is_empty() {
            single = [[
                asset.aabb_min[0],
                asset.aabb_min[1],
                asset.aabb_min[2],
                asset.aabb_max[0],
                asset.aabb_max[1],
                asset.aabb_max[2],
            ]];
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
            // Минимальная толщина по оси: у плоских мешей (процедурная
            // плоскость-земля, панели) AABB нулевой толщины — scale 0 дал
            // бы сингулярную proxy_model и inf/NaN в буфере. Слэб в 1 мм
            // (локальных единиц меша) попадания лучей сверху/снизу не
            // меняет, а матрица остаётся обратимой.
            const PROXY_MIN_EXTENT: f32 = 1.0e-3;
            let size = Vec3::new(
                (b[3] - b[0]).max(PROXY_MIN_EXTENT),
                (b[4] - b[1]).max(PROXY_MIN_EXTENT),
                (b[5] - b[2]).max(PROXY_MIN_EXTENT),
            );
            let local = Mat4::from_scale_rotation_translation(
                size,
                glam::Quat::IDENTITY,
                Vec3::new(
                    (b[0] + b[3]) * 0.5,
                    (b[1] + b[4]) * 0.5,
                    (b[2] + b[5]) * 0.5,
                ),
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
            if metadata.is_some() {
                box_owners.push(instance_index);
            }
            if object_ids.is_some() {
                box_ids.push(object_words(inst.object_id));
            }
            box_aabbs.push(aabb);
        }
    }

    if let Some(v) = object_ids {
        v.append(&mut box_ids);
    }
    let mut aabbs = sphere_aabbs;
    aabbs.extend(box_aabbs);
    let start = std::time::Instant::now();
    let tree = if !build_hierarchy {
        bvh::FlatBvh {
            nodes: Vec::new(),
            stats: Default::default(),
        }
    } else if options == bvh::ProxyBvhOptions::default() {
        bvh::build(&aabbs)
    } else {
        bvh::build_proxy_with_sphere_prefix(&aabbs, options, spheres.len())
    };
    let bvh_ms = start.elapsed().as_secs_f32() * 1000.0;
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
    let payload_base = 1 + spheres.len() + boxes.len() + tree.nodes.len();
    for (index, relative) in typed_offsets {
        boxes[index][3] = (payload_base + relative as usize) as f32;
    }
    v.extend(boxes.iter().flat_map(|b| b.iter().copied()));
    v.extend(tree.nodes.iter().flat_map(|n| n.iter().copied()));
    if let Some(p) = terrain.filter(|_| inline) {
        v.extend_from_slice(p.field.words.as_flattened());
    }
    v[3] = (payload_base + terrain.map_or(0, |p| p.field.words.len())) as f32;
    v.extend(
        sphere_mats
            .iter()
            .chain(box_mats.iter())
            .flat_map(|m| m.iter().copied()),
    );
    if let Some(meta) = metadata {
        meta.bounds = aabbs;
        meta.owners.append(&mut box_owners);
    }
    (v, tree.stats, bvh_ms)
}

pub(super) fn proxy_material_words(inst: &InstanceSnapshot) -> [[f32; 4]; 3] {
    [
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
    ]
}

/// Отбор огней в атлас точечных теней (38d): отмеченные cast_shadows,
/// ближайшие к камере, стабильная сортировка по (дистанция, индекс) —
/// границы капа не мигают при равных дистанциях. Вызывается дважды за кадр
/// (упаковка юниформа света и CPU-запись граней) — чистая и дешёвая.
pub(crate) fn point_shadow_selection(snapshot: &RenderSnapshot) -> Vec<usize> {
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

/// Сетка кластеров света (фаза 3, приём Bevy): счётчик + до
/// [`crate::resources::CLUSTER_LIST_CAP`] индексов на кластер.
///
/// ВАЖНО: экранная граница — проекция всей СФЕРЫ, а не центра с
/// радиусом r/depth. Для близкого к камере источника такая линейная
/// оценка обрезала свет горизонтальной/вертикальной полосой; ошибка
/// видна даже в debug Light Complexity, до расчёта теней и GI.
/// Для перспективы берём настоящие касательные к сфере в XZ/YZ:
/// (d²-r²)·q² - 2·c·d·q + (c²-r²) = 0, q = coord / depth.
/// Это консервативный AABB всей видимой сферы в экранных координатах.
/// Если d<=r, экстремальные углы не ограничены: используем весь экран.
/// Ортографическая камера проецирует радиус линейно.
pub(crate) fn build_light_clusters(snapshot: &RenderSnapshot) -> Vec<u32> {
    build_light_clusters_for_camera(&snapshot.camera, &snapshot.lights)
}

pub(crate) fn build_light_clusters_for_camera(
    cam: &crate::snapshot::CameraSnapshot,
    lights: &[crate::snapshot::LightSnapshot],
) -> Vec<u32> {
    let mut clusters =
        vec![0u32; (CLUSTER_TILES * CLUSTER_TILES * CLUSTER_SLICES * CLUSTER_STRIDE) as usize];
    let near = cam.near;
    let far = cam.far;
    let proj = cam.proj;

    for (i, light) in lights.iter().enumerate().take(MAX_POINT_LIGHTS) {
        let view = cam.view.transform_point3(light.position);
        let d = -view.z;
        let r = light.radius;
        if !d.is_finite() || !r.is_finite() || r <= 0.0 {
            continue;
        }
        // Сфера полностью вне near/far камеры.
        if d + r < near || d - r > far {
            continue;
        }

        // NDC AABB; оставляем запас точности за счёт floor/ceil по тайлам.
        let (ndc_lo, ndc_hi) = if proj.w_axis.w.abs() > 0.5 {
            // Ортографическая проекция: центр ± мировой радиус в каждой оси.
            let center = proj * view.extend(1.0);
            let xy = center.truncate().truncate() / center.w;
            let extent = glam::Vec2::new(proj.x_axis.x.abs(), proj.y_axis.y.abs()) * r;
            (xy - extent, xy + extent)
        } else {
            let den = d * d - r * r;
            if d <= r || den <= 1e-6 * (d * d).max(1.0) {
                // Сфера пересекает плоскость камеры: нельзя обрезать
                // её проекцию по центру или сечению на near-плоскости.
                (glam::Vec2::splat(-1.0), glam::Vec2::ONE)
            } else {
                let sx = (d * d + view.x * view.x - r * r).sqrt();
                let sy = (d * d + view.y * view.y - r * r).sqrt();
                let slope_x = ((view.x * d - r * sx) / den, (view.x * d + r * sx) / den);
                let slope_y = ((view.y * d - r * sy) / den, (view.y * d + r * sy) / den);
                // proj.z_axis.xy = сдвиг проекционного центра (lens shift).
                let x0 = proj.x_axis.x * slope_x.0 - proj.z_axis.x;
                let x1 = proj.x_axis.x * slope_x.1 - proj.z_axis.x;
                let y0 = proj.y_axis.y * slope_y.0 - proj.z_axis.y;
                let y1 = proj.y_axis.y * slope_y.1 - proj.z_axis.y;
                (
                    glam::Vec2::new(x0.min(x1), y0.min(y1)),
                    glam::Vec2::new(x0.max(x1), y0.max(y1)),
                )
            }
        };
        // NDC Y направлена вверх, текстурная V — вниз.
        let uv_lo = glam::Vec2::new(0.5 + 0.5 * ndc_lo.x, 0.5 - 0.5 * ndc_hi.y);
        let uv_hi = glam::Vec2::new(0.5 + 0.5 * ndc_hi.x, 0.5 - 0.5 * ndc_lo.y);
        if !uv_lo.is_finite()
            || !uv_hi.is_finite()
            || uv_lo.x > 1.0
            || uv_lo.y > 1.0
            || uv_hi.x < 0.0
            || uv_hi.y < 0.0
        {
            continue;
        }

        let x0 = (uv_lo.x * CLUSTER_TILES as f32)
            .floor()
            .clamp(0.0, (CLUSTER_TILES - 1) as f32) as u32;
        let x1 = (uv_hi.x * CLUSTER_TILES as f32)
            .ceil()
            .clamp(0.0, (CLUSTER_TILES - 1) as f32) as u32;
        let y0 = (uv_lo.y * CLUSTER_TILES as f32)
            .floor()
            .clamp(0.0, (CLUSTER_TILES - 1) as f32) as u32;
        let y1 = (uv_hi.y * CLUSTER_TILES as f32)
            .ceil()
            .clamp(0.0, (CLUSTER_TILES - 1) as f32) as u32;

        // Слайсы линейной view-глубины совпадают с выборкой в
        // shading.wgsl, contact_lighting.wgsl и debug Light Complexity.
        let nd = (d - near) / (far - near);
        let nd_r = r / (far - near);
        let s0 = ((nd - nd_r) * CLUSTER_SLICES as f32)
            .floor()
            .clamp(0.0, (CLUSTER_SLICES - 1) as f32) as u32;
        let s1 = ((nd + nd_r) * CLUSTER_SLICES as f32)
            .ceil()
            .clamp(0.0, (CLUSTER_SLICES - 1) as f32) as u32;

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

/// Camera for a single cubemap face. Its horizontally reflected projection
/// matches native cube addressing and the offscreen depth-writing forward shaders.
pub(crate) fn probe_face_camera(
    position: glam::Vec3,
    face: usize,
    far: f32,
) -> crate::snapshot::CameraSnapshot {
    // Up = направление «вверх текстуры» (−∂f/∂v таблицы cube_dir): v у
    // WebGPU-текстур растёт ВНИЗ, поэтому отличается от классической
    // GL-таблицы (0,±1,0) — тест ниже ловит рассинхрон.
    let (dir, up) = match face {
        0 => (glam::Vec3::X, glam::Vec3::Y),
        1 => (-glam::Vec3::X, glam::Vec3::Y),
        2 => (glam::Vec3::Y, -glam::Vec3::Z),
        3 => (-glam::Vec3::Y, glam::Vec3::Z),
        4 => (glam::Vec3::Z, glam::Vec3::Y),
        _ => (-glam::Vec3::Z, glam::Vec3::Y),
    };
    let view = Mat4::look_at_rh(position, position + dir, up);
    let inv_view = view.inverse();
    let proj = glam::camera::rh::proj::directx::perspective(
        90f32.to_radians(),
        1.0,
        crate::resources::PROBE_CAPTURE_NEAR,
        far.max(crate::resources::PROBE_CAPTURE_NEAR + 1.0),
    );
    // Match cube addressing directly while reusing the mirrored, depth-writing
    // offscreen forward pipelines. The face copy no longer flips a second time.
    let proj = Mat4::from_scale(glam::vec3(-1., 1., 1.)) * proj;
    let view_proj = proj * view;
    crate::snapshot::CameraSnapshot {
        position,
        view,
        inv_view,
        proj,
        view_proj,
        inv_view_proj: view_proj.inverse(),
        near: crate::resources::PROBE_CAPTURE_NEAR,
        far: far.max(crate::resources::PROBE_CAPTURE_NEAR + 1.0),
    }
}

fn planar_unit_normal(normal: glam::Vec3) -> glam::Vec3 {
    if normal.is_finite() && normal.length_squared() > 1e-6 {
        normal.normalize()
    } else {
        glam::Vec3::Y
    }
}

/// A perspective eye on the mirror or orthographic rays parallel to it see
/// only a line. An oblique clip matrix would be singular and cannot locate a
/// reflected texel. Keep the camera finite and return zero sampling weight.
pub(crate) fn planar_projection_sampleable(
    cam: &crate::snapshot::CameraSnapshot,
    normal: glam::Vec3,
    offset: f32,
) -> bool {
    if !offset.is_finite() {
        return false;
    }
    let n = planar_unit_normal(normal);
    if cam.proj.w_axis.w == 0.0 {
        let uncertainty = (n.abs().dot(cam.position.abs()) + offset.abs()) * (4.0 * f32::EPSILON);
        (n.dot(cam.position) - offset).abs() > uncertainty.max(1e-6)
    } else {
        n.dot(cam.inv_view.z_axis.truncate()).abs() > 1e-6
    }
}

/// Reflect the view about normalize(normal)·world = offset. Retain the source
/// lens: planar resolution is a sampling-density choice, not a change of FOV.
/// An oblique near plane is only needed for rasterization, not for CSM fitting.
pub(crate) fn mirror_camera(
    cam: &crate::snapshot::CameraSnapshot,
    normal: glam::Vec3,
    offset: f32,
    oblique: bool,
) -> crate::snapshot::CameraSnapshot {
    // Фолбэк к воде по умолчанию: нулевая/не-конечная нормаль (UI-поле)
    // иначе дала бы NaN во все матрицы.
    let n = planar_unit_normal(normal);
    let observable = oblique && planar_projection_sampleable(cam, normal, offset);
    let offset = if offset.is_finite() { offset } else { 0.0 };
    // R = I − 2nnᵀ (линейная часть) + 2·offset·n (перенос), всё в col-major
    // колонках: колонки outer-продуктов n·nᵢ.
    let outer = glam::Mat3::from_cols(n * n.x, n * n.y, n * n.z);
    let lin = glam::Mat3::IDENTITY - 2.0 * outer;
    let r = Mat4::from_cols(
        lin.x_axis.extend(0.0),
        lin.y_axis.extend(0.0),
        lin.z_axis.extend(0.0),
        (n * (2.0 * offset)).extend(1.0),
    );
    let view = cam.view * r;
    let inv_view = r * cam.inv_view;
    let proj = if observable {
        oblique_near_plane(cam.proj, &view, cam.position, n, offset)
    } else {
        cam.proj
    };
    let view_proj = proj * view;
    crate::snapshot::CameraSnapshot {
        position: r.transform_point3(cam.position),
        view,
        inv_view,
        proj,
        view_proj,
        inv_view_proj: view_proj.inverse(),
        near: cam.near,
        far: cam.far,
    }
}

/// Make the retained world half-space the near plane (WebGPU z in [0,1]).
/// Replace only the projected Z row; X/Y/W, hence the lens projection of
/// the reflected point, are unchanged. Bound the depth scale over the view
/// using corner rays at infinity for perspective, finite corners for ortho.
fn oblique_near_plane(
    proj: Mat4,
    view: &Mat4,
    cam_pos: glam::Vec3,
    normal: glam::Vec3,
    offset: f32,
) -> Mat4 {
    // Сторона главной камеры: C·p > 0 на kept side (там, откуда плоскость
    // и её отражение видны).
    let side = if normal.dot(cam_pos) >= offset {
        1.0
    } else {
        -1.0
    };
    let c_world = (normal * side).extend(-side * offset);
    let c = view.inverse().transpose() * c_world;
    let c = c / c.truncate().length();
    // In homogeneous clip space the signed plane distance per clip.w is
    // linear, hence it reaches its maximum at a corner. Unprojecting corners
    // includes asymmetric lens shifts and orthographic translation.
    let inv_proj = proj.inverse();
    let perspective = proj.w_axis.w == 0.0;
    let mut max_ratio = 0.0f32;
    for x in [-1.0, 1.0] {
        for y in [-1.0, 1.0] {
            let far = inv_proj * glam::vec4(x, y, 1.0, 1.0);
            if perspective {
                // Extend the corner ray to infinity. The reflected eye lies
                // on the discarded side, so all nearer points have no larger
                // ratio. Unlike division by far.w this is safe at infinite far.
                max_ratio = max_ratio.max(c.truncate().dot(far.truncate()));
            } else {
                let near = inv_proj * glam::vec4(x, y, 0.0, 1.0);
                max_ratio = max_ratio.max(c.dot(near)).max(c.dot(far));
            }
        }
    }
    let k = if max_ratio > 1e-6 {
        1.0 / max_ratio
    } else {
        1.0
    };
    // Строка clip-z := k·C: clip.z = Σⱼ M[2][j]·p[j], элемент строки j —
    // это .z-компонента колонки j (glam хранит колонки). x/y/w не тронуты —
    // uv-тождественность mirror_vp·(R·p) == main_vp·p цела.
    let mut proj = proj;
    proj.x_axis.z = k * c.x;
    proj.y_axis.z = k * c.y;
    proj.z_axis.z = k * c.z;
    proj.w_axis.z = k * c.w;
    proj
}

#[cfg(test)]
mod planar_tests {
    use super::*;

    fn test_cam() -> crate::snapshot::CameraSnapshot {
        let pos = glam::vec3(2.0, 5.0, 3.0);
        let view = Mat4::look_at_rh(pos, glam::vec3(0.0, 0.5, 0.0), glam::Vec3::Y);
        // Форма проекции — та же, что в production (camera.rs): directx::
        // perspective (forward-z [0,1]), не reverse-z.
        let proj = glam::camera::rh::proj::directx::perspective(1.1, 16.0 / 9.0, 0.1, 500.0);
        let view_proj = proj * view;
        crate::snapshot::CameraSnapshot {
            position: pos,
            inv_view: view.inverse(),
            view,
            proj,
            view_proj,
            inv_view_proj: view_proj.inverse(),
            near: 0.1,
            far: 500.0,
        }
    }

    /// Камера под плоскостью (главная): kept side обращён вниз.
    fn test_cam_below() -> crate::snapshot::CameraSnapshot {
        let pos = glam::vec3(2.0, -2.0, 3.0);
        let view = Mat4::look_at_rh(pos, glam::vec3(0.0, 0.5, 0.0), glam::Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(1.1, 16.0 / 9.0, 0.1, 500.0);
        let view_proj = proj * view;
        crate::snapshot::CameraSnapshot {
            position: pos,
            inv_view: view.inverse(),
            view,
            proj,
            view_proj,
            inv_view_proj: view_proj.inverse(),
            near: 0.1,
            far: 500.0,
        }
    }

    /// ndc z точки мира зеркальной камерой.
    fn mirror_ndc_z(m: &crate::snapshot::CameraSnapshot, p: glam::Vec3) -> (f32, f32) {
        let c = m.view_proj * p.extend(1.0);
        (c.z / c.w, c.w)
    }

    /// Камера грани пробы согласована с таблицей cube_dir probe_prefilter
    /// including orientation away from the face center.
    #[test]
    fn probe_face_camera_matches_cube_dir() {
        // Та же таблица, что в probe_prefilter.wgsl.
        let cube_dir = |face: u32, f: glam::Vec2| -> glam::Vec3 {
            match face {
                0 => glam::vec3(1.0, -f.y, -f.x),
                1 => glam::vec3(-1.0, -f.y, f.x),
                2 => glam::vec3(f.x, 1.0, f.y),
                3 => glam::vec3(f.x, -1.0, -f.y),
                4 => glam::vec3(f.x, -f.y, 1.0),
                _ => glam::vec3(-f.x, -f.y, -1.0),
            }
        };
        let pos = glam::vec3(3.0, 1.5, -2.0);
        for face in 0..6usize {
            let cam = probe_face_camera(pos, face, 100.0);
            for (u, v) in [(-0.6f32, -0.4f32), (0.0, 0.0), (0.5, 0.7), (0.9, -0.9)] {
                let f = glam::vec2(u, v);
                let world = pos + cube_dir(face as u32, f).normalize();
                let c = cam.view_proj * world.extend(1.0);
                assert!(c.w > 0.0, "face {face}: точка за камерой");
                // Cube orientation is already in the capture projection.
                let got = glam::vec2(0.5 + c.x / c.w * 0.5, 0.5 - c.y / c.w * 0.5) * 2.0
                    - glam::Vec2::ONE;
                assert!(
                    (got - f).length() < 2e-3,
                    "face {face} uv {f:?}: проекция {got:?}"
                );
            }
        }
    }

    #[test]
    fn mirror_camera_reflects_position_about_plane() {
        let m = mirror_camera(&test_cam(), glam::Vec3::Y, 1.0, true);
        assert!((m.position.y - (2.0 * 1.0 - 5.0)).abs() < 1e-5);
        assert!((m.position.x - 2.0).abs() < 1e-5);
        assert!((m.position.z - 3.0).abs() < 1e-5);
    }

    #[test]
    fn mirror_camera_planar_identity() {
        // Планарная тождественность: точка и её отражение о плоскость
        // проецируются в ОДНУ uv у главной и зеркальной камер — так нода
        // воды получает цвет поверхностной точки из зеркального кадра.
        let cam = test_cam();
        let h = 1.0;
        let m = mirror_camera(&cam, glam::Vec3::Y, h, true);
        let p = glam::vec4(4.0, 2.7, -2.0, 1.0);
        let p_reflected = glam::vec4(p.x, 2.0 * h - p.y, p.z, 1.0);
        let uv = |vp: &Mat4, q: glam::Vec4| {
            let c = *vp * q;
            glam::vec2(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5)
        };
        let a = uv(&cam.view_proj, p);
        let b = uv(&m.view_proj, p_reflected);
        let ca = cam.view_proj * p;
        let cb = m.view_proj * p_reflected;
        eprintln!("main ndc=({},{}) w={}", ca.x / ca.w, ca.y / ca.w, ca.w);
        eprintln!("mirror ndc=({},{}) w={}", cb.x / cb.w, cb.y / cb.w, cb.w);
        assert!((a - b).length() < 1e-3, "uv {a:?} vs {b:?}");
        // Точка на плоскости у зеркала в поле зрения (w > 0) — край воды
        // виден зеркалу без разрыва.
        let on_plane = m.view_proj * glam::vec4(4.0, h, -2.0, 1.0);
        assert!(on_plane.w > 0.0);
    }

    #[test]
    fn planar_mirror_preserves_source_lens_and_clips_both_sides() {
        let mut shifted = Mat4::perspective_rh(1.05, 1.6, 0.1, 500.0);
        shifted.z_axis.x = 0.19;
        shifted.z_axis.y = -0.23;
        for proj in [
            shifted,
            Mat4::orthographic_rh(-7.0, 5.0, -4.0, 3.0, 0.1, 500.0),
        ] {
            for mut cam in [test_cam(), test_cam_below()] {
                cam.proj = proj;
                cam.view_proj = proj * cam.view;
                cam.inv_view_proj = cam.view_proj.inverse();
                let plain = mirror_camera(&cam, glam::Vec3::Y, 1.0, false);
                assert!(
                    plain.proj.abs_diff_eq(proj, 1e-6),
                    "CSM fit must retain the source lens"
                );
                let mirrored = mirror_camera(&cam, glam::Vec3::Y, 1.0, true);
                let virtual_point = glam::vec4(0.7, 2.4, -2.0, 1.0);
                let point = glam::vec4(0.7, 2.0 - virtual_point.y, -2.0, 1.0);
                let actual = mirrored.view_proj * point;
                let wanted = cam.view_proj * virtual_point;
                for comp in [0, 1, 3] {
                    assert!((actual[comp] - wanted[comp]).abs() < 2e-5);
                }
                let near = glam::vec3(0., 1., 0.);
                let toward = glam::Vec3::Y * (cam.position.y - 1.0).signum();
                let (on, _) = mirror_ndc_z(&mirrored, near);
                let (kept, _) = mirror_ndc_z(&mirrored, near + toward);
                let (cut, _) = mirror_ndc_z(&mirrored, near - toward);
                assert!(on.abs() < 2e-5 && kept > 0. && kept <= 1. && cut < 0.);
                // The original frustum's far corners must not be clipped early.
                for x in [-1., 1.] {
                    for y in [-1., 1.] {
                        let corner = proj.inverse() * glam::vec4(x, y, 1., 1.);
                        let clip = mirrored.proj * corner;
                        assert!(clip.z / clip.w <= 1.0001, "premature far clip {clip:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn planar_edge_on_projection_is_finite_and_not_sampleable() {
        let mut cam = test_cam();
        let plane_normal = glam::Vec3::Y;
        let eye_height = cam.position.y;
        for (perspective, offset, normal) in [
            (true, eye_height, plane_normal),
            (false, 0.0, cam.inv_view.x_axis.truncate().normalize()),
        ] {
            if !perspective {
                cam.proj = Mat4::orthographic_rh(-7., 7., -4., 4., 0.1, 100.);
            }
            assert!(!planar_projection_sampleable(&cam, normal, offset));
            let m = mirror_camera(&cam, normal, offset, true);
            assert!(m.inv_view_proj.is_finite() && m.proj == cam.proj);
        }
    }

    #[test]
    fn mirror_camera_flips_handedness() {
        // W' = R·W несобственная: det меняет знак — обмотка треугольников
        // переворачивается, проход отражения рисует пайплайнами с
        // перевёрнутым cull_mode (зафиксировано в passes/planar.rs).
        let cam = test_cam();
        let m = mirror_camera(&cam, glam::Vec3::Y, 0.0, true);
        let d0 = cam.view.determinant().signum();
        let d1 = m.view.determinant().signum();
        assert_ne!(d0, d1);
    }

    #[test]
    fn mirror_camera_symmetric_distance() {
        // Позиция симметрична о плоскость: y' = 2h − y.
        let cam = test_cam();
        let m = mirror_camera(&cam, glam::Vec3::Y, 2.0, true);
        assert!((m.position.y + cam.position.y - 4.0).abs() < 1e-5);
    }

    // ── Oblique near-plane (Этап 7) ──

    #[test]
    fn mirror_camera_oblique_plane_is_near() {
        // Точка на плоскости → ndc z = 0 (near, forward-z): край воды виден
        // зеркалу без разрыва. w > 0 — точка перед зеркальной камерой.
        let m = mirror_camera(&test_cam(), glam::Vec3::Y, 1.0, true);
        let (z, w) = mirror_ndc_z(&m, glam::vec3(4.0, 1.0, -2.0));
        assert!(w > 0.0, "точка на плоскости позади зеркала");
        assert!(z.abs() < 1e-4, "ndc z точки на плоскости: {z}");
    }

    #[test]
    fn mirror_camera_oblique_clips_below_plane() {
        // Геометрия под водой (между зеркальной камерой и плоскостью) даёт
        // ndc z < 0 — растеризатор отсекает её целиком, фрагментный discard
        // mesh_forward больше не нужен.
        let m = mirror_camera(&test_cam(), glam::Vec3::Y, 1.0, true);
        let (z, w) = mirror_ndc_z(&m, glam::vec3(1.0, 0.5, 1.0));
        assert!(w > 0.0, "точка ниже плоскости позади зеркала");
        assert!(z < -1e-4, "ndc z точки ниже плоскости: {z}");
    }

    #[test]
    fn mirror_camera_oblique_keeps_visible_range() {
        // Над плоскостью ndc z в [0, 1]: у поверхности воды ≈ 0 (near),
        // с ростом высоты/дальности растёт к far, но не перескакивает его.
        // Точки строим вдоль оси взгляда самого зеркала (до и после пересечения
        // плоскости) и с латеральным смещением.
        let m = mirror_camera(&test_cam(), glam::Vec3::Y, 1.0, true);
        let fwd = (m.inv_view * glam::vec3(0.0, 0.0, -1.0).extend(0.0))
            .truncate()
            .normalize();
        let right = (m.inv_view * glam::vec3(1.0, 0.0, 0.0).extend(0.0))
            .truncate()
            .normalize();
        let mut kept = vec![glam::vec3(1.0, 3.0, 1.0), glam::vec3(1.0, 30.0, 1.0)];
        for t in [6.0f32, 10.0, 50.0] {
            kept.push(m.position + fwd * t);
            kept.push(m.position + fwd * t + right * 3.0);
        }
        for p in kept {
            assert!(p.y > 1.0, "фикстура ниже плоскости: {p:?}");
            let (z, w) = mirror_ndc_z(&m, p);
            assert!(w > 0.0, "точка {p:?} позади зеркала");
            assert!((0.0..=1.0).contains(&z), "точка {p:?}: ndc z {z}");
        }
        // До пересечения плоскости (под водой) тот же луч клипается.
        let (z, w) = mirror_ndc_z(&m, m.position + fwd * 2.0);
        assert!(w > 0.0);
        assert!(z < -1e-4, "под плоскостью: ndc z {z}");
    }

    #[test]
    fn mirror_camera_oblique_corner_rays_never_pass_far() {
        // Kiss-инвариант: ни один луч фрустума (включая дальние углы) не
        // отображается за far (ndc z ≤ 1), а лучи, вышедшие над плоскостью,
        // не проваливаются под 0. max(n·u) на выпуклой оболочке лучей —
        // в углу, поэтому перебор углов исчерпывающий.
        let m = mirror_camera(&test_cam(), glam::Vec3::Y, 1.0, true);
        let fx = m.proj.x_axis.x;
        let fy = m.proj.y_axis.y;
        for sx in [-1.0f32, 1.0] {
            for sy in [-1.0f32, 1.0] {
                let d = glam::vec3(sx / fx, sy / fy, -1.0);
                let world_d = (m.inv_view * d.extend(0.0)).truncate().normalize();
                for t in [0.5f32, 1.0, 10.0, 100.0, 10_000.0] {
                    let p = m.position + world_d * t;
                    let (z, w) = mirror_ndc_z(&m, p);
                    if w <= 0.0 {
                        continue; // позади зеркальной камеры — не raster case
                    }
                    assert!(z <= 1.0 + 1e-4, "угол ({sx},{sy}) t={t}: ndc z {z} за far");
                    if p.y > 1.0 {
                        assert!(
                            z >= -1e-4,
                            "угол ({sx},{sy}) t={t}: ndc z {z} < 0 над плоскостью"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn mirror_camera_oblique_camera_below_plane_flips_kept_side() {
        // Главная камера под водой: нормаль oblique обращена к ней, клип
        // работает зеркально — над плоскостью отсекается, под ней видно.
        let m = mirror_camera(&test_cam_below(), glam::Vec3::Y, 1.0, true);
        let (z_above, w_above) = mirror_ndc_z(&m, glam::vec3(1.0, 3.0, 1.0));
        assert!(w_above > 0.0);
        assert!(
            z_above < -1e-4,
            "над плоскостью должно клипаться: {z_above}"
        );
        let (z_below, w_below) = mirror_ndc_z(&m, glam::vec3(1.0, 0.5, 1.0));
        assert!(w_below > 0.0);
        assert!(
            (0.0..=1.0).contains(&z_below),
            "под плоскостью: ndc z {z_below}"
        );
    }

    // ── Произвольная ориентация плоскости (Э3 плана снятия ограничений) ──

    /// Камера на стороне −z (за «стеной» z = 2): kept side обращён в +z.
    fn test_cam_behind_wall() -> crate::snapshot::CameraSnapshot {
        let pos = glam::vec3(2.0, 5.0, 1.0);
        let view = Mat4::look_at_rh(pos, glam::vec3(0.0, 0.5, 4.0), glam::Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(1.1, 16.0 / 9.0, 0.1, 500.0);
        let view_proj = proj * view;
        crate::snapshot::CameraSnapshot {
            position: pos,
            inv_view: view.inverse(),
            view,
            proj,
            view_proj,
            inv_view_proj: view_proj.inverse(),
            near: 0.1,
            far: 500.0,
        }
    }

    #[test]
    fn mirror_camera_reflects_position_arbitrary_plane() {
        // «Стена» z = 2 (normal +z): отражение позиции (2,5,3) → (2,5,1).
        let m = mirror_camera(&test_cam(), glam::vec3(0.0, 0.0, 1.0), 2.0, true);
        assert!((m.position - glam::vec3(2.0, 5.0, 1.0)).length() < 1e-5);
    }

    #[test]
    fn mirror_camera_planar_identity_tilted_plane() {
        // Тождественность uv держится для наклонной плоскости: точка и её
        // отражение проецируются в одну uv главной и зеркальной камер.
        let cam = test_cam();
        let n = glam::vec3(0.0, 1.0, 1.0).normalize();
        let d = 1.0;
        let m = mirror_camera(&cam, n, d, true);
        let p = glam::vec3(4.0, 2.7, -2.0);
        // R(p) = p − 2(n·p − d)n.
        let p_reflected = p - n * (2.0 * (n.dot(p) - d));
        let uv = |vp: &Mat4, q: glam::Vec3| {
            let c = *vp * q.extend(1.0);
            glam::vec2(c.x / c.w * 0.5 + 0.5, 0.5 - c.y / c.w * 0.5)
        };
        let a = uv(&cam.view_proj, p);
        let b = uv(&m.view_proj, p_reflected);
        assert!((a - b).length() < 1e-3, "uv {a:?} vs {b:?}");
        // Точка на наклонной плоскости у зеркала видна без разрыва.
        let on_plane = cam.position - n * (n.dot(cam.position) - d);
        let c = m.view_proj * on_plane.extend(1.0);
        assert!(c.w > 0.0, "точка на плоскости позади зеркала");
        assert!((c.z / c.w).abs() < 1e-3, "ndc z точки на плоскости");
    }

    #[test]
    fn mirror_camera_oblique_vertical_plane() {
        // Стена z = 2, главная камера с стороны z > 2: геометрия за стеной
        // клипается, геометрия по сторону камеры видна — перенос oblique
        // клипа с горизонтали на произвольную плоскость.
        let m = mirror_camera(&test_cam(), glam::vec3(0.0, 0.0, 1.0), 2.0, true);
        let (z_on, w_on) = mirror_ndc_z(&m, glam::vec3(1.0, 3.0, 2.0));
        assert!(w_on > 0.0, "точка на стене позади зеркала");
        assert!(z_on.abs() < 1e-4, "ndc z точки на стене: {z_on}");
        let (z_behind, w_behind) = mirror_ndc_z(&m, glam::vec3(1.0, 3.0, 1.0));
        assert!(w_behind > 0.0, "точка за стеной позади зеркала");
        assert!(z_behind < -1e-4, "ndc z точки за стеной: {z_behind}");
        let (z_front, w_front) = mirror_ndc_z(&m, glam::vec3(1.0, 3.0, 4.0));
        assert!(w_front > 0.0, "точка по сторону камеры позади зеркала");
        assert!(
            (0.0..=1.0).contains(&z_front),
            "ndc z точки по сторону камеры: {z_front}"
        );
        // Камера за стеной: kept side переворачивается (как «под водой»).
        let mb = mirror_camera(
            &test_cam_behind_wall(),
            glam::vec3(0.0, 0.0, 1.0),
            2.0,
            true,
        );
        let (z_front2, w_front2) = mirror_ndc_z(&mb, glam::vec3(1.0, 3.0, 4.0));
        assert!(w_front2 > 0.0);
        assert!(
            z_front2 < -1e-4,
            "за стеной kept side должен клипаться: {z_front2}"
        );
        let (z_behind2, w_behind2) = mirror_ndc_z(&mb, glam::vec3(1.0, 3.0, 1.0));
        assert!(w_behind2 > 0.0);
        assert!(
            (0.0..=1.0).contains(&z_behind2),
            "по сторону камеры за стеной: ndc z {z_behind2}"
        );
    }

    #[test]
    fn mirror_camera_non_unit_normal_matches_unit() {
        // Неединичная нормаль (поле UI) нормируется: матрицы совпадают с
        // единичной нормалью той же плоскости бит-в-бит.
        let cam = test_cam();
        let a = mirror_camera(&cam, glam::vec3(0.0, 3.0, 0.0), 1.0, true);
        let b = mirror_camera(&cam, glam::Vec3::Y, 1.0, true);
        for i in 0..16 {
            assert_eq!(
                a.view_proj.to_cols_array()[i],
                b.view_proj.to_cols_array()[i],
                "view_proj[{i}]"
            );
        }
    }
}
