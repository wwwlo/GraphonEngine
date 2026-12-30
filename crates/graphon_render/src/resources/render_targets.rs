//! RenderTargets: цветные/depth-таргеты кадра и их пересоздание при ресайзе (этап R2: механический вынос из resources.rs без изменения логики).
use super::directional_sh::DirectionalShResources;
use super::*;

/// Таргет с мип-цепочкой: базовое вью на ВСЮ цепочку (сэмплинг с LOD —
/// textureNumLevels должен видеть все уровни) + отдельные вью на каждый
/// уровень (индекс = уровень; рендер-блиты даунсэмпла пишут в них).
/// Уровней floor(log2(min(w,h)))+1, минимум 1. Usage — как у rt_texture
/// (RENDER_ATTACHMENT | TEXTURE_BINDING) + extra: мипы пишутся рендер-блитом
/// из предыдущего уровня (пасс mip_blit), storage не нужен — любой формат
/// LightBuffer (включая 10-битный) остаётся доступен.
pub(crate) fn rt_texture_mips(
    device: &Device,
    label: &str,
    format: TextureFormat,
    size: (u32, u32),
    extra_usage: TextureUsages,
) -> (Texture, TextureView, Vec<TextureView>) {
    let levels = (u32::BITS - (size.0.min(size.1).max(1) - 1).leading_zeros()).max(1);
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: size.0.max(1),
            height: size.1.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | extra_usage,
        view_formats: &[],
    });
    let base = texture.create_view(&TextureViewDescriptor::default());
    let views = (0..levels)
        .map(|l| {
            texture.create_view(&TextureViewDescriptor {
                label: Some(label),
                format: Some(format),
                dimension: Some(TextureViewDimension::D2),
                usage: None,
                base_mip_level: l,
                mip_level_count: Some(1),
                ..Default::default()
            })
        })
        .collect();
    (texture, base, views)
}

/// Independent attachments for exact color/motion replay in Sorted ZWrite.
pub(crate) struct GlassForwardDepth {
    pub color: TextureView,
    pub color_tex: Texture,
    pub motion: TextureView,
    pub motion_tex: Texture,
}

/// Цветные/depth таргеты кадра (пересоздаются при ресайзе).
pub struct RenderTargets {
    pub(crate) rgb_audit: bool,
    pub(crate) transparency_debug: Option<super::transparency_debug::TransparencyDebug>,
    pub(crate) compact_gi_history: bool,
    pub(crate) ycocg: Option<super::ycocg_history::YcocgHistory>,
    pub(crate) rgb_motion: Option<super::rgb_motion::RgbMotionHistory>,
    pub(crate) ambient_cube: super::ambient_cube::AmbientCube,
    pub(crate) world_cascade: super::world_cascade::WorldCascade,
    pub size: (u32, u32),
    /// Полный размер вывода (свопчейн); отличается от size при апскейле.
    pub full_size: (u32, u32),
    pub(super) gi_divisor: u32,
    pub light_buffer: TextureView,
    pub gbuffer0: TextureView,
    /// Текстура gbuffer0 (источник копии для декалей).
    pub gbuffer0_tex: Texture,
    pub gbuffer1: TextureView,
    /// Текстура gbuffer1 (диагностика: CPU-реплей SSAO; источник копии декалей).
    pub gbuffer1_tex: Texture,
    pub gbuffer2: TextureView,
    pub sss_profile: TextureView,
    /// Diffuse/weight after light split; reused for filtered radiance after the X/Y passes.
    pub(crate) sss_diffuse: TextureView,
    pub(crate) contact_sun: TextureView,
    pub(crate) contact_sun_tex: Texture,
    pub(crate) contact_local: TextureView,
    pub(crate) contact_local_tex: Texture,
    pub(crate) local_shadow_mask: TextureView,
    pub(crate) local_shadow_channels: Option<super::shadow_local::LocalShadows>,
    pub(crate) local_shadow_clear: bool,
    pub(crate) local_shadow_dirty: bool,
    pub(crate) ssr_bounds: super::depth_bounds::DepthBounds,
    /// Текстура gbuffer2 (источник копии для декалей).
    pub gbuffer2_tex: Texture,
    /// Копии GBuffer0/1/2 (50a): декаль читает прежние значения каналов и
    /// лерпит сама — у пайплайна декалей blend выключен, флаги каналов
    /// дают честное «не трогать». (текстура, view); пересоздаются при ресайзе.
    pub decal_copies: [(Texture, TextureView); 5],
    pub depth: TextureView,
    /// Текстура главной глубины (диагностика: CPU-реплей SSAO).
    pub depth_tex: Texture,
    /// TransparentDepth: only transparent geometry, cleared to far depth=1
    /// before its raster pass. Opaque samples are never written here.
    pub depth_transparent: TextureView,
    pub depth_transparent_tex: Texture,
    /// Per-particle color-pass depth test: starts from OpaqueDepth each
    /// frame, but depth-writing particle pipelines never mutate rt.depth.
    pub particle_depth_test: TextureView,
    pub particle_depth_test_tex: Texture,
    /// CompositeDepth: min(OpaqueDepth, TransparentDepth), assembled by a
    /// fullscreen fragment-depth resolve. SSR/GI/AO retain pure rt.depth
    /// while composite consumers can include nearer glass.
    pub depth_merged: TextureView,
    pub depth_merged_tex: Texture,
    /// Fullscreen depth-only composition reads two independent textures,
    /// writes the third. Pipelines/groups are rebuilt on every resize.
    pub(crate) composite_depth_pipeline: RenderPipeline,
    pub(crate) composite_depth_group: BindGroup,
    /// Копия main-camera depth. После раннего depth_prepass содержит
    /// scene-z без mesh-blend инстансов: её читают mesh fade и Particle
    /// ShadowCaster DepthFade до CSM/point-shadow. Перед color particles
    /// копия обновляется полной rt.depth, чтобы depth-write частицы не
    /// сэмплировали собственный attachment.
    pub depth_fade: TextureView,
    /// Текстура fade-глубины (приёмник копии rt.depth → rt.depth_fade).
    pub depth_fade_tex: Texture,
    /// Independent depth attachment for opt-in Glass color depth writes.
    pub(crate) glass_forward_depth: Option<GlassForwardDepth>,
    /// SSAO/GTAO-выход (денойзенный AO, 1 = открыто); пишется compute-пассом
    /// gtao (storage), читается deferred_light/композитом/gi_apply.
    pub ssao: TextureView,
    /// The output remains neutral (AO = 1) while built-in GTAO is disabled.
    /// Reset on RT recreation and whenever an AO producer writes this view.
    pub(crate) ssao_neutralized: std::sync::atomic::AtomicBool,
    /// SAO (второй AO, порт GShade AO_SAO): расчёт → ping-pong блюра →
    /// sao (фрагментные фуллскрин-пассы, читается deferred_light).
    pub sao_a: TextureView,
    pub sao_b: TextureView,
    pub sao: TextureView,
    /// Сырой интеграл GTAO (вход денойза) и его ping-pong.
    pub ao_raw: TextureView,
    pub ao_hist: TextureView,
    /// Цепочка стека compute-графов (SG15): ping-pong storage-таргеты,
    /// последний граф стека пишет в ssao мимо них.
    pub sg_chain: [TextureView; 2],
    /// Velocity (RG16F): NDC-дельта кадра, вход TAA.
    pub velocity: TextureView,
    pub velocity_tex: Texture,
    /// RGBA16F alpha-composited velocity/coverage, resolved into velocity before TAA.
    pub transparent_motion: crate::deformable_gpu::TransparentMotionTarget,
    /// Material Mask (R32U): бит 0 — биты юзерских пост-эффектов (Unigine),
    /// биты 1..31 — хэш id объекта (mesh.wgsl).
    pub mask: TextureView,
    /// Текстура маски (источник копии истории id — passes/pathtrace.rs).
    pub mask_tex: Texture,
    /// Сцена с SSR (вход тумана).
    pub reflect: TextureView,
    /// HDR grab окончательного fogged до стекла (forward_scene_color_pyramid).
    /// В Sorted-режиме снимок обновляется из transparency_color перед
    /// каждым последующим рефракционным слоем; копирование и draw идут
    /// отдельными GPU-командами (без read/write одного attachment).
    /// Mip-chain обеспечивает roughness LOD для Shader Graph screen probes.
    pub scene_color: TextureView,
    /// Мип-вью scene_color, индекс = уровень (0 = база, совпадает с
    /// scene_color). Даунсэмпл-фильтр — билинейный блит с тексельных
    /// центров (ровно box 2×2 на уровень).
    pub scene_color_mips: Vec<TextureView>,
    /// Sized to the actual RT generation; never retains an old HDR texture after resize.
    pub(crate) hybrid_snapshot: Option<super::hybrid_frame::SnapshotCopy>,
    /// Retained scene-color texture: initial fogged capture seeds transparency;
    /// sorted refraction then uses COPY_DST to snapshot already composited layers.
    pub scene_color_tex: Texture,
    /// Косинус-иррадианс SSRTGI (¼ полного размера свопчейна — развязано
    /// от internal/SSAA-масштаба).
    pub gi: TextureView,
    /// Текстура gi (источник копии истории — passes/gi.rs).
    pub gi_tex: Texture,
    /// Временнóй накопитель SSRTGI: копия gi прошлого кадра (rgb = среднее,
    /// w = счётчик кадров), читается gi_trace (блендинг — accumulate_gi).
    pub gi_hist: TextureView,
    /// Текстура накопителя (приёмник копии).
    pub gi_hist_tex: Texture,
    /// Optional directional GI storage; no allocation until requested.
    directional_sh: Option<DirectionalShResources>,
    pub(crate) shadow_denoiser: Option<super::shadow_denoiser::ShadowDenoiser>,
    pub(crate) dither_camera: Option<super::dither_camera::DitherCamera>,
    pub(crate) signal_filters: Option<super::signal_spatial::SignalFilters>,
    // Active parity groups are owned by this allocation and released with it.
    sg_directional_groups: Option<[BindGroup; 2]>,
    sg_vgsf_groups: Option<[BindGroup; 2]>,
    sg_forward_vgsf_groups: Option<[BindGroup; 2]>,
    sg_forward_vgsf_neutral: Option<BindGroup>,
    sg_vgsf_directional: bool,
    vgsf_neutral: TextureView,
    /// Offscreen HDR owner of all transparent color (ordinary + refractive).
    /// The resolve copies this into fogged only after both draw phases.
    pub transparency_color: TextureView,
    pub transparency_color_tex: Texture,
    /// Weighted blended OIT accum/reveal/additive targets. They are always
    /// cleared each transparent frame; sorted transparency leaves them neutral.
    pub oit_accum: TextureView,
    pub oit_reveal: TextureView,
    pub oit_additive: TextureView,
    pub(crate) transparency_resolve_pipeline: RenderPipeline,
    pub(crate) transparency_resolve_group: BindGroup,
    /// Сцена с SSR + GI (вход тумана). Мип-цепочка — источник LOD-размытия
    /// отражённой графовой пробы по roughness (см. scene_color_mips).
    pub gi_applied: TextureView,
    /// Мип-вью gi_applied, индекс = уровень (0 = база).
    pub gi_applied_mips: Vec<TextureView>,
    /// Результат композита после CAS/RCAS (вход FSR EASU при апскейле).
    pub sharpened: TextureView,
    /// Апскейл полного размера (фаза 5: выход FSR EASU, вход RCAS).
    pub upscaled: TextureView,
    /// egui-оверлей UI полного размера (sRGB8): пишет egui-wgpu (paint_ui),
    /// финальный блит (fs_blit/fs_rcas, output_final) сэмплит и блендит
    /// поверх кадра. Отдельная текстура, т.к. egui-wgpu паникует на
    /// не-sRGB8 форматах свопчейна (10-битный Rgb10a2Unorm).
    pub overlay: TextureView,
    /// Игровой UI (спайк Этапа 0, docs/ui.md): таргет пасса ui_overlay.
    /// Та же механика, что у egui-оверлея: полный размер, sRGB8, чистится
    /// Clear(TRANSPARENT) каждый кадр; финальный блит сэмплит как ui_tex
    /// (binding 3 bgl_blit) и блендит ДО egui-оверлея.
    pub ui_overlay: TextureView,
    /// Маска SSR-промахов для BVH-фолбэка (фаза 5c).
    pub ssr_miss: TextureView,
    /// Мягкие тени Tiny Glade (фаза 5b): сырой марч и ping-pong истории.
    pub shadow_vis: TextureView,
    pub shadow_hist_a: TextureView,
    pub shadow_hist_b: TextureView,
    /// Independent CSM history; shadow_hist_a/b contain combined final visibility.
    pub(crate) csm_hist_a: TextureView,
    pub(crate) csm_hist_b: TextureView,
    /// Промежуточный буфер сепарабельного blur поля видимости (vis→tmp→vis).
    pub shadow_blur_tmp: TextureView,
    /// Path tracer (фаза 5d): HDR-среднее кадра — storage-запись кернела,
    /// чтение композита (mode 18).
    pub pt_display: TextureView,
    /// Пост-полировка накопителя (фаза 5h B): pol_b читают composite/
    /// indirect_apply по флагу frame.shadows.w, pol_a — царапина цепочки.
    pub pt_display_pol_a: TextureView,
    pub pt_display_pol_b: TextureView,
    /// История глубины накопителя PT: глубина ПРОШЛОГО кадра (снимок g_depth
    /// делается в конце кадра — passes/pathtrace.rs). Валидация «information
    /// lost» по прошлому кадру ловит дисокклюзию за движущимся объектом.
    pub pt_depth_hist: TextureView,
    /// Текстура истории глубины (ручка для копии g_depth).
    pub pt_depth_hist_tex: Texture,
    /// История маски (id-хэши объектов): снимок rt.mask в конце кадра —
    /// passes/pathtrace.rs. Несовпадение id в репроецированном пикселе —
    /// чужая история (silhouette-ghost: глубина+нормаль у контуров проходят).
    pub pt_id_hist: TextureView,
    /// Текстура истории маски (ручка для копии rt.mask).
    pub pt_id_hist_tex: Texture,
    /// Прошлокадровые снимки глубины и маски для дисокклюзионной валидации
    /// TAA (свои, не pt_*_hist: те к моменту TAA-стадии уже перезаписаны
    /// текущим кадром). Копии в конце TAA-стадии — passes/taa.rs.
    pub taa_depth_hist: TextureView,
    pub taa_depth_hist_tex: Texture,
    pub taa_id_hist: TextureView,
    pub taa_id_hist_tex: Texture,
    /// Сырой сэмпл текущего кадра — не текстура, а storage-буфер в
    /// FrameResources (`pt_sample`): текстуру нельзя записать и прочитать
    /// в одном кадре (wgpu STORAGE_WRITE_ONLY эксклюзивен).
    /// Сцена с туманом — вход TAA.
    pub fogged: TextureView,
    /// Доля оптически плотного тумана для reactive TAA (R8): отдельный
    /// attachment fog_apply, не alpha fogged (её нет у R11G11B10).
    pub fog_mask: TextureView,
    /// Маска выделения редактора (контур Unity-стиля, passes/outline.rs):
    /// заливка выделенных инстансов, затем поиск края.
    pub selection_mask: TextureView,
    /// TAA ping-pong (RGBA16F ×2).
    pub taa_a: TextureView,
    pub taa_b: TextureView,
    /// Темпоральный накопитель SSR (план «аналог HDRP», Этап 3):
    /// ping-pong по паритету кадра (паритет с taa_a/b), формат —
    /// light_buffer_format. Читают gi_trace/gi_apply и дебаг-вью 48
    /// (композит b13); пишет стадия ssr_accumulate.
    /// Содержит КОМПОЗИТ scene + накопленная дельта отражения.
    pub ssr_hist_a: TextureView,
    pub ssr_hist_b: TextureView,
    /// История ДЕЛЬТЫ отражения (reflect − light_buffer) накопителя SSR:
    /// накапливается только вклад SSR, сцена фильтруется финальным TAA —
    /// иначе слабый фильтр без валидации давал шлейфы всего кадра
    /// (баг 2026-11-24). Тот же паритет и формат, что у ssr_hist.
    pub ssr_delta_a: TextureView,
    pub ssr_delta_b: TextureView,
    /// Промежуточный таргет композита: sRGB-энкод вручную (fs_composite),
    /// хранит гамма-значения в не-sRGB формате (ldr_format_of) — читает
    /// blit-стадия (с ручным srgb_decode в шейдере).
    pub intermediate: TextureView,
    /// Scene-local HDR working color; post effects only write these two scratch surfaces.
    pub post_a: TextureView,
    pub post_b: TextureView,
    /// DLAA (порт GShade DLAA.fx): копия композита — RGB = цвет в гамме,
    /// A = сила края (префильтр). Rgba8Unorm (без sRGB-декода): хранит
    /// гамма-значения как есть.
    pub dlaa: TextureView,
    /// SMAA 1x (порт SMAA.h v2.8): RG = флаги рёбер luma-детектора
    /// (fs_smaa_edge). Rgba8Unorm — сырые биты, sRGB-декод не нужен.
    pub smaa_edges: TextureView,
    /// SMAA 1x: RGBA = веса бленда (rg — горизонтальная пара, ba —
    /// вертикальная), пишет fs_smaa_weights. Rgba8Unorm.
    pub smaa_weights: TextureView,
    /// SMAA 1x: выход neighborhood blending (fs_smaa_blend). Как
    /// intermediate — ldr_format_of с ручным sRGB-энкодом: читает CAS
    /// вместо intermediate, когда SMAA включён.
    pub smaa_output: TextureView,
    /// Bloom (пост-стек Beautify): пирамида даунсемплов ½…1/32 (down[0] —
    /// самый широкий) и прогрессивный апсемпл 1/16…½ (up[0] — самый узкий,
    /// up[последний] — ½-res, его читает композит).
    pub bloom_down: [TextureView; BLOOM_DOWN_LEVELS],
    pub bloom_up: [TextureView; BLOOM_UP_LEVELS],
    /// Lens flares (Beautify): ¼-res аддитивный пасс (anamorphic + sun).
    pub flares: TextureView,
    /// Пирамида глубины (этап 34b, debug DepthPyramid): R32Float mip-цепочка
    /// (r16float — не storage-формат), сид из главной глубины + max 2×2.
    pub depth_pyramid: TextureView,
    pub(crate) occlusion_hiz: super::occlusion_hiz::OcclusionHiZ,
    /// Текстура пирамиды: нужна native async compute для явного перевода
    /// общего read-only layout'а (RESOURCE) перед fan-out.
    pub depth_pyramid_tex: Texture,
    /// Пер-уровневые view пирамиды: reads[i] — чтение уровня i (даунсемпл и
    /// композит), writes[i] — storage-запись уровня i.
    pub depth_pyramid_reads: Vec<TextureView>,
    pub depth_pyramid_writes: Vec<TextureView>,
    /// Число уровней пирамиды, включая сид (минимум 4 — композит читает мип 3).
    pub depth_pyramid_levels: u32,
    #[allow(dead_code)]
    keep_alive: Vec<Texture>,
    /// Ручки таргетов для readback-миниатюр панели «Конвейер» (RG-d):
    /// (метка, текстура, формат, размер). Метки совпадают с label таргетов.
    pub readback: Vec<(String, Texture, TextureFormat, (u32, u32))>,
}

impl RenderTargets {
    /// No allocations for default read-only Glass. Release both scratch
    /// textures when a frame no longer requires writes (or RT is resized).
    pub(crate) fn prepare_glass_forward_depth(&mut self, device: &Device, enabled: bool) {
        if !enabled {
            self.glass_forward_depth = None;
            return;
        }
        if self.glass_forward_depth.is_some() {
            return;
        }
        let usage = TextureUsages::COPY_DST | TextureUsages::COPY_SRC;
        let (color_tex, color) = rt_texture(
            device,
            "glass forward color depth",
            gbuffer_spec::DEPTH_FORMAT,
            self.size,
            usage,
        );
        let (motion_tex, motion) = rt_texture(
            device,
            "glass forward motion depth",
            gbuffer_spec::DEPTH_FORMAT,
            self.size,
            usage,
        );
        self.glass_forward_depth = Some(GlassForwardDepth {
            color,
            color_tex,
            motion,
            motion_tex,
        });
    }

    pub(crate) fn prepare_shadow_denoiser(
        &mut self,
        device: &Device,
        snapshot: &crate::snapshot::RenderSnapshot,
        frame: u64,
        active: bool,
        frame_compute_layout: &BindGroupLayout,
        graphics_frame: &BindGroupLayout,
        march_layout: &BindGroupLayout,
        screen_layout: &BindGroupLayout,
        reset: bool,
    ) {
        let settings = snapshot.shadows.upstream_denoiser();
        if !active
            || !settings.enabled
            || !snapshot.shadows_enabled
            || !snapshot.sun.is_some_and(|sun| sun.intensity > 0.0)
        {
            self.sg_vgsf_groups = None;
            self.sg_forward_vgsf_groups = None;
            self.shadow_denoiser = None;
            return;
        }
        if self.shadow_denoiser.as_ref().map(|d| d.settings()) != Some(settings) {
            self.sg_vgsf_groups = None;
            self.sg_forward_vgsf_groups = None;
            self.shadow_denoiser = Some(super::shadow_denoiser::ShadowDenoiser::new(
                device,
                self,
                settings,
                frame_compute_layout,
                graphics_frame,
                march_layout,
            ));
        }
        if let Some(denoiser) = &mut self.shadow_denoiser {
            denoiser.prepare(snapshot, frame, reset);
        }
        let directional = self.sg_directional_groups.is_some();
        if self.sg_vgsf_groups.is_none() || self.sg_vgsf_directional != directional {
            self.sg_vgsf_groups = Some(self.build_screen_indirect_pair_inner(
                device,
                screen_layout,
                directional,
                true,
            ));
            self.sg_vgsf_directional = directional;
        }
    }

    /// Small Forward-only group: do not bind unrelated GI/depth inputs.
    pub(crate) fn prepare_forward_vgsf(&mut self, device: &Device, layout: &BindGroupLayout) {
        let make_group = |views: [&TextureView; 5]| {
            let entries: [_; 6] = std::array::from_fn(|i| BindGroupEntry {
                binding: if i == 0 { 0 } else { 11 + i as u32 },
                resource: BindingResource::TextureView(if i == 0 {
                    &self.depth_fade
                } else {
                    views[i - 1]
                }),
            });
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("SG forward VGSF"),
                layout,
                entries: &entries,
            })
        };
        if self.sg_forward_vgsf_neutral.is_none() {
            self.sg_forward_vgsf_neutral = Some(make_group([
                &self.vgsf_neutral,
                &self.mask,
                &self.vgsf_neutral,
                &self.vgsf_neutral,
                &self.vgsf_neutral,
            ]));
        }
        if self.sg_forward_vgsf_groups.is_none() {
            if let Some(denoiser) = &self.shadow_denoiser {
                self.sg_forward_vgsf_groups = Some(std::array::from_fn(|parity| {
                    let views = denoiser.screen_views(parity);
                    let history = if parity == 0 {
                        &self.shadow_hist_a
                    } else {
                        &self.shadow_hist_b
                    };
                    make_group([&views[0], &views[1], &views[2], &self.shadow_vis, history])
                }));
            }
        }
    }

    pub(crate) fn forward_vgsf_group(&self, parity: u32, main_camera: bool) -> &BindGroup {
        if main_camera {
            if let Some(groups) = &self.sg_forward_vgsf_groups {
                return &groups[(parity % 2) as usize];
            }
        }
        self.sg_forward_vgsf_neutral
            .as_ref()
            .expect("forward VGSF group prepared before rendering")
    }

    /// Allocates all SH sets on first use; subsequent calls reuse them.
    /// Must be called after ensure_size, before encoding directional passes.
    pub fn ensure_directional_sh(
        &mut self,
        device: &Device,
    ) -> Result<&DirectionalShResources, &'static str> {
        if self.directional_sh.is_none() {
            self.directional_sh = Some(DirectionalShResources::new_sized(
                device,
                (self.gi_tex.width(), self.gi_tex.height()),
            )?);
        }
        Ok(self
            .directional_sh
            .as_ref()
            .expect("SH resources initialized"))
    }

    pub fn directional_sh(&self) -> Option<&DirectionalShResources> {
        self.directional_sh.as_ref()
    }

    pub(crate) fn ensure_directional_sh_trace(
        &mut self,
        device: &Device,
        frame_layout: &BindGroupLayout,
        trace_variants: &RayPipeline<RenderPipeline>,
        apply_layout: &BindGroupLayout,
        probes: [&Buffer; 2],
        screen_layout: &BindGroupLayout,
        triangles: bool,
        terrain: bool,
    ) -> Result<(), &'static str> {
        self.ensure_directional_sh(device)?;
        let sh = self
            .directional_sh
            .as_mut()
            .expect("SH resources initialized");
        sh.ensure_trace_pipeline(device, trace_variants, triangles, terrain)?;
        sh.ensure_temporal(
            device,
            frame_layout,
            [&self.depth, &self.gbuffer1, &self.mask, &self.velocity],
        )?;
        sh.ensure_apply(
            device,
            frame_layout,
            apply_layout,
            &self.sao,
            &self.depth,
            probes,
        )?;
        if self.sg_directional_groups.is_none() {
            self.sg_directional_groups =
                Some(self.build_screen_indirect_pair(device, screen_layout, true));
        }
        Ok(())
    }

    /// The legacy group uses existing compatible views as inert placeholders.
    /// No dummy SH textures and no stale SH handles after disable/resize.
    pub(super) fn build_screen_indirect_pair(
        &self,
        device: &Device,
        layout: &BindGroupLayout,
        directional: bool,
    ) -> [BindGroup; 2] {
        self.build_screen_indirect_pair_inner(device, layout, directional, false)
    }

    fn build_screen_indirect_pair_inner(
        &self,
        device: &Device,
        layout: &BindGroupLayout,
        directional: bool,
        vgsf: bool,
    ) -> [BindGroup; 2] {
        let sh = if directional {
            self.directional_sh.as_ref()
        } else {
            None
        };
        let filtered = sh.map(|s| {
            s.set(super::directional_sh::DirectionalShSet::Filtered)
                .views()
                .each_ref()
        });
        let geometry = sh
            .and_then(|s| s.temporal())
            .map(|t| t.geometry_history().create_view(&Default::default()));
        std::array::from_fn(|parity| {
            let delta = if parity == 0 {
                &self.ssr_delta_b
            } else {
                &self.ssr_delta_a
            };
            let history = if parity == 0 {
                &self.shadow_hist_a
            } else {
                &self.shadow_hist_b
            };
            let shadow = if vgsf {
                self.shadow_denoiser
                    .as_ref()
                    .map(|d| d.screen_views(parity))
            } else {
                None
            };
            let shadow_views = shadow
                .as_ref()
                .map(|views| [&views[0], &views[1], &views[2]])
                .unwrap_or([&self.vgsf_neutral, &self.mask, &self.vgsf_neutral]);
            let coeffs = filtered.unwrap_or([&self.gi; 4]);
            let views = [
                &self.gi,
                delta,
                &self.depth,
                coeffs[0],
                coeffs[1],
                coeffs[2],
                coeffs[3],
                geometry.as_ref().unwrap_or(&self.mask),
                &self.mask,
                &self.gbuffer1,
                &self.contact_sun,
                &self.contact_local,
                shadow_views[0],
                shadow_views[1],
                shadow_views[2],
                &self.shadow_vis,
                history,
                &self.depth_fade,
            ];
            let entries: [_; 18] = std::array::from_fn(|i| BindGroupEntry {
                binding: i as u32,
                resource: BindingResource::TextureView(views[i]),
            });
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("sg screen indirect"),
                layout,
                entries: &entries,
            })
        })
    }

    pub(crate) fn directional_screen_group(&self, parity: u32) -> Option<&BindGroup> {
        self.sg_vgsf_groups
            .as_ref()
            .or(self.sg_directional_groups.as_ref())
            .map(|g| &g[(parity % 2) as usize])
    }

    pub(super) fn rebind_directional_sh_probes(&mut self, device: &Device, probes: [&Buffer; 2]) {
        if let Some(sh) = self.directional_sh.as_mut() {
            sh.rebind_probes(device, probes);
        }
    }

    /// Drop GPU allocations on mode disable. Re-enable starts with invalid history.
    pub fn release_directional_sh(&mut self) {
        self.sg_directional_groups = None;
        self.directional_sh = None;
    }

    /// Ручка таргета для readback-миниатюры (RG-d): метки — label таргетов
    /// ("light buffer", "gbuffer0", "depth", "taa a"…).
    pub fn readback_source(&self, label: &str) -> Option<(Texture, TextureFormat, (u32, u32))> {
        self.readback
            .iter()
            .find(|(l, ..)| l == label)
            .map(|(_, t, f, s)| (t.clone(), *f, *s))
            .or_else(|| self.dither_camera.as_ref()?.readback_source(label))
            .or_else(|| self.directional_sh.as_ref()?.readback_source(label))
            .or_else(|| self.shadow_denoiser.as_ref()?.readback_source(label))
            .or_else(|| self.local_shadow_channels.as_ref()?.readback_source(label))
    }

    pub(crate) fn new(
        device: &Device,
        target_format: TextureFormat,
        internal: (u32, u32),
        full: (u32, u32),
        normals_mode: gbuffer_spec::NormalsMode,
    ) -> Self {
        Self::new_with_gi(
            device,
            target_format,
            internal,
            full,
            normals_mode,
            4,
            false,
        )
    }

    pub(super) fn new_with_gi(
        device: &Device,
        target_format: TextureFormat,
        internal: (u32, u32),
        full: (u32, u32),
        normals_mode: gbuffer_spec::NormalsMode,
        gi_divisor: u32,
        compact_gi_history: bool,
    ) -> Self {
        let gbuf_formats = gbuffer_spec::gbuffer_formats(normals_mode);
        // Native async compute (GRAPHON_ASYNC_COMPUTE=1): только таргеты,
        // которые читает/пишет выделенная compute-очередь (GTAO и фиксированный
        // стек SG), создаются CONCURRENT-shared. На обычном устройстве флаг
        // false — те же вызовы дают прежний EXCLUSIVE create_texture.
        let async_shared = graphon_gfx::device_has_async_compute(device);
        // LDR-цепочка (intermediate/smaa_output/sharpened/upscaled): sRGB
        // кодируется вручную в шейдерах — таргеты в НЕ-sRGB формате
        // (ldr_format_of), иначе аппаратный sRGB-view задвоил бы энкод.
        let ldr = crate::resources::ldr_format_of(target_format);
        let mut keep_alive = Vec::with_capacity(12);
        // Readback-миниатюры (RG-d): COPY_SRC у всех цветовых таргетов;
        // RefCell — make_at держит borrow до последнего вызова, прямые
        // регистрации (depth/gbuffer1/ssao/PT/GI/отражения) мешают ему.
        let readback_cell =
            std::cell::RefCell::new(Vec::<(String, Texture, TextureFormat, (u32, u32))>::new());
        let mut make_at = |label: &str, format: TextureFormat, size: (u32, u32)| {
            let (texture, view) = rt_texture(device, label, format, size, TextureUsages::COPY_SRC);
            readback_cell
                .borrow_mut()
                .push((label.to_string(), texture.clone(), format, size));
            keep_alive.push(texture);
            view
        };
        // Bloom-пирамида: down[i] = ½^(i+1) внутреннего размера (½…1/32),
        // up[j] вдвое шире up[j-1] (1/16…½); минимум 1×1 — мелкие окна не
        // должны ломать создание. Имена таргетов исторические (d0…d4, u3…u0).
        let half = (internal.0.max(2) / 2, internal.1.max(2) / 2);
        let bloom_down: [TextureView; BLOOM_DOWN_LEVELS] = std::array::from_fn(|i| {
            let div = 1u32 << i;
            make_at(
                &format!("bloom d{i}"),
                gbuffer_spec::light_buffer_format(),
                (half.0 / div, half.1 / div),
            )
        });
        let bloom_up: [TextureView; BLOOM_UP_LEVELS] = std::array::from_fn(|j| {
            let div = 1u32 << (BLOOM_UP_LEVELS - 1 - j);
            make_at(
                &format!("bloom u{}", BLOOM_UP_LEVELS - 1 - j),
                gbuffer_spec::light_buffer_format(),
                (half.0 / div, half.1 / div),
            )
        });
        let flares = make_at(
            "lens flares",
            gbuffer_spec::light_buffer_format(),
            (half.0 / 2, half.1 / 2),
        );
        // SAO (второй AO): расчёт + блюр V/H — фрагментные фуллскрин-пассы
        // в ½-res (аналог AO_TEXSCALE, как bloom; апсемпл билинейный у
        // потребителей). До `make`: тот же мутабельный захват make_at.
        // ½ от ПОЛНОГО размера (не internal): AO — низкочастотный термин,
        // SSAA-масштаб >1 качество не поднимает, а GPU-цену умножает на
        // scale²; развязано от render scale.
        let sao_half = (full.0.max(2) / 2, full.1.max(2) / 2);
        let sao_a = make_at("sao a", TextureFormat::Rgba8Unorm, sao_half);
        let sao_b = make_at("sao b", TextureFormat::Rgba8Unorm, sao_half);
        let sao = make_at("sao", TextureFormat::Rgba8Unorm, sao_half);
        let mut make = |label: &str, format: TextureFormat| make_at(label, format, internal);
        let light_buffer = make("light buffer", gbuffer_spec::light_buffer_format());
        // GBuffer0 напрямую: нужна ручка текстуры как источник копии декалей.
        let (gbuffer0_tex, gbuffer0) = rt_texture(
            device,
            "gbuffer0",
            gbuf_formats[0],
            internal,
            TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "gbuffer0".into(),
            gbuffer0_tex.clone(),
            gbuf_formats[0],
            internal,
        ));
        // GBuffer1 напрямую: нужна ручка текстуры для дампа нормалей.
        // Формат зависит от режима кодирования нормалей (normals_mode):
        // Rgba8Unorm | Rg16Unorm | Rgb10A2Unorm.
        let (gbuffer1_tex, gbuffer1) = rt_texture_with_sharing(
            device,
            "gbuffer1",
            gbuf_formats[1],
            internal,
            TextureUsages::COPY_SRC,
            async_shared,
        );
        readback_cell.borrow_mut().push((
            "gbuffer1".into(),
            gbuffer1_tex.clone(),
            gbuf_formats[1],
            internal,
        ));
        let (_, sss_diffuse) = rt_texture(
            device,
            "sss diffuse / filtered",
            TextureFormat::Rgba16Float,
            internal,
            TextureUsages::empty(),
        );
        let (_, sss_profile) = rt_texture(
            device,
            "sss profile",
            TextureFormat::Rgba32Uint,
            internal,
            TextureUsages::empty(),
        );
        let (gbuffer2_tex, gbuffer2) = rt_texture(
            device,
            "gbuffer2",
            gbuf_formats[2],
            internal,
            TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "gbuffer2".into(),
            gbuffer2_tex.clone(),
            gbuf_formats[2],
            internal,
        ));
        // Копии GBuffer и Material Mask для декалей: не рендер-таргеты — приёмник
        // копии + сэмплирование фрагментным шейдером декалей.
        let decal_copies = [0, 1, 2, 3, 4].map(|i| {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some(&format!("decal copy gbuffer{i}")),
                size: Extent3d {
                    width: internal.0.max(1),
                    height: internal.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: if i == 3 {
                    TextureFormat::R32Uint
                } else if i == 4 {
                    gbuffer_spec::VELOCITY_FORMAT
                } else {
                    gbuf_formats[i]
                },
                usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&TextureViewDescriptor::default());
            (texture, view)
        });
        // Глубина создаётся напрямую (не через make): нужна ручка текстуры
        // для дампа/CPU-реплея, а make отдаёт только view. Живёт в поле
        // depth_tex, keep_alive не нужен.
        let (depth_tex, depth) = rt_texture_with_sharing(
            device,
            "depth",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_SRC,
            // Фиксированный стек compute-графов биндит rt.depth (SG15):
            // C0 читает его после записи graphics prefix D0.
            async_shared,
        );
        readback_cell.borrow_mut().push((
            "depth".into(),
            depth_tex.clone(),
            gbuffer_spec::DEPTH_FORMAT,
            internal,
        ));
        // Independent transparent depth. It is never initialized by copying
        // the opaque depth: glass-depth rasterizes into far-cleared depth.
        let (depth_transparent_tex, depth_transparent) = rt_texture_with_sharing(
            device,
            "depth transparent",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_SRC,
            async_shared,
        );
        readback_cell.borrow_mut().push((
            "depth transparent".into(),
            depth_transparent_tex.clone(),
            gbuffer_spec::DEPTH_FORMAT,
            internal,
        ));
        let (particle_depth_test_tex, particle_depth_test) = rt_texture(
            device,
            "particle depth test",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_DST,
        );
        // Composite depth is a third, independently allocated depth target.
        // Unlike the previous implementation it is never used as an
        // attachment during the transparent geometry draw.
        let (depth_merged_tex, depth_merged) = rt_texture_with_sharing(
            device,
            "depth merged",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_SRC,
            async_shared,
        );
        readback_cell.borrow_mut().push((
            "depth merged".into(),
            depth_merged_tex.clone(),
            gbuffer_spec::DEPTH_FORMAT,
            internal,
        ));
        // Глубина для mesh blend (depth fade): копия prepass-глубины без
        // fade-инстансов — сэмплится gbuffer/forward-шейдерами; рендер-
        // attachment'ом не бывает (только приёмник копии + TEXTURE_BINDING).
        let (depth_fade_tex, depth_fade) = rt_texture(
            device,
            "depth fade",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_DST,
        );
        // SSAO/GTAO: storage-запись compute-пассом gtao (R8 не бывает
        // storage-форматом), чтение потребителями — всегда канал .r.
        // Текстуры копятся в defer_keep: замыкание make_at держит mutable
        // borrow keep_alive до последнего вызова.
        let mut defer_keep = Vec::with_capacity(3);
        let (ssao_tex, ssao) = rt_texture_with_sharing(
            device,
            "ssao",
            TextureFormat::Rgba8Unorm,
            internal,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
            async_shared,
        );
        readback_cell.borrow_mut().push((
            "ssao".into(),
            ssao_tex.clone(),
            TextureFormat::Rgba8Unorm,
            internal,
        ));
        defer_keep.push(ssao_tex);
        let (ao_raw_tex, ao_raw) = rt_texture_with_sharing(
            device,
            "ao raw",
            TextureFormat::Rgba8Unorm,
            internal,
            TextureUsages::STORAGE_BINDING,
            async_shared,
        );
        defer_keep.push(ao_raw_tex);
        let (ao_hist_tex, ao_hist) = rt_texture_with_sharing(
            device,
            "ao hist",
            TextureFormat::Rgba8Unorm,
            internal,
            TextureUsages::STORAGE_BINDING,
            async_shared,
        );
        defer_keep.push(ao_hist_tex);
        // Цепочка стека compute-графов (SG15): storage-запись + чтение
        // следующим графом (chain_in — textureLoad).
        let sg_chain_tex: [Texture; 2] = std::array::from_fn(|i| {
            let (tex, _view) = rt_texture_with_sharing(
                device,
                &format!("sg chain {i}"),
                TextureFormat::Rgba8Unorm,
                internal,
                TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                async_shared,
            );
            tex
        });
        defer_keep.extend(sg_chain_tex.iter().cloned());
        let sg_chain = std::array::from_fn(|i| sg_chain_tex[i].create_view(&Default::default()));
        let (velocity_tex, velocity) = rt_texture_with_sharing(
            device,
            "velocity",
            gbuffer_spec::VELOCITY_FORMAT,
            internal,
            TextureUsages::COPY_SRC,
            async_shared,
        );
        readback_cell.borrow_mut().push((
            "velocity".into(),
            velocity_tex.clone(),
            gbuffer_spec::VELOCITY_FORMAT,
            internal,
        ));
        // Material-маска напрямую: ручка текстуры — источник копии истории id
        // (pt_id_hist, passes/pathtrace.rs).
        let (mask_tex, mask) = rt_texture_with_sharing(
            device,
            "material mask",
            TextureFormat::R32Uint,
            internal,
            TextureUsages::COPY_SRC,
            async_shared,
        );
        readback_cell.borrow_mut().push((
            "material mask".into(),
            mask_tex.clone(),
            TextureFormat::R32Uint,
            internal,
        ));
        let fogged = make("fogged", gbuffer_spec::light_buffer_format());
        // Offscreen transparent composite uses the exact same HDR format as
        // existing SG glass pipelines (including packed R11G11B10 fallback).
        // COPY_DST seeds it from the frozen scene-color capture each frame.
        let (transparency_color_tex, transparency_color) = rt_texture(
            device,
            "transparency color",
            gbuffer_spec::light_buffer_format(),
            internal,
            TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        );
        // Weighted blended OIT uses fixed RGBA16F targets even when the main
        // HDR path selects R11G11B10: accumulation needs an alpha weight and
        // revealage must remain blendable on all supported backends.
        let oit_accum = make("oit accum", TextureFormat::Rgba16Float);
        let oit_reveal = make("oit reveal", TextureFormat::Rgba16Float);
        let oit_additive = make("oit additive", TextureFormat::Rgba16Float);
        let fog_mask = make("fog reactive mask", TextureFormat::R8Unorm);
        // Маска выделения редактора (контур Unity-стиля): заливка
        // выделенных инстансов, поверх — поиск края (passes/outline.rs).
        let selection_mask = make("selection mask", TextureFormat::R8Unorm);
        let taa_a = make("taa a", gbuffer_spec::light_buffer_format());
        let taa_b = make("taa b", gbuffer_spec::light_buffer_format());
        let ssr_hist_a = make("ssr accumulation a", gbuffer_spec::light_buffer_format());
        let ssr_hist_b = make("ssr accumulation b", gbuffer_spec::light_buffer_format());
        // RGB дельты + alpha = число принятых кадров (1..3). RGBA16F нужен
        // даже при R11G11B10 light_buffer: у него нет alpha для счётчика.
        let ssr_delta_a = make("ssr delta a", TextureFormat::Rgba16Float);
        let ssr_delta_b = make("ssr delta b", TextureFormat::Rgba16Float);
        let intermediate = make("intermediate", ldr);
        let post_a = make("post graph a", gbuffer_spec::light_buffer_format());
        let post_b = make("post graph b", gbuffer_spec::light_buffer_format());
        let dlaa = make("dlaa", TextureFormat::Rgba8Unorm);
        let smaa_edges = make("smaa edges", TextureFormat::Rgba8Unorm);
        let smaa_weights = make("smaa weights", TextureFormat::Rgba8Unorm);
        let smaa_output = make("smaa output", ldr);
        let sharpened = make("sharpened", ldr);
        let ssr_miss = make("ssr miss", TextureFormat::R8Unorm);
        let shadow_vis = make("shadow vis", TextureFormat::R8Unorm);
        let (_, vgsf_neutral) = rt_texture(
            device,
            "VGSF neutral moments",
            TextureFormat::Rgba32Float,
            (1, 1),
            TextureUsages::empty(),
        );
        let shadow_hist_a = make("shadow hist a", TextureFormat::R8Unorm);
        let shadow_hist_b = make("shadow hist b", TextureFormat::R8Unorm);
        let csm_hist_a = make("csm hist a", TextureFormat::R8Unorm);
        let csm_hist_b = make("csm hist b", TextureFormat::R8Unorm);
        let shadow_blur_tmp = make("shadow blur tmp", TextureFormat::R8Unorm);
        // Path tracer: storage-запись + сэмплирование композитом.
        let (pt_display_tex, pt_display) = rt_texture(
            device,
            "pt display",
            TextureFormat::Rgba16Float,
            internal,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        // Пост-полировка накопителя (фаза 5h, этап B): pt_display → pol_a →
        // pol_b шагами 4/8; composite/indirect_apply читают pol_b по флагу
        // frame.shadows.w.
        let (pt_display_pol_a_tex, pt_display_pol_a) = rt_texture(
            device,
            "pt display polish a",
            TextureFormat::Rgba16Float,
            internal,
            TextureUsages::STORAGE_BINDING,
        );
        let (pt_display_pol_b_tex, pt_display_pol_b) = rt_texture(
            device,
            "pt display polish b",
            TextureFormat::Rgba16Float,
            internal,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        // Апскейл-таргет — полного размера окна (фаза 5, FSR EASU).
        let upscaled = make_at("upscaled", ldr, full);
        // egui-оверлей — полного размера, всегда sRGB8 (egui-wgpu).
        let overlay = make_at("egui overlay", TextureFormat::Bgra8UnormSrgb, full);
        // Игровой UI — тот же формат и размер (docs/ui.md).
        let ui_overlay = make_at("ui overlay", TextureFormat::Bgra8UnormSrgb, full);
        readback_cell.borrow_mut().push((
            "pt display".into(),
            pt_display_tex.clone(),
            TextureFormat::Rgba16Float,
            internal,
        ));
        readback_cell.borrow_mut().push((
            "pt display polish b".into(),
            pt_display_pol_b_tex.clone(),
            TextureFormat::Rgba16Float,
            internal,
        ));
        keep_alive.push(pt_display_tex);
        keep_alive.push(pt_display_pol_a_tex);
        keep_alive.push(pt_display_pol_b_tex);
        keep_alive.extend(defer_keep);
        // История глубины накопителя PT. Нулевой init: z=0 → класс неба — на
        // первом кадре (и после ресайза) валидация геометрии честно провалится
        // и пиксель начнёт с чистого сэмпла. Ручка текстуры живёт в поле
        // (копия g_depth в конце кадра — passes/pathtrace.rs), keep_alive не
        // нужен.
        let (pt_depth_hist_tex, pt_depth_hist) = rt_texture(
            device,
            "pt depth history",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        // История маски (id-хэши объектов): нулевой init — id=0 ни с чем не
        // совпадёт, на первом кадре (и после ресайза) пиксель начнёт с чистого
        // сэмпла. Копия rt.mask в конце кадра — passes/pathtrace.rs.
        let (pt_id_hist_tex, pt_id_hist) = rt_texture(
            device,
            "pt id history",
            TextureFormat::R32Uint,
            internal,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        // Прошлокадровые снимки для валидации TAA (копии в конце TAA-стадии —
        // passes/taa.rs). Нулевой init: id=0/небо-глубина — первый кадр и
        // ресайз дают честный сброс истории.
        let (taa_depth_hist_tex, taa_depth_hist) = rt_texture(
            device,
            "taa depth history",
            gbuffer_spec::DEPTH_FORMAT,
            internal,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        let (taa_id_hist_tex, taa_id_hist) = rt_texture(
            device,
            "taa id history",
            TextureFormat::R32Uint,
            internal,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
        );
        // (сырой сэмпл кадра живёт буфером pt_sample в FrameResources)
        // reflect: рендер-таргет SSR и storage-запись BVH-фолбэка (фаза 5c).
        // Формат — ВСЕГДА RGBA16F: storage-write (BVH-фолбэк), R11G11B10
        // не умеет; вне выбора формата HDR-цепочки (light_buffer_format).
        let (reflect_tex, reflect) = rt_texture(
            device,
            "reflect",
            TextureFormat::Rgba16Float,
            internal,
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "reflect".into(),
            reflect_tex.clone(),
            TextureFormat::Rgba16Float,
            internal,
        ));
        keep_alive.push(reflect_tex);
        // Копия сцены для сэмплирования forward-пассом стекла. Мип-цепочка —
        // источник LOD-размытия проб по roughness (даунсэмпл mip_blit перед
        // стеклом после блита копии).
        let (scene_color_tex, scene_color, scene_color_mips) = rt_texture_mips(
            device,
            "scene color",
            gbuffer_spec::light_buffer_format(),
            internal,
            TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
        );
        readback_cell.borrow_mut().push((
            "scene color".into(),
            scene_color_tex.clone(),
            gbuffer_spec::light_buffer_format(),
            internal,
        ));
        // GI: ¼ от ПОЛНОГО размера (замыкание make уже неактивно) — не от
        // internal: при SSAA-масштабе 2 трассировщик платил scale² за
        // низкочастотный иррадианс (gi_trace 6.7 из 21 мс GPU), качество
        // ¼-рез + temporal-накопление + TAA этого не требует; развязано
        // от render scale.
        let (gi, gi_tex, gi_hist, gi_hist_tex, gi_applied, gi_applied_mips) = {
            let gi_size = ((full.0 / gi_divisor).max(1), (full.1 / gi_divisor).max(1));
            let (gi_tex, gi_view) = rt_texture(
                device,
                "gi irradiance",
                gbuffer_spec::GI_FORMAT,
                gi_size,
                TextureUsages::COPY_SRC,
            );
            // Временнóй накопитель: копия gi прошлого кадра (¼-размера).
            let (hist_tex, hist_view) = rt_texture(
                device,
                "gi history",
                gbuffer_spec::GI_FORMAT,
                if compact_gi_history { (1, 1) } else { gi_size },
                TextureUsages::COPY_DST,
            );
            // Мип-цепочка — LOD-размытие отражённой пробы по roughness.
            let (ap_tex, ap_view, ap_mips) = rt_texture_mips(
                device,
                "gi applied",
                gbuffer_spec::light_buffer_format(),
                internal,
                TextureUsages::COPY_SRC,
            );
            readback_cell.borrow_mut().push((
                "gi irradiance".into(),
                gi_tex.clone(),
                gbuffer_spec::GI_FORMAT,
                gi_size,
            ));
            readback_cell.borrow_mut().push((
                "gi applied".into(),
                ap_tex.clone(),
                gbuffer_spec::light_buffer_format(),
                internal,
            ));
            keep_alive.push(gi_tex.clone());
            keep_alive.push(hist_tex.clone());
            keep_alive.push(ap_tex);
            (gi_view, gi_tex, hist_view, hist_tex, ap_view, ap_mips)
        };
        // Пирамида глубины (этап 34b): уровней floor(log2(min)) + 1, но не
        // меньше 4 — композит читает мип 3 без проверки размера окна.
        let depth_pyramid_levels =
            (u32::BITS - (internal.0.min(internal.1).max(1) - 1).leading_zeros()).max(4);
        let (depth_pyramid, depth_pyramid_reads, depth_pyramid_writes, depth_pyramid_tex) = {
            let tex = graphon_gfx::create_texture_with_sharing(
                device,
                &TextureDescriptor {
                    label: Some("depth pyramid"),
                    size: Extent3d {
                        width: internal.0.max(1),
                        height: internal.1.max(1),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: depth_pyramid_levels,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::R32Float,
                    // COPY_DST — не для копий, а чтобы core выбрал BufferCopy
                    // инициализацию: без него формат поддерживает
                    // RENDER_ATTACHMENT и core добавляет COLOR_TARGET, из-за
                    // чего compute-очередь не может инициализировать пирамиду
                    // (нужен graphics render-pass clear). STORAGE-запись
                    // остаётся основным путём.
                    usage: TextureUsages::STORAGE_BINDING
                        | TextureUsages::TEXTURE_BINDING
                        | TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                async_shared,
            );
            let mip_view = |level: u32, usage: TextureUsages| {
                tex.create_view(&TextureViewDescriptor {
                    label: Some("depth pyramid mip"),
                    format: Some(TextureFormat::R32Float),
                    dimension: Some(TextureViewDimension::D2),
                    usage: Some(usage),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    base_array_layer: 0,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            };
            let views = (
                tex.create_view(&TextureViewDescriptor::default()),
                (0..depth_pyramid_levels)
                    .map(|l| mip_view(l, TextureUsages::TEXTURE_BINDING))
                    .collect(),
                (0..depth_pyramid_levels)
                    .map(|l| mip_view(l, TextureUsages::STORAGE_BINDING))
                    .collect(),
            );
            keep_alive.push(tex.clone());
            (views.0, views.1, views.2, tex)
        };
        let (contact_sun_tex, contact_sun) = rt_texture(
            device,
            "contact sun visibility",
            TextureFormat::R8Unorm,
            internal,
            TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        );
        let (contact_local_tex, contact_local) = rt_texture(
            device,
            "contact local visibility",
            TextureFormat::Rgba16Uint,
            internal,
            TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "contact sun visibility".into(),
            contact_sun_tex.clone(),
            TextureFormat::R8Unorm,
            internal,
        ));
        readback_cell.borrow_mut().push((
            "contact local visibility".into(),
            contact_local_tex.clone(),
            TextureFormat::Rgba16Uint,
            internal,
        ));
        let local_size = (internal.0.div_ceil(2), internal.1.div_ceil(2));
        let (local_shadow_tex, local_shadow_mask) = rt_texture(
            device,
            "local shadow mask",
            TextureFormat::Rgba32Uint,
            local_size,
            TextureUsages::COPY_SRC,
        );
        readback_cell.borrow_mut().push((
            "local shadow mask".into(),
            local_shadow_tex,
            TextureFormat::Rgba32Uint,
            local_size,
        ));
        let ssr_bounds = super::depth_bounds::DepthBounds::new(device, internal);
        let occlusion_hiz = super::occlusion_hiz::OcclusionHiZ::new(device, internal, &depth);
        let composite_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("opaque transparent depth merge layout"),
            entries: &[0, 1].map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Depth,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }),
        });
        let composite_depth_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("opaque transparent depth merge group"),
            layout: &composite_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&depth_transparent),
                },
            ],
        });
        let composite_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("composite_depth.wgsl"),
            source: ShaderSource::Wgsl(
                include_str!("../../../../shaders/composite_depth.wgsl").into(),
            ),
        });
        let composite_pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("opaque transparent depth merge pipeline layout"),
            bind_group_layouts: &[Some(&composite_layout)],
            immediate_size: 0,
        });
        let composite_depth_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("opaque transparent depth merge"),
            layout: Some(&composite_pipeline_layout),
            vertex: VertexState {
                module: &composite_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &composite_shader,
                entry_point: Some("fs_main"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // A separate color resolve prevents refraction/alpha surfaces from
        // sampling the same HDR attachment they overwrite.
        let transparency_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("transparency color resolve layout"),
            entries: &(0..4)
                .map(|binding| BindGroupLayoutEntry {
                    binding,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                })
                .collect::<Vec<_>>(),
        });
        let transparency_resolve_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("transparency color resolve group"),
            layout: &transparency_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&transparency_color),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&oit_accum),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&oit_reveal),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&oit_additive),
                },
            ],
        });
        let transparency_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("transparency_resolve.wgsl"),
            source: ShaderSource::Wgsl(
                include_str!("../../../../shaders/transparency_resolve.wgsl").into(),
            ),
        });
        let transparency_pipeline_layout =
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("transparency color resolve pipeline layout"),
                bind_group_layouts: &[Some(&transparency_layout)],
                immediate_size: 0,
            });
        let transparency_resolve_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("transparency color resolve"),
                layout: Some(&transparency_pipeline_layout),
                vertex: VertexState {
                    module: &transparency_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &transparency_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::light_buffer_format(),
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
        let this = Self {
            rgb_audit: graphon_runtime_config::Key::SsrtgiAudit.text().as_ref() != "off",
            transparency_debug: None,
            compact_gi_history,
            ycocg: None,
            rgb_motion: None,
            world_cascade: super::world_cascade::WorldCascade::new(device),
            ambient_cube: super::ambient_cube::AmbientCube::new(device),
            size: internal,
            full_size: full,
            gi_divisor,
            light_buffer,
            gbuffer0,
            gbuffer0_tex,
            gbuffer1,
            gbuffer1_tex,
            gbuffer2,
            sss_profile,
            sss_diffuse,
            contact_sun,
            contact_sun_tex,
            contact_local,
            contact_local_tex,
            local_shadow_mask,
            local_shadow_channels: None,
            local_shadow_clear: false,
            local_shadow_dirty: false,
            ssr_bounds,
            gbuffer2_tex,
            decal_copies,
            depth,
            depth_tex,
            depth_transparent,
            depth_transparent_tex,
            particle_depth_test,
            particle_depth_test_tex,
            depth_merged,
            depth_merged_tex,
            composite_depth_pipeline,
            composite_depth_group,
            depth_fade,
            depth_fade_tex,
            glass_forward_depth: None,
            ssao,
            ssao_neutralized: std::sync::atomic::AtomicBool::new(false),
            sao_a,
            sao_b,
            sao,
            ao_raw,
            ao_hist,
            sg_chain,
            velocity,
            velocity_tex,
            transparent_motion: crate::deformable_gpu::TransparentMotionTarget::new(
                device, internal,
            ),
            mask,
            mask_tex,
            reflect,
            scene_color,
            scene_color_mips,
            hybrid_snapshot: None,
            scene_color_tex,
            transparency_color,
            transparency_color_tex,
            oit_accum,
            oit_reveal,
            oit_additive,
            transparency_resolve_pipeline,
            transparency_resolve_group,
            gi,
            gi_tex,
            gi_hist,
            gi_hist_tex,
            directional_sh: None,
            shadow_denoiser: None,
            dither_camera: None,
            signal_filters: None,
            sg_directional_groups: None,
            sg_vgsf_groups: None,
            sg_forward_vgsf_groups: None,
            sg_forward_vgsf_neutral: None,
            sg_vgsf_directional: false,
            vgsf_neutral,
            gi_applied,
            gi_applied_mips,
            fogged,
            fog_mask,
            selection_mask,
            taa_a,
            taa_b,
            ssr_hist_a,
            ssr_hist_b,
            ssr_delta_a,
            ssr_delta_b,
            intermediate,
            post_a,
            post_b,
            dlaa,
            smaa_edges,
            smaa_weights,
            smaa_output,
            bloom_down,
            bloom_up,
            flares,
            depth_pyramid,
            occlusion_hiz,
            depth_pyramid_tex,
            depth_pyramid_reads,
            depth_pyramid_writes,
            depth_pyramid_levels,
            sharpened,
            upscaled,
            overlay,
            ui_overlay,
            ssr_miss,
            shadow_vis,
            shadow_hist_a,
            shadow_hist_b,
            csm_hist_a,
            csm_hist_b,
            shadow_blur_tmp,
            pt_display,
            pt_display_pol_a,
            pt_display_pol_b,
            pt_depth_hist,
            pt_depth_hist_tex,
            pt_id_hist,
            pt_id_hist_tex,
            taa_depth_hist,
            taa_depth_hist_tex,
            taa_id_hist,
            taa_id_hist_tex,
            keep_alive,
            readback: readback_cell.into_inner(),
        };
        this
    }
}
