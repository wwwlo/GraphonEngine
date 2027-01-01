//! Renderer: конструктор, окклюзия, превью, отчёты, render (этап R6: механический вынос из stage.rs без изменения логики).
use super::*;
use graphon_runtime_config::Key as RuntimeKey;

/// Детализация CPU-подготовки для `scatter_perf_smoke`; не является настройкой
/// рендера и не влияет на кадр.
#[derive(Clone, Copy, Debug, Default)]
pub struct RaySceneStats {
    pub blas_count: u32,
    pub blas_nodes: u64,
    pub triangles: u64,
    pub tlas_nodes: u32,
    pub instances: u32,
    pub arena_bytes: u64,
    pub material_unsupported_outputs: u32,
    pub material_compiled_variants: u32,
    /// Instances using a compiled GPU vertex program.
    pub displaced_instances: u32,
    pub shared_vertex_instances: u32,
    /// Reserved wide traversal sidecar bytes (binary source is retained).
    pub wide_bytes: u64,
    pub wide_width: u32,
    /// Instances with a compatible previous-frame GPU vertex range.
    pub shared_history_instances: u32,
    /// Instances using source triangles because their vertex program is unsupported.
    pub unsupported_vertex_instances: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PrepBreakdown {
    pub ray_scene: RaySceneStats,
    pub native_rt: crate::raytracing::hardware::NativeRtStats,
    pub rt_geometry_upload_bytes: u64,
    pub rt_refit_jobs: u32,
    pub rt_build_jobs: u32,
    /// Last completed GPU timestamp readback, not CPU preparation time.
    pub rt_deform_gpu_ms: f32,
    pub rt_blas_build_gpu_ms: f32,
    pub rt_blas_refit_gpu_ms: f32,
    pub rt_tlas_build_gpu_ms: f32,
    pub frame_uniforms_ms: f32,
    /// Persistent asset association work only; static frames should approach zero.
    pub scene_assets_ms: f32,
    /// Remaining dynamic scene preparation formerly folded into scene_assets.
    pub scene_dynamic_ms: f32,
    /// Subset of scene_assets spent synchronising persistent asset records.
    pub scene_asset_mesh_sync_ms: f32,
    pub scene_asset_texture_sync_ms: f32,
    pub scene_asset_association_sync_ms: f32,
    pub scene_asset_mesh_updates: u32,
    pub scene_asset_texture_updates: u32,
    pub scene_asset_material_updates: u32,
    pub scene_asset_shader_updates: u32,
    pub scene_asset_pipeline_resolves: u32,
    pub scene_asset_records: u32,
    pub scene_asset_dirty_records: u32,
    pub scene_asset_descriptor_updates: u32,
    pub scene_asset_gpu_upload_bytes: u64,
    pub scene_asset_cache_hits: u32,
    pub scene_asset_cache_misses: u32,
    pub cull_data_ms: f32,
    pub gi_key_ms: f32,
    pub gi_build_ms: f32,
    /// Rebuild-only CPU BVH cost and topology; the full arena has other sections.
    pub gi_proxy_bvh_ms: f32,
    pub gi_proxy_bvh_nodes: u32,
    pub gi_proxy_bvh_leaves: u32,
    pub gi_proxy_bvh_depth: u32,
    pub gi_upload_ms: f32,
    pub instance_records_ms: f32,
    pub instance_pack_ms: f32,
    pub instance_upload_bytes: u64,
    pub instance_upload_ranges: u32,
    pub instance_cached_records: u32,
    pub instance_repacked_records: u32,
    pub instance_resident_bytes: u64,
    pub instance_total_records: u32,
    pub instance_dirty_records: u32,
    pub instance_cpu_update_ms: f32,
    pub instance_gpu_memory_bytes: u64,
    pub foliage: crate::foliage::FoliageUploadStats,
    /// Current/previous physical pose payloads (including compact descriptors).
    pub skin_palette_current_bytes: u64,
    pub skin_palette_previous_bytes: u64,
    /// Two pose writes excluding morph sidecar; includes placeholders if present.
    pub skin_palette_upload_bytes: u64,
    pub skin_morph_upload_bytes: u64,
    /// Actual current + previous storage buffer sizes, not driver allocation pages.
    pub skin_palette_reserved_bytes: u64,
    /// Raster skinning and morphs used the identity fallback due to the device limit.
    pub skin_palette_budget_fallback: bool,
    pub custom_params_ms: f32,
    pub custom_params_upload_bytes: u64,
    pub custom_params_upload_ranges: u32,
    pub custom_params_dirty_records: u32,
    pub gi_proxy_count: u32,
    pub gi_proxy_bytes: u64,
    pub gi_proxy_needed: bool,
    pub gi_proxy_rebuilt: bool,
    pub graph_frustum_culled: u32,
    pub graph_instances: u32,
    pub shadow_graph_instances: u32,
    pub graph_bucket_ms: f32,
    pub graph_membership_checked: u32,
    pub graph_membership_changed_groups: u32,
    pub graph_membership_full: bool,
    pub graph_cpu_visibility_checked: u32,
    pub cull_eligibility_checked: u32,
    pub cull_eligibility_upload_bytes: u64,
    pub graph_source_compared_words: u64,
    pub graph_source_upload_bytes: u64,
    pub graph_source_upload_ranges: u32,
    pub graph_upload_bytes: u64,
    pub graph_upload_ranges: u32,
}

/// Внешние интервалы encode последнего кадра для performance-smoke. В отличие
/// от суммы `StageReport::cpu_ms`, `stages_wall_ms` включает overhead диапазонов.
#[derive(Clone, Copy, Debug, Default)]
pub struct EncodeBreakdown {
    pub setup_ms: f32,
    pub csm_ms: f32,
    pub prepare_uniforms_ms: f32,
    pub upload_finish_ms: f32,
    pub stages_wall_ms: f32,
    pub range_setup_ms: f32,
    pub encoder_create_ms: f32,
    pub stage_loop_ms: f32,
    pub timer_finish_ms: f32,
    /// Sum of finish durations (all stage encoders and, if present, timer tail).
    /// Parallel ranges overlap; use stages_wall_ms for the elapsed frame cost.
    pub encoder_finish_ms: f32,
    pub encoder_finish_max_ms: f32,
    pub encoder_range_finish_ms: [f32; MAX_ENCODE_THREADS],
    pub encoder_timer_tail_finish_ms: f32,
    pub encoder_spawn_ms: f32,
    pub encoder_join_ms: f32,
    pub encode_ranges: usize,
    pub encode_parallel: bool,
    /// Graphics/compute CBs from the stage loop, including a separate timer tail.
    /// Excludes upload/preparation/egui CBs.
    pub scene_encoder_count: usize,
    pub report_merge_ms: f32,
    pub gpu_assign_ms: f32,
    pub tail_ms: f32,
}

#[derive(Default)]
pub(crate) struct GiProxyCache {
    pub(crate) key: Option<u64>,
    pub(crate) capacity: u64,
    pub(crate) proxy_count: u32,
    pub(crate) byte_len: u64,
}

/// Рендерер: стадии, ресурсы и CPU-подготовка кадра.
pub struct Renderer {
    pub(crate) stages: Vec<Stage>,
    pub(crate) resources: FrameResources,
    /// Optional GPU tile generator, created only for scenes using procedural scatter.
    pub(crate) scatter_gpu: Option<crate::procedural_scatter::GpuScatter>,
    pub(crate) scatter_metrics: crate::procedural_scatter::ScatterMetrics,
    pub(crate) frame_index: u64,
    directional_sh_requested: bool,
    /// Активные грани точечных теней кадра (38d): selection × 6 граней.
    pub(crate) shadow_point_faces: usize,
    /// Число каскадов CSM кадра (настройка 1..=4; 0 — солнца нет). Ставится
    /// в render() рядом с compute_csm, читают теневые пассы (слоты граней
    /// точечных идут в буфере после каскадов).
    pub(crate) shadow_cascade_count: usize,
    /// Ключ теневых настроек прошлого кадра: смена числа каскадов/дальности/
    /// сплитов/размера атласа перестраивает раскладку атласа — история
    /// теневого TAA сбрасывается.
    pub(crate) prev_shadow_key: Option<(u32, u32, [u32; 3], u32)>,
    /// Последний залитый в GPU набор запечённых вольюмов проб (APV этап 2):
    /// смена любого Arc набора — перезаливка таблицы meta/SH-атласа
    /// (см. upload_scene_assets).
    pub(crate) prev_probes: Vec<std::sync::Arc<crate::probe::ProbeVolumeData>>,
    /// Число мешей, для которых записаны id-слоты теней: слоты — identity
    /// (m = m), перезаписываются при росте библиотеки (первый кадр; смена
    /// сцены с другим набором мешей). Аргументы cull-буфера пишутся каждый
    /// кадр (заголовок с mesh_count + обнуление счётчиков).
    pub(crate) shadow_ids_written: usize,
    /// view_proj прошлого кадра (с джиттером) для репроекции TAA.
    pub(crate) prev_view_proj: Option<Mat4>,
    /// Actual NDC shifts paired with the current/previous jittered view-projections.
    /// Keep these even while blur is disabled; toggling TAA must not invent velocity.
    pub(crate) current_jitter_ndc: [f32; 2],
    pub(crate) previous_jitter_ndc: [f32; 2],
    /// Camera-to-world orientation, separate from the existing culling/lighting heuristics.
    pub(crate) previous_motion_basis: Option<glam::Mat3>,
    pub(crate) prev_pre_taa_signature: u64,
    prev_ssr_trace_distance: f32,
    /// Позиция камеры прошлого кадра: окклюзионный тест считает глубину
    /// передней точки сферы (самоокклюзия иначе неизбежна на близких
    /// дистанциях — см. cull.wgsl).
    pub(crate) prev_camera_pos: Option<Vec3>,
    /// Клип-плоскости проекции прошлого кадра: репроекция истории
    /// froxel-тумана восстанавливает view-глубину из clip_prev.z
    /// (fog_scatter.wgsl, слоты hm1.w/hm2.w FogParams). None — первый
    /// кадр/сброс: в uniform уходят текущие near/far (история при этом
    /// всё равно невалидна — prev_view_proj = None отсекает репроекцию).
    pub(crate) prev_cam_near: Option<f32>,
    pub(crate) prev_cam_far: Option<f32>,
    /// Направление взгляда прошлого кадра: хорда |fwd − prev_fwd| ≈ угол
    /// поворота; вместе с |Δpos| — метрика скорости камеры для заморозки
    /// фазы на статике и reactive TAA тумана (fog_params.wind.w).
    pub(crate) prev_camera_fwd: Option<Vec3>,
    /// Пирамида глубины валидна для окклюзионного теста (cs_cull кадра N
    /// читает глубины кадра N−1): false у свежесозданного/после ресайза
    /// рендерера (пирамида неинициализирована — мусор дал бы массовый
    /// ложный отсев) и до конца первого render(). Сбрасывается при ресайзе
    /// (ensure_size вернул true), ставится в хвост render().
    pub(crate) pyramid_valid: bool,
    /// Shared-таргеты native async compute инициализированы для поколения
    /// `FrameResources::rt_shared_generation` (one-time graphics clear).
    /// Смена поколения (resize, в т.ч. через `overlay_view`, или normal-режим)
    /// требует повторной инициализации.
    pub(crate) shared_ready_generation: Option<u64>,
    /// The solar map is independent of viewport render targets. Never clear a
    /// cached cloud shadow on resize, normal-mode changes or sync/async switches.
    initialized_cloud_shadow: Option<TextureView>,
    /// Поколение размера RT прошлого кадра: resize через `overlay_view`
    /// пересоздаёт таргеты до encode, поэтому смотрим счётчик, а не возврат
    /// `ensure_size`.
    pub(crate) last_size_generation: u64,
    /// Каскады прошлого кадра (репроекция теневого TAA, фаза 5b).
    pub(crate) prev_csm: Option<[Mat4; 4]>,
    /// Ключ кадра для reset накопления path tracer'а: камера + режим.
    pub(crate) pt_prev_key: Option<u64>,
    pub(crate) profiler_stream_id: u64,
    pub(crate) profiler_transport_prior: bool,
    pub(crate) transport_prev: Option<crate::resources::transport_links::History>,
    /// Ключ кадра для reset накопителя SSRTGI (камера всегда в ключе —
    /// накопление статичное, см. gi_scene_key).
    pub(crate) gi_prev_key: Option<u64>,
    pub(crate) gi_sh_prev_key: Option<u64>,
    /// Бейк reflection-пробы (этап В плана «отражения объектами сцены»):
    /// заказ форсированного захвата слота в ближайшем кадре (prepare читает
    /// вместо rolling) + ответ после submit (service_probe_bake читает слои
    /// куба). Носитель — рендер-поток (Job::Frame.probe_bake).
    pub(crate) probe_bake: Option<(usize, std::sync::mpsc::Sender<Result<Vec<u8>, String>>)>,
    /// Слоты куб-кэша, в которые уже залиты запечённые пиксели (ключ —
    /// Arc-указатель данных): смена ассета/слота — перезаливка.
    pub(crate) realtime_probe_sky: [Option<u64>; crate::snapshot::MAX_REFLECTION_PROBES],
    pub(crate) probe_baked_uploaded: [Option<usize>; crate::snapshot::MAX_REFLECTION_PROBES],
    /// Ключ кадра для reset темпорального накопителя SSR (Этап 3 плана
    /// «аналог HDRP»): камера в ключ НЕ входит — история репроецируется
    /// по velocity/prev_view_proj (как у TAA/тумана), ресет по сцене/
    /// режиму/размеру (см. ssr_acc_scene_key).
    pub(crate) ssr_acc_prev_key: Option<u64>,
    /// Ключ настроек тумана прошлого кадра (fog_scene_key): смена плотности/
    /// лент/объёмов/солнца/near/far/проекции/размера таргета ставит вес
    /// нового кадра 1.0 — EMA-история froxel-тома сбрасывается на кадр.
    pub(crate) fog_prev_key: Option<u64>,
    /// Серийник мира прошлого кадра: смена — мир заменён целиком (загрузка
    /// сцены), история TAA/CSM невалидна независимо от источника вида.
    pub(crate) prev_scene_serial: u64,
    /// Масштаб внутреннего рендера (фаза 3: апскейл; 1.0 = натив).
    pub(crate) render_scale: f32,
    /// Масштаб последнего кадра (эффективный — из снапшота, если валиден):
    /// overlay_view опережающее пересоздаёт таргеты до paint_ui, чтобы
    /// overlay не отставал от свопчейна на кадр при ресайзе/смене scale.
    last_scale: f32,
    /// Время прошлого кадра (dt для адаптации автоэкспозиции).
    pub(crate) prev_time_s: f32,
    /// Гистерезис выбора LOD (49c): стабильный id объекта → уровень
    /// прошлого кадра. Чистится при разрастании (объекты удалены).
    pub(crate) lod_state: std::collections::HashMap<u64, u8>,
    /// Трансформы прошлого кадра по object_id — флаг moved для записи
    /// инстанса (окклюзионный куллинг не тестирует движущиеся объекты
    /// против пирамиды прошлого кадра). Обновляется в upload_scene_assets.
    pub(crate) prev_models: std::collections::HashMap<u64, Mat4>,
    /// Visible projectors in the last encoded frame, independent of sort order.
    pub(crate) prev_decal_models: std::collections::HashMap<u64, Mat4>,
    /// Палитры скиннинга прошлого кадра по object_id. В отличие от
    /// prev_model здесь сохраняется именно скелетная деформация для velocity.
    pub(crate) prev_skin_blocks:
        std::collections::HashMap<u64, super::renderer_prepare::PreviousSkinBlock>,
    pub(crate) prev_morph_weights: crate::raster_morph::MorphHistory,
    /// object_id инстансов последнего кадра — зеркало записей instances
    /// buffer; пара к readback флагов окклюзии (сборка OcclusionFlags).
    pub(crate) last_instance_ids: Vec<u64>,
    /// Переиспользуемые CPU-буферы записей кадра: без Vec на каждый инстанс
    /// и без повторного выделения всего массива в установившемся кадре.
    pub(crate) scratch_instance_data: Vec<f32>,
    // Previous CPU records mirror the persistent GPU instance pool.
    pub(crate) scratch_instance_changed: Vec<bool>,
    // Slots whose bounds were overwritten by GPU RT refits last frame.
    pub(crate) instance_gpu_dirty: Vec<bool>,
    pub(crate) gpu_cluster_cull_last_frame: bool,
    pub(crate) scratch_record_inputs: Vec<super::frame_data::InstanceRecordInput>,
    pub(crate) cached_instance_snapshots: Vec<InstanceSnapshot>,
    pub(crate) cached_record_inputs: Vec<super::frame_data::InstanceRecordInput>,
    pub(crate) cached_mesh_generations: Vec<u64>,
    /// Static scene fast path uses the same canonical GPU instance buffer and
    /// existing CPU mirror; extraction change batches invalidate it.
    /// True if no Object record needs CPU-side skin/morph/solver refresh.
    /// GPU shader deformation itself remains GPU-owned and does not invalidate
    /// unchanged CPU Object records.
    pub(crate) cached_instance_fast_safe: bool,
    /// Indices with a previous-frame moved flag; they must transition back
    /// to stationary even when World emits no new TransformChanged event.
    pub(crate) cached_instance_recent_moved: Vec<usize>,
    /// Stable generational handles resolve to existing dense GPU Object slots.
    pub(crate) instance_database: InstanceDatabase,
    /// Synchronises the existing GPU asset registries only on library changes.
    pub(crate) scene_asset_database: super::scene_asset_database::SceneAssetDatabase,
    pub(crate) cached_instance_revision: u64,
    pub(crate) cached_planar_routing: [Option<u64>; crate::snapshot::MAX_PLANAR_CAPTURES],
    pub(crate) cached_instance_scene_serial: u64,
    pub(crate) cached_instance_scene_version: u64,
    pub(crate) cached_instance_view_proj: Mat4,
    pub(crate) cached_instance_lod_enabled: bool,
    pub(crate) cached_instance_lod_bias: f32,
    pub(crate) cached_instance_gpu_cull: bool,
    pub(crate) cached_instance_gpu_eligibility: Vec<bool>,
    pub(crate) cached_instance_camera_visibility: Vec<u8>,
    pub(crate) cached_instance_meshes: std::sync::Weak<crate::mesh::MeshLibrary>,
    // CPU mirrors for incremental graph parameter and graph membership uploads.
    pub(super) graph_pages: super::renderer_encode::GraphPageMirror,
    pub(super) graph_sources: super::bucket_membership::ResidentBucketSources,
    /// Immutable shadow allocation populations; refreshed from extraction dirty events.
    pub(crate) shadow_caster_counts: resources::ShadowCasterCountsCache,
    /// Per-mesh/region canonical PBR capacities, changed only by the instance journal.
    pub(crate) pbr_slot_population: resources::PbrSlotPopulationCache,
    pub(super) sided_budget: super::pbr_budget::SidedBudget,
    pub(super) graph_membership: super::bucket_membership::BucketMembership,
    pub(super) draw_cones: super::draw_cones::RangeConeCache,
    pub(super) graph_eligibility: super::bucket_membership::ResidentCullEligibility,
    pub(super) graph_eligibility_meshes: std::sync::Weak<MeshLibrary>,
    pub(crate) scratch_surface_params: Vec<u32>,
    pub(crate) scratch_material_params: Vec<u32>,
    pub(crate) scratch_surface_params_changed: Vec<bool>,
    pub(crate) scratch_material_params_changed: Vec<bool>,
    pub(crate) cached_custom_layout_hash: u64,
    pub(crate) cached_custom_surface_defaults: Vec<u32>,
    pub(crate) cached_custom_material_defaults: Vec<u32>,
    pub(crate) cached_custom_surface_values: Vec<u32>,
    pub(crate) cached_custom_material_values: Vec<u32>,
    pub(crate) cached_custom_sections: Vec<u32>,
    /// Readback флагов окклюзии: staging буфер в полёте + флаг готовности
    /// (колбэк map_async), ждущий подбора в service_occlusion_flags.
    pub(crate) occl_flags_inflight:
        Option<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicU8>)>,
    /// Readback статистики окклюзии (слово [0] occl_stats, лог раз в секунду):
    /// staging в полёте + флаг готовности. Тот же неблокирующий паттерн,
    /// что у флагов, — блокирующий poll(wait_indefinitely) жрал до пары
    /// GPU-кадров хвоста кадра (рывок темпа раз в секунду).
    pub(crate) occl_stats_inflight:
        Option<(wgpu::Buffer, std::sync::Arc<std::sync::atomic::AtomicU8>)>,
    /// Последние готовые флаги окклюзии (для extract/отчёта).
    pub(crate) occl_flags_ready: Option<std::sync::Arc<crate::render_graph::OcclusionFlags>>,
    /// Число инстансов, выкинутых из CPU-бакетов флагами окклюзии в последнем
    /// кадре (наблюдаемость отсева для смока и лога).
    pub(crate) occl_skipped: usize,
    /// Выбор уровня кадра (49e): параллель snapshot.instances — (уровень,
    /// принудительный). Один расчёт на кадр, до записей и бакетов.
    pub(crate) frame_lods: Vec<(u8, bool)>,
    /// Мировые bounds из уже построенных instance records: CPU graph-cull
    /// использует те же сферы, что GPU cull, без повторного расчёта.
    pub(crate) frame_bounds: Vec<[f32; 4]>,
    /// План тесселяции кадра: меш → настройки (из материалов инстансов).
    /// Один расчёт в prepare до LOD/записей — границы инстансов раздуты,
    /// аргументы cull-слотов и бинд-группы учитывают тесселированный LOD0.
    pub(crate) tess_plan:
        std::collections::HashMap<crate::mesh::MeshId, super::frame_data::TessPlanEntry>,
    /// Оффскрин-превью мешей для Content Browser (этап 9c), лениво.
    pub(crate) preview: Option<crate::preview::Preview>,
    /// Мини-Renderer превью материал-шаров (SG7d): полный конвейер на 128²,
    /// лениво; таргет — offscreen Rgba8UnormSrgb (readback без BGRA-свапа).
    pub(crate) sg_preview: Option<(Box<Renderer>, wgpu::Texture, wgpu::TextureView)>,
    /// Превью compute-графов (П.2): dispatch в storage-цель 256², лениво.
    pub(crate) compute_preview: Option<crate::compute_preview::ComputePreview>,
    /// Отчёт последнего кадра (RG-a): render() складывает его сюда, в общую
    /// ячейку UI-потока его кладёт владелец ПОСЛЕ дозаписи таймингов хвоста
    /// (submit/present) — иначе UI хватает непроставленный отчёт (призраки
    /// с encode/submit = 0). Превью-рендереры без внешнего владельца: отчёт
    /// просто мертв со следующим кадром.
    last_draw_capacity_error: Option<String>,
    pub(crate) pending_report: Option<crate::render_graph::FrameReport>,
    /// CPU-подготовка последнего кадра (prep в render()) — в отчёт её
    /// вписывает take_frame_report.
    pub(crate) last_prep_ms: f32,
    pub(crate) last_prep_breakdown: PrepBreakdown,
    pub(crate) last_encode_breakdown: EncodeBreakdown,
    /// Содержимое GI-прокси уже записано в буфер текущей вместимости.
    /// Ключ хэширует фактические входы, включая Play-трансформы.
    pub(crate) gi_proxy_cache: GiProxyCache,
    pub(super) ssrtgi_provider: super::hybrid_scene::SceneProvider,
    pub(super) ssrtgi_hybrid_state: super::ssrtgi_hybrid::Route,
    pub(super) hybrid_scene: super::hybrid_scene::SceneProvider,
    pub(super) terrain_sdf: super::terrain_sdf::TerrainCache,
    pub(super) sdf_clipmap: super::sdf_clipmap::RendererClipmap,
    pub(crate) ray_scene: crate::raytracing::RaySceneCache,
    /// GPU-таймер кадра (этап 3): Some только при поддержке устройством
    /// TIMESTAMP_QUERY; пассы пишут таймстампы, только когда галка
    /// «Профайлера» включена (graphon_render::gpu_timer::gpu_timing_enabled).
    pub(crate) gpu_timer: Option<crate::gpu_timer::GpuTimer>,
    /// Observed GPU work outside the numbered scene stages (per encoder frame).
    pub(crate) execution_pre_scene: Vec<&'static str>,
    pub(crate) gpu_prep_pairs: crate::render_graph::PassPairKeys,
    /// Кольцо крупных staging-uploads для render_batched. Включено по умолчанию;
    /// `GRAPHON_UPLOAD_BELT=0` сохраняет direct-write для A/B и отката.
    /// Используется только в render_batched; legacy render пишет через Queue.
    pub(crate) upload_belt: Option<wgpu::util::StagingBelt>,
    /// `GRAPHON_UPLOAD_BELT=large` ограничивает belt крупными записями для A/B.
    pub(crate) upload_belt_all_writes: bool,
}

/// Свет шар-превью материалов: подобран на глаз под эталонную сцену
/// (intensity ≈ солнце сцены, но без теней/GI — только hemi-фоллбэк).
/// intensity/sun_size переиспользуются тестами pt/gi scene-key.
pub(crate) const PREVIEW_SUN_INTENSITY: f32 = 1.4;
pub(crate) const PREVIEW_SUN_SIZE: f32 = 0.14;
const PREVIEW_AMBIENT_SKY: f32 = 0.16;
pub(crate) const PREVIEW_AMBIENT_GROUND: f32 = 0.06;

impl Renderer {
    /// Override the runtime capture quota for this renderer (including headless QA).
    pub fn set_planar_capture_budget(&mut self, captures: usize) {
        self.resources.planar_updates.budget_override = Some(captures.clamp(1, crate::snapshot::MAX_PLANAR_CAPTURES));
    }

    /// A renderer-local budget; never mutates editor/project preferences.
    pub fn set_hybrid_refraction_budget(&mut self, bytes: u64) {
        self.resources.hybrid.set_budget(bytes);
    }

    /// Compare compact fragment IDs against full-width storage without changing
    /// layer count, depth precision, or compositing.
    pub fn set_hybrid_refraction_compact_ids(&mut self, enabled: bool) {
        self.resources.hybrid.set_compact_ids(enabled);
    }

    /// GPU selection is immediate. The optional counters here are the latest completed readback.
    pub fn fog_field_stats(&self) -> crate::resources::fog_media::FogFieldStats {
        self.resources.fog_fields.stats
    }
    pub fn invalidate_fog_history(&mut self) {
        self.fog_prev_key = None;
    }
    pub fn transparency_status(&self, requested: crate::snapshot::TransparencyMode) -> String {
        self.resources.hybrid_status(requested)
    }

    /// Runtime GPU scatter counters without a GPU-to-CPU instance readback.
    pub fn procedural_scatter_metrics(&self) -> crate::procedural_scatter::ScatterMetrics {
        self.scatter_metrics
    }

    /// ВРЕМЕННАЯ диагностика: сырой дамп gbuffer1 и light_buffer (float).
    pub fn debug_dump_targets(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dir: &std::path::Path,
    ) {
        let mut targets: Vec<(String, wgpu::Texture)> = vec![
            ("gbuffer1".into(), self.resources.rt.gbuffer1_tex.clone()),
            ("gbuffer0".into(), self.resources.rt.gbuffer0_tex.clone()),
            // Planar reflections (Этап 5): зеркальный кадр воды.
            (
                "planar_reflect".into(),
                self.resources.planar_debug_texture().clone(),
            ),
            // Тени солнца в зеркале (Э4): мини-атлас — диагностика марша.
            (
                "planar_shadow_atlas".into(),
                self.resources.planar_shadow_atlas.clone(),
            ),
        ];
        for label in [
            "light buffer",
            "velocity",
            "ssao",
            "shadow vis",
            "taa a",
            "taa b",
            "gbuffer2",
            "depth",
            "depth merged",
        ] {
            if let Some((tex, _, _)) = self.readback_source(label) {
                targets.push((label.replace(' ', "_"), tex));
            }
        }
        for (name, tex) in &targets {
            let size = tex.size();
            let bpp = tex.format().block_copy_size(None).unwrap_or(4);
            let bpr = (size.width * bpp as u32 + 255) & !255;
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("debug dump"),
                size: (bpr * size.height) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = device.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bpr),
                        rows_per_image: None,
                    },
                },
                size,
            );
            queue.submit([enc.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            if rx.recv().is_ok() {
                let data = buf.slice(..).get_mapped_range().expect("map range");
                let mut out = Vec::new();
                for row in 0..size.height {
                    let s = (row * bpr) as usize;
                    out.extend_from_slice(&data[s..s + (size.width * bpp as u32) as usize]);
                }
                drop(data);
                let _ = std::fs::write(dir.join(format!("raw_{}.bin", name)), &out);
                let _ = std::fs::write(
                    dir.join(format!("raw_{}.meta", name)),
                    format!(
                        "{}x{} {:?}
",
                        size.width,
                        size.height,
                        tex.format()
                    ),
                );
            }
            buf.unmap();
        }
    }
    /// Publish final GPU positions, normals and tangents from a deformable
    /// solver. No GPU->CPU transfer occurs. A MeshId must have one deformed
    /// owner; multiple objects sharing topology use distinct MeshIds that
    /// still intern the same static GPU index buffer.
    pub fn publish_gpu_deformable(
        &mut self,
        stream: crate::deformable_gpu::GpuDeformableStream,
    ) -> Result<(), String> {
        self.resources.deformable_gpu.publish(stream)
    }

    /// Bind textures, samplers and buffers used by a raw WGSL vertex module
    /// on the deformable's final GPU stream. Original user group/binding
    /// numbers are automatically mapped to the post-solver compute layout.
    pub fn set_gpu_deformable_vertex_resources(
        &mut self,
        mesh: crate::mesh::MeshId,
        bindings: Vec<crate::PostModifierBinding>,
    ) {
        self.resources
            .deformable_gpu
            .set_vertex_resources(mesh, bindings);
    }

    pub fn clear_gpu_deformable_vertex_resources(&mut self, mesh: crate::mesh::MeshId) {
        self.resources.deformable_gpu.clear_vertex_resources(mesh);
    }

    /// Set the transparent motion coverage multiplier for a final-local
    /// deformable mesh. Combined with interpolated vertex-color alpha.
    pub fn set_gpu_deformable_motion_alpha(&mut self, mesh: crate::mesh::MeshId, alpha: f32) {
        self.resources
            .deformable_gpu
            .set_transparent_motion_alpha(mesh, alpha);
    }

    pub fn remove_gpu_deformable(&mut self, object_id: u64) {
        self.resources.deformable_gpu.remove(object_id);
    }

    pub fn clear_gpu_deformables(&mut self) {
        self.resources.deformable_gpu.clear();
    }

    pub fn new(
        device: &Device,
        target_format: wgpu::TextureFormat,
        size: (u32, u32),
        render_scale: f32,
    ) -> Self {
        // Верх 2.0 — brute-force SSAA против зернистости hashed alpha вблизи
        // (вариант «render scale» связки: внутренний кадр больше свопчейна,
        // blit даунсэмплит). Верх 0.25 — легаси-апскейл FSR1 (EASU+RCAS).
        let scale = render_scale.clamp(0.25, 2.0);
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
                // Старт с дефолтным режимом нормалей: prepare первого кадра
                // сверит его со снапшотом и при необходимости пересоберёт
                // таргеты/пайплайны (ensure_gbuffer_normals_mode).
                crate::passes::gbuffer::NormalsMode::default(),
            ),
            probe_bake: None,
            realtime_probe_sky: [None; crate::snapshot::MAX_REFLECTION_PROBES],
            probe_baked_uploaded: [None; crate::snapshot::MAX_REFLECTION_PROBES],
            scatter_gpu: None,
            scatter_metrics: Default::default(),
            frame_index: 0,
            directional_sh_requested: RuntimeKey::DirectionalSh.enabled(),
            lod_state: std::collections::HashMap::new(),
            prev_models: std::collections::HashMap::new(),
            prev_decal_models: std::collections::HashMap::new(),
            prev_skin_blocks: std::collections::HashMap::new(),
            prev_morph_weights: Default::default(),
            last_instance_ids: Vec::new(),

            scratch_instance_data: Vec::new(),
            scratch_instance_changed: Vec::new(),
            instance_gpu_dirty: Vec::new(),
            gpu_cluster_cull_last_frame: false,
            scratch_record_inputs: Vec::new(),
            cached_instance_snapshots: Vec::new(),
            cached_record_inputs: Vec::new(),
            cached_mesh_generations: Vec::new(),
            cached_instance_fast_safe: false,
            cached_instance_recent_moved: Vec::new(),
            instance_database: InstanceDatabase::default(),
            scene_asset_database: Default::default(),
            cached_instance_revision: 0,
            cached_planar_routing: Default::default(),
            cached_instance_scene_serial: 0,
            cached_instance_scene_version: 0,
            cached_instance_view_proj: Mat4::IDENTITY,
            cached_instance_lod_enabled: false,
            cached_instance_lod_bias: 0.0,
            cached_instance_gpu_cull: false,
            cached_instance_gpu_eligibility: Vec::new(),
            cached_instance_camera_visibility: Vec::new(),
            cached_instance_meshes: std::sync::Weak::new(),
            graph_pages: Default::default(),
            graph_sources: Default::default(),
            shadow_caster_counts: Default::default(),
            pbr_slot_population: Default::default(),
            sided_budget: Default::default(),
            graph_membership: Default::default(),
            draw_cones: Default::default(),
            graph_eligibility: Default::default(),
            graph_eligibility_meshes: Default::default(),
            scratch_surface_params: Vec::new(),
            scratch_material_params: Vec::new(),
            scratch_surface_params_changed: Vec::new(),
            scratch_material_params_changed: Vec::new(),
            cached_custom_layout_hash: 0,
            cached_custom_surface_defaults: Vec::new(),
            cached_custom_material_defaults: Vec::new(),
            cached_custom_surface_values: Vec::new(),
            cached_custom_material_values: Vec::new(),
            cached_custom_sections: Vec::new(),
            occl_flags_inflight: None,
            occl_stats_inflight: None,
            occl_flags_ready: None,
            occl_skipped: 0,
            frame_lods: Vec::new(),
            frame_bounds: Vec::new(),
            tess_plan: std::collections::HashMap::new(),
            shadow_point_faces: 0,
            shadow_cascade_count: 0,
            prev_shadow_key: None,
            prev_probes: Vec::new(),
            shadow_ids_written: 0,
            prev_view_proj: None,
            current_jitter_ndc: [0.0; 2],
            previous_jitter_ndc: [0.0; 2],
            previous_motion_basis: None,
            prev_pre_taa_signature: 0,
            prev_ssr_trace_distance: 0.0,
            prev_camera_pos: None,
            prev_cam_near: None,
            prev_cam_far: None,
            prev_camera_fwd: None,
            pyramid_valid: false,
            shared_ready_generation: None,
            initialized_cloud_shadow: None,
            last_size_generation: 0,
            prev_csm: None,
            pt_prev_key: None,
            profiler_stream_id: crate::profiler_export::new_stream_id(),
            profiler_transport_prior: false,
            transport_prev: None,
            ssr_acc_prev_key: None,
            gi_prev_key: None,
            gi_sh_prev_key: None,
            fog_prev_key: None,
            prev_scene_serial: 0,
            render_scale: scale,
            last_scale: scale,
            prev_time_s: 0.0,
            preview: None,
            sg_preview: None,
            compute_preview: None,
            last_draw_capacity_error: None,
            pending_report: None,
            last_prep_ms: 0.0,
            last_prep_breakdown: PrepBreakdown::default(),
            last_encode_breakdown: EncodeBreakdown::default(),
            gi_proxy_cache: GiProxyCache::default(),
            ssrtgi_provider: Default::default(),
            ssrtgi_hybrid_state: Default::default(),
            hybrid_scene: Default::default(),
            terrain_sdf: super::terrain_sdf::TerrainCache::default(),
            sdf_clipmap: Default::default(),
            ray_scene: crate::raytracing::RaySceneCache::default(),
            gpu_timer: device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY)
                .then(|| crate::gpu_timer::GpuTimer::new(device)),
            execution_pre_scene: Vec::new(),
            gpu_prep_pairs: Vec::new(),
            upload_belt: (RuntimeKey::UploadBelt.text() != "0")
                .then(|| wgpu::util::StagingBelt::new(device.clone(), UPLOAD_BELT_CHUNK_BYTES)),
            upload_belt_all_writes: RuntimeKey::UploadBelt.text() != "large",
        }
    }

    /// Отчёт последнего кадра: забирает владелец Renderer'а (рендер-поток),
    /// дозаписывает тайминги хвоста (submit/present/pacing) и только потом
    /// публикует в ячейку UI-потока. До первого render() — None.
    pub fn take_frame_report(&mut self) -> Option<crate::render_graph::FrameReport> {
        let mut report = self.pending_report.take()?;
        let (scheduled, resident, reused_clean, dirty_deferred, invalid_no_published, budget) =
            self.resources.planar_updates.counts();
        let mem = self.resources.planar_memory_stats();
        report.planar = Some(crate::render_graph::PlanarFrameStats {
            scheduled, resident, reused_clean, dirty_deferred, invalid_no_published, budget,
            capture_bytes: mem.capture_bytes, publication_bytes: mem.publication_bytes,
            atlas_bytes: mem.atlas_bytes, buffer_bytes: mem.buffer_bytes, dummy_bytes: mem.dummy_bytes,
        });
        report.transparency_status = Some(
            self.resources
                .hybrid_status(self.resources.hybrid.requested),
        );
        report.resolved_profiler_audit = self
            .resources
            .webray_profile
            .audit_export
            .as_ref()
            .and_then(|r| r.take(self.profiler_stream_id));
        report.resolved_profiler_gpu = self
            .gpu_timer
            .as_mut()
            .and_then(|t| t.resolved_sample.take());
        report.prep_ms = self.last_prep_ms;
        report.prep_parts = self.last_prep_breakdown;
        report.encode_parts = self.last_encode_breakdown;
        Some(report)
    }

    /// Пофазовая подготовка последнего кадра для performance-smoke.
    /// Test-only readback source for same-frame raw-sample Wavefront parity.
    pub fn wavefront_validation_buffer(&self) -> Option<(wgpu::Buffer, u64)> {
        self.resources.wavefront.validation_buffer()
    }

    /// Optional GPU sources for an explicit Ambient Cube capture. No copy, map,
    /// CPU scan or fence is performed by the render loop. The second buffer's
    /// leading vec4 encodes sphere and OBB counts (geometry descriptor prefix).
    pub fn ambient_cube_diagnostic_buffers(&self) -> Option<(&wgpu::Buffer, &wgpu::Buffer)> {
        let cube = &self.resources.rt.ambient_cube;
        let arena = if cube.hybrid.active {
            self.resources.ssrtgi_hybrid.ready()?.arena
        } else {
            &self.resources.gi_proxy_buffer
        };
        cube.ready().then_some((&cube.table, arena))
    }

    /// QA only: after an encoded Hybrid cube compaction, x is the actual number
    /// of dirty workgroups (0..32). On a sleeping frame no dispatch was encoded;
    /// see SsrtgiHybridStatus::ambient_update_planned instead of reading stale args.
    pub fn ambient_cube_hybrid_indirect(&self) -> Option<&wgpu::Buffer> {
        self.resources.rt.ambient_cube.hybrid.args()
    }

    pub fn foliage_gpu_buffers(&self) -> crate::foliage::FoliageGpuBuffers<'_> {
        self.resources.foliage_gpu.buffers()
    }
    /// Current GPU descriptor, rejecting stale generations and unavailable compound planes.
    pub fn material_texture_descriptor(
        &self,
        role: crate::resources::TextureRole,
        id: u32,
        generation: u64,
    ) -> Option<crate::resources::GpuTextureDescriptor> {
        self.resources
            .checked_texture_descriptor(role, id, generation)
    }

    /// On-demand material texture diagnostics. Scans logical IDs after sync.
    pub fn material_texture_memory(&self) -> crate::resources::MaterialTextureMemory {
        self.resources.material_texture_memory()
    }

    pub fn prep_breakdown(&self) -> PrepBreakdown {
        self.last_prep_breakdown
    }

    /// Number of initialized lightweight and triangle trace pipelines, respectively.
    pub fn ray_pipeline_counts(&self) -> [usize; 2] {
        [false, true].map(|triangles| {
            let r = &self.resources;
            [
                r.gi_trace_pipeline
                    .is_ready(triangles, r.terrain_sdf_published),
                r.gi_directional_trace_pipeline
                    .is_ready(triangles, r.terrain_sdf_published),
                r.ssr_fallback_pipeline
                    .is_ready(triangles, r.terrain_sdf_published),
                r.pt_trace_pipeline
                    .is_ready(triangles, r.terrain_sdf_published),
                r.gtao_main_pipeline
                    .is_ready(triangles, r.terrain_sdf_published),
            ]
            .into_iter()
            .filter(|ready| *ready)
            .count()
        })
    }

    /// Explicit prewarming of a future backend. Workers share the same device-local
    /// cache as the render stages and never publish a partially compiled pipeline.
    pub fn prewarm_ray_pipelines(
        &self,
        device: &Device,
        triangles: bool,
    ) -> Vec<std::thread::JoinHandle<()>> {
        let r = &self.resources;
        let mut jobs = vec![
            r.gi_trace_pipeline
                .prewarm(triangles, r.terrain_sdf_published),
            r.ssr_fallback_pipeline
                .prewarm(triangles, r.terrain_sdf_published),
            r.pt_trace_pipeline
                .prewarm(triangles, r.terrain_sdf_published),
            r.gtao_main_pipeline
                .prewarm(triangles, r.terrain_sdf_published),
        ];
        let limits = device.limits();
        if limits.max_color_attachments >= 5 && limits.max_color_attachment_bytes_per_sample >= 40 {
            jobs.push(
                r.gi_directional_trace_pipeline
                    .prewarm(triangles, r.terrain_sdf_published),
            );
        }
        jobs.into_iter().flatten().collect()
    }

    /// Optional startup prewarm; normal startup compiles only active passes.
    pub fn prewarm_requested_ray_pipelines(&self, device: &Device) {
        match RuntimeKey::RtPrewarm.text().as_ref() {
            "proxy" => {
                drop(self.prewarm_ray_pipelines(device, false));
            }
            "triangles" => {
                drop(self.prewarm_ray_pipelines(device, true));
            }
            "all" => {
                drop(self.prewarm_ray_pipelines(device, false));
                drop(self.prewarm_ray_pipelines(device, true));
            }
            _ => {}
        }
    }

    /// Queue active expensive variants before scene preparation. The actual
    /// pass waits on the same OnceLock if the worker has not finished yet.
    fn prewarm_active_ray_pipelines(
        &self,
        device: &Device,
        snapshot: &RenderSnapshot,
        plan: &EncodePlan,
        directional: bool,
    ) {
        if !snapshot.ray_backend.uses_triangles() || !RuntimeKey::RtAsync.enabled() {
            return;
        }
        let active = |name| {
            self.stages
                .iter()
                .enumerate()
                .any(|(i, stage)| stage.name == name && plan.skips[i].is_none())
        };
        let r = &self.resources;
        if active("shadow_taa") && super::frame_data::needs_contact_hybrid(snapshot) {
            r.contact_shadows.prewarm_hybrid(
                snapshot.shadows.contact.max_local_lights > 0
                    && snapshot.lights.iter().any(|l| l.contact[0] > 0.0),
                snapshot.direct_sun().is_some(),
                r.terrain_sdf_published,
            );
        }
        if active("ssr") && snapshot.ssr_enabled {
            let _ = r
                .ssr_fallback_pipeline
                .prewarm(true, r.terrain_sdf_published);
        }
        if active("path_trace")
            && (snapshot.indirect_enabled
                || matches!(
                    snapshot.debug_view,
                    crate::DebugView::Indirect | crate::DebugView::PathTrace
                ))
        {
            if snapshot.debug_view != crate::DebugView::PathTrace
                || !crate::raytracing::wavefront::enabled()
            {
                let _ = r.pt_trace_pipeline.prewarm(true, r.terrain_sdf_published);
            }
        }
        if active("ssao")
            && super::frame_data::needs_rtao(snapshot)
            && snapshot.free_compute.is_empty()
            && snapshot.compute_graphs.is_empty()
        {
            let _ = r.gtao_main_pipeline.prewarm(true, r.terrain_sdf_published);
        }
        if active("gi_trace") && super::frame_data::needs_gi_triangle_trace(snapshot) {
            let limits = device.limits();
            if directional
                && limits.max_color_attachments >= 5
                && limits.max_color_attachment_bytes_per_sample >= 40
            {
                let _ = r
                    .gi_directional_trace_pipeline
                    .prewarm(true, r.terrain_sdf_published);
            } else {
                let _ = r.gi_trace_pipeline.prewarm(true, r.terrain_sdf_published);
            }
        }
    }

    /// Prepared native instances, excluding the dummy/fallback TLAS.
    /// A zero count means the renderer is not using a populated native scene.
    pub fn native_ray_scene_instances(&self) -> usize {
        self.resources
            .native_rt
            .as_ref()
            .map_or(0, |rt| rt.active_instances())
    }

    /// Внешние интервалы encode последнего кадра для performance-smoke.
    pub fn encode_breakdown(&self) -> EncodeBreakdown {
        self.last_encode_breakdown
    }

    /// Откат состояния кадра, который не доехал до present (partial/aborted
    /// native submit). Кадр не считается исполненным: `frame_index`
    /// откатывается, история TAA/CSM/PT/GI/SSR/тумана и пирамида глубины
    /// инвалидируются, невзведённый gpu-timer слот освобождается. Ресурсы
    /// (включая shared-инициализацию) не трогаются: следующий кадр
    /// пересоберёт их сам.
    pub fn abort_frame(&mut self) {
        self.resources.planar_updates.invalidate();
        // The discarded upload encoder may contain page data/tag publication.
        // Never allow CPU-predicted residency to survive an aborted frame.
        // The discarded upload encoder can contain the changed sky graph's
        // dynamic parameter page; do not skip that upload on retry.
        self.graph_pages.invalidate();
        self.resources.last_celestial = None;
        self.resources.sky_bake_hash = None;
        if let Some(shadow) = &mut self.resources.cloud_shadow {
            shadow.invalidate();
        }
        if let Some(air) = &mut self.resources.atmosphere {
            air.invalidate();
        }
        if let Some(c) = &mut self.resources.clouds {
            c.invalidate();
        }
        self.resources.env_spec_hash = None;
        self.realtime_probe_sky.fill(None);
        self.resources.indirect_frame_sky = None;
        self.resources.brdf_lut_ready = false;
        // A discarded first/transition GTAO command cannot have published neutral AO.
        self.resources
            .rt
            .ssao_neutralized
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.sdf_clipmap.abort();
        self.hybrid_scene.abort_frame();
        self.ssrtgi_provider.abort_frame();
        self.ssrtgi_hybrid_state.abort();
        self.resources.rt.ambient_cube.suspend_hybrid();
        self.resources.ssrtgi_hybrid.unbind();
        if let Some(native) = self.resources.native_rt.as_mut() {
            native.invalidate();
        }
        self.frame_index = self.frame_index.saturating_sub(1);
        self.prev_view_proj = None;
        self.prev_pre_taa_signature = 0;
        self.prev_skin_blocks.clear();
        self.prev_morph_weights.clear();
        self.prev_csm = None;
        self.prev_cam_near = None;
        self.prev_cam_far = None;
        self.prev_camera_fwd = None;
        self.pyramid_valid = false;
        self.pt_prev_key = None;
        self.transport_prev = None;
        self.gi_prev_key = None;
        self.gi_sh_prev_key = None;
        self.gi_proxy_cache.key = None;
        self.ray_scene.invalidate_upload();
        self.gpu_prep_pairs.clear();
        self.resources.tess_prepared_for_rt = false;
        // A discarded upload/graphics command buffer may contain the only
        // static tessellation dispatch. Restore pending work after abort.
        for state in self.resources.tess_states.values_mut() {
            state.pending = true;
        }
        self.ssr_acc_prev_key = None;
        self.fog_prev_key = None;
        // Следующий кадр обязан повторить scene-reset: серийник миров растёт
        // от 0, поэтому заведомо несовпадающее значение гарантирует
        // `scene_changed == true` в encode_frame (сброс истории сцены и
        // point-shadow атласа прежнего мира).
        self.prev_scene_serial = u64::MAX;
        if let Some(timer) = self.gpu_timer.as_mut() {
            timer.abort_frame();
        }
    }

    /// Диагностика кольца для upload_belt_smoke: подбирает готовые chunks и
    /// возвращает active/closed/free. Для полного учёта in-flight chunks вызывающий
    /// предварительно делает блокирующий `device.poll` после submit.
    pub fn upload_belt_debug(&mut self) -> Option<String> {
        self.upload_belt.as_mut().map(|belt| {
            belt.recall();
            format!("{belt:?}")
        })
    }

    /// Вью egui-оверлея UI (sRGB8, полного размера): рендер-поток рисует в
    /// него панели (paint_ui ДО renderer.render), финальный блит блендит
    /// поверх кадра. Опережающе гонит `ensure_size` тем же размером/scale,
    /// что получит следующий render(): overlay иначе отстаёт от свопчейна
    /// на кадр при ресайзе/смене render scale (scissor egui шире таргета —
    /// паника валидации). Возвращает клон вью — текстура может быть
    /// пересоздана прямо в этом вызове.
    pub fn overlay_view(
        &mut self,
        device: &wgpu::Device,
        target_size: (u32, u32),
    ) -> wgpu::TextureView {
        let scale = self.last_scale.clamp(0.25, 2.0);
        let internal = (
            ((target_size.0 as f32) * scale) as u32,
            ((target_size.1 as f32) * scale) as u32,
        );
        self.resources
            .ensure_size(device, (internal.0.max(1), internal.1.max(1)), target_size);
        self.resources.rt.overlay.clone()
    }

    /// Число инстансов, отсечённых окклюзией в последнем отрендеренном
    /// кадре (слово [0] occl_stats, пишет cs_cull). Блокирующий readback —
    /// только для синхронных callers (смоки); живой цикл зовёт
    /// [`Self::service_occlusion_stats`]. До первого кадра после создания
    /// рендерера возвращает None.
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

    /// Blocking diagnostic only: read the phase header and dense arrays after
    /// submitting a frame. Runtime culling never depends on this readback.
    pub fn occlusion_phase_readback(&self, device: &Device, queue: &Queue) -> Option<Vec<u32>> {
        let words = resources::CULL_PHASE_HEADER_WORDS
            + resources::CULL_PHASE_ARRAYS * self.resources.instance_capacity;
        let size = words * 4;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("occlusion phase diagnostic"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(
            self.resources.cull_buffer(),
            self.resources.graph_draw_capacity.cull_phase_words_base(
                self.resources.frame_mesh_count,
                self.resources.instance_capacity,
            ) * 4,
            &staging,
            0,
            size,
        );
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        rx.recv().ok()?.ok()?;
        let data = staging.slice(..).get_mapped_range().ok()?;
        Some(
            data.chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect(),
        )
    }

    /// Сервис readback статистики окклюзии — неблокирующий аналог
    /// [`Self::occlusion_stats`] для живого кадрового цикла: `start`
    /// (= true раз в секунду у рендер-потока) запускает copy+map, только
    /// если полёта нет; готовое значение подбирают последующие вызовы
    /// одним poll(Poll). Блокирующий wait_indefinitely в цикле жрал до
    /// пары GPU-кадров хвоста кадра — рывок темпа раз в секунду.
    pub fn service_occlusion_stats(
        &mut self,
        device: &Device,
        queue: &Queue,
        start: bool,
    ) -> Option<[u32; 6]> {
        let _ = device.poll(wgpu::PollType::Poll);
        if let Some((_, done)) = &self.occl_stats_inflight {
            let state = done.load(std::sync::atomic::Ordering::Acquire);
            if state != 0 {
                let (staging, _) = self.occl_stats_inflight.take().expect("inflight");
                if state == 1 {
                    let data = staging.slice(..).get_mapped_range().ok()?;
                    return Some(std::array::from_fn(|i| {
                        u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().expect("stat word"))
                    }));
                }
                log::warn!("readback статистики окклюзии отменён после ошибки map");
                return None;
            }
        }
        if start && self.occl_stats_inflight.is_none() {
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("occlusion stats readback"),
                size: 24,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(self.resources.occl_stats_buffer(), 0, &staging, 0, 24);
            queue.submit([encoder.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
            let done_cb = std::sync::Arc::clone(&done);
            staging
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    done_cb.store(
                        if result.is_ok() { 1 } else { 2 },
                        std::sync::atomic::Ordering::Release,
                    );
                });
            self.occl_stats_inflight = Some((staging, done));
        }
        None
    }

    /// Подбор готового маппинга inflight-стейджинга (без запуска новой
    /// копии). Неблокирующий: гоняет колбэки map_async одним poll(Poll).
    /// Смок зовёт ДО extract (флаги прошлого кадра применяются к этому).
    pub fn collect_occlusion_flags(&mut self, device: &Device) {
        let _ = device.poll(wgpu::PollType::Poll);
        if let Some((_, done)) = &self.occl_flags_inflight {
            let state = done.load(std::sync::atomic::Ordering::Acquire);
            if state != 0 {
                let (staging, _) = self.occl_flags_inflight.take().expect("inflight");
                if state != 1 {
                    log::warn!("readback флагов окклюзии отменён после ошибки map");
                    return;
                }
                let flags = staging.slice(..).get_mapped_range().ok().map(|data| {
                    data.chunks_exact(4)
                        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect::<Vec<u32>>()
                });
                if let Some(flags) = flags {
                    self.occl_flags_ready =
                        Some(std::sync::Arc::new(crate::render_graph::OcclusionFlags {
                            ids: self.last_instance_ids.clone(),
                            flags,
                        }));
                }
            }
        }
    }

    /// Сервис readback флагов окклюзии — вызывается рендер-потоком после
    /// submit'а кадра (рядом с service_gpu_timer): подбирает готовый
    /// маппинг и, если `start` (окклюзия включена) и полёта нет, запускает
    /// новый copy+map (64 КБ). При выключенной окклюзии только дренирует старый.
    pub fn service_occlusion_flags(&mut self, device: &Device, queue: &Queue, start: bool) {
        self.collect_occlusion_flags(device);
        if !start {
            // После повторного включения старые id/флаги другой камеры не
            // должны выкидывать геометрию: первый кадр идёт без отсева.
            self.occl_flags_ready = None;
            return;
        }
        if self.occl_flags_inflight.is_none() {
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("occlusion flags readback"),
                size: self.resources.instance_capacity * 4,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(
                self.resources.occl_flags(),
                0,
                &staging,
                0,
                self.resources.instance_capacity * 4,
            );
            queue.submit([encoder.finish()]);
            let done = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
            let done_cb = std::sync::Arc::clone(&done);
            staging
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    done_cb.store(
                        if result.is_ok() { 1 } else { 2 },
                        std::sync::atomic::Ordering::Release,
                    );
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
            if self.resources.webray_profile.audit_export.is_some() {
                let _ = device.poll(wgpu::PollType::Poll);
            }
            return;
        };
        let _ = device.poll(wgpu::PollType::Poll);
        timer.poll_ready();
        timer.begin_map();
    }

    /// Заказать бейк reflection-пробы (этап В): ближайший кадр захватит
    /// слот `slot` (вместо rolling-слота), после submit пиксели слоя куба
    /// (6 граней × PROBE_CUBE_MIPS, RGBA16F, строки дополнены до 256 Б —
    /// тот же layout, что у тела .gecube) уйдут в `respond`.
    pub fn request_probe_bake(
        &mut self,
        slot: usize,
        respond: std::sync::mpsc::Sender<Result<Vec<u8>, String>>,
    ) {
        self.probe_bake = Some((slot, respond));
    }

    /// Readback запечённого слоя после submit кадра (вызов —
    /// рендер-поток, после queue.submit кадра с форсированным слотом).
    /// Синхронный (как capture_png): редкий запрос, пауза кадра принята.
    pub fn service_probe_bake(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some((slot, respond)) = self.probe_bake.take() else {
            return;
        };
        let result = self.readback_probe_cube(device, queue, slot);
        let _ = respond.send(result);
    }

    /// Копия слоя куб-кэша пробы в плоский буфер: грани × мипы подряд,
    /// строки RGBA16F дополнены до 256 Б (контракт .gecube).
    fn readback_probe_cube(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        slot: usize,
    ) -> Result<Vec<u8>, String> {
        let size = crate::resources::PROBE_CUBE_SIZE;
        let mips = crate::resources::PROBE_CUBE_MIPS;
        // Раскладка блока грани: mip подряд, строка дополнена до 256.
        let mut mip_offsets = Vec::with_capacity(mips as usize);
        let mut face_bytes = 0u64;
        for m in 0..mips {
            mip_offsets.push(face_bytes);
            let w = (size >> m).max(1) as u64;
            let row = ((w * 8 + 255) / 256) * 256;
            face_bytes += row * w;
        }
        let total = face_bytes * 6;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("probe bake readback"),
            size: total,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("probe bake readback"),
        });
        for face in 0..6u32 {
            for m in 0..mips {
                let w = (size >> m).max(1);
                let row = ((w as u64 * 8 + 255) / 256) * 256;
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.resources.probe_cube_tex,
                        mip_level: m,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: slot as u32 * 6 + face,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &staging,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: face_bytes * face as u64 + mip_offsets[m as usize],
                            bytes_per_row: Some(row as u32),
                            rows_per_image: Some(w),
                        },
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: w,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).expect("жив"));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| format!("probe bake: poll: {e}"))?;
        rx.recv()
            .map_err(|e| format!("probe bake: map callback: {e}"))?
            .map_err(|e| format!("probe bake: map: {e}"))?;
        let data = staging
            .slice(..)
            .get_mapped_range()
            .map_err(|e| format!("probe bake: view: {e}"))?
            .to_vec();
        staging.unmap();
        Ok(data)
    }

    /// Experimental stage-3 toggle; UI/settings integration is stage 9.
    /// The actual resource lifecycle is decided during frame preparation.
    pub fn set_directional_sh_enabled(&mut self, enabled: bool) {
        self.directional_sh_requested = enabled;
    }

    /// Ручка таргета для readback-миниатюры панели «Конвейер» (RG-d):
    /// метки — label таргетов ("light buffer", "gbuffer0", "depth"…).
    pub fn readback_source(
        &self,
        label: &str,
    ) -> Option<(wgpu::Texture, wgpu::TextureFormat, (u32, u32))> {
        if label == "atmosphere panorama" {
            self.resources.atmosphere.as_ref()?;
            let tex = self.resources.sky_bake_tex.as_ref()?;
            return Some((tex.clone(), tex.format(), (tex.width(), tex.height())));
        }
        if label == "atmosphere transmittance" {
            let t = self.resources.atmosphere.as_ref()?.optical.texture();
            return Some((t.clone(), t.format(), (t.width(), t.height())));
        }
        if label == "SSRTGI fresh" {
            let t = self.resources.ssrtgi_hybrid.capture.as_ref()?;
            return Some((t.clone(), t.format(), (t.width(), t.height())));
        }
        self.resources
            .rt
            .readback_source(label)
            .or_else(|| self.resources.volume_runtime.readback(label))
    }

    /// Превью меша для Content Browser (этап 9c): рендер в оффскрин 128²
    /// и выгрузка RGBA8. Блокирует на readback — рендер-поток ограничивает
    /// число запросов за кадр. None — id вне библиотеки. Живой рендер-поток
    /// использует [`Self::render_preview_async`].
    pub fn render_preview(
        &mut self,
        device: &Device,
        queue: &Queue,
        library: &MeshLibrary,
        id: MeshId,
    ) -> Option<Vec<u8>> {
        let readback = self.render_preview_async(device, queue, library, id)?;
        Some(readback.wait(device).expect("readback превью"))
    }

    /// Превью меша без блокировки: рендер + copy + map_async, результат
    /// подбирается [`crate::preview::PreviewReadback::try_take`] позднее.
    pub fn render_preview_async(
        &mut self,
        device: &Device,
        queue: &Queue,
        library: &MeshLibrary,
        id: MeshId,
    ) -> Option<crate::preview::PreviewReadback> {
        self.render_preview_orbit_async(
            device,
            queue,
            library,
            id,
            40f32.to_radians(),
            28f32.to_radians(),
            2.6,
        )
    }

    /// Interactive asset inspector: render a model from a chosen orbit
    /// without affecting the camera or render targets of the main scene.
    pub fn render_preview_orbit_async(
        &mut self,
        device: &Device,
        queue: &Queue,
        library: &MeshLibrary,
        id: MeshId,
        yaw: f32,
        pitch: f32,
        distance: f32,
    ) -> Option<crate::preview::PreviewReadback> {
        if id.0 as usize >= library.len() {
            return None;
        }
        self.resources.ensure_meshes(device, library);
        // Preview libraries may not be the same as the current scene library.
        self.scene_asset_database
            .invalidate_meshes_if_different(library);
        let asset = library.asset(id);
        let gpu = self.resources.mesh(id);
        let preview = match self.preview.as_ref() {
            Some(p) => p,
            None => {
                self.preview = Some(crate::preview::Preview::new(device));
                self.preview.as_ref().unwrap()
            }
        };
        Some(preview.render_orbit_async(
            device,
            queue,
            gpu,
            asset.bounds_center,
            asset.bounds_radius,
            yaw,
            pitch,
            distance,
        ))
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
        self.render_compute_preview_async(device, queue, graph, textures, textures_data)?
            .wait(device)
    }

    /// Превью compute-графа без блокировки: dispatch, блит, copy и
    /// map_async; результат подбирается позднее.
    pub fn render_compute_preview_async(
        &mut self,
        device: &Device,
        queue: &Queue,
        graph: &crate::shader_graph::ShaderGraph,
        textures: &std::sync::Arc<crate::textures::TextureLibrary>,
        textures_data: &std::sync::Arc<crate::textures::TextureLibrary>,
    ) -> Result<crate::preview::PreviewReadback, String> {
        let preview = match self.compute_preview.as_ref() {
            Some(p) => p,
            None => {
                self.compute_preview = Some(crate::compute_preview::ComputePreview::new(device));
                self.compute_preview.as_ref().expect("только что вставлен")
            }
        };
        preview.render_async(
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
    #[allow(clippy::too_many_arguments)]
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
        let readback = self.render_material_preview_async(
            device,
            queue,
            uid,
            graph,
            textures,
            textures_data,
            resolve,
            params,
            mesh,
        )?;
        readback.wait(device).ok()
    }

    /// Превью материал-шара без блокировки: рендер мини-кадра, copy и
    /// map_async; результат подбирается [`crate::preview::PreviewReadback`]
    /// позднее на рендер-потоке. См. [`Self::render_material_preview`].
    #[allow(clippy::too_many_arguments)]
    pub fn render_material_preview_async(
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
    ) -> Option<crate::preview::PreviewReadback> {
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
        // Страница дефолтов/оверрайдов должна быть связана с дро-слотом:
        // иначе material.sg_params_key = 0 выбирает нулевую страницу и все
        // динамические ParamColor/ParamScalar в превью становятся нулями.
        let statics = graph.resolve_statics(params);
        let (params_page, _, params_key) = crate::shader_graph::params_page_with_texture_identities(
            graph,
            resolve,
            params,
            &mut |id, data, is_array| {
                let library = if data { textures_data } else { textures };
                library.material_shape_generation(id, is_array)
            },
        );
        material.sg_params_key = params_key;
        let snapshot = RenderSnapshot {
            reset_history: false,
            scene_asset_shader_revision: 0,
            scene_asset_material_revision: 0,
            ui: None,
            compute_graphs: Vec::new(),
            volume_graphs: Vec::new(),
            celestial: Default::default(),
            sky_source: crate::snapshot::SkySource::Procedural,
            fn_graphs: Vec::new(),
            material_pipelines: Vec::new(),
            free_light: None,
            free_compute: Vec::new(),
            custom_params: Default::default(),
            reflection_probes: Vec::new(),
            reflection_probes_enabled: false,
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
                refl_probe: 0,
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
                lod_fade: 0.,
                morph_weights: Vec::new(),
            }]
            .into(),
            foliage: Default::default(),
            camera_visibility: Vec::new(),
            skin_palette: vec![],
            skin_skeleton_overrides: Default::default(),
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
            has_forward: false,
            forward_mask_debug: false,
            shadow_debug: false,
            shadow_debug_level: 0.0,
            debug_shadow_range: [0.0, 1.0],
            normals_mode: crate::passes::gbuffer::NormalsMode::default(),
            shadows_enabled: false,
            lod_enabled: true,
            lod_bias: 0.0,
            taa_enabled: false,
            fog_enabled: false,
            ssr_enabled: false,
            ssr_temporal_enabled: false,
            ssr_roughness_threshold: crate::stage::DEFAULT_SSR_ROUGHNESS_THRESHOLD,
            ssr_ray_distance: 0.0,
            env_spec_enabled: false,
            planar: Default::default(),
            reflection_planes: Vec::new(),
            cas_enabled: false,
            shadow_taa_enabled: false,
            shadows: crate::snapshot::ShadowSettings::default(),
            ssao: crate::snapshot::SsaoSettings::default(),
            sao: crate::snapshot::SaoSettings::default(),
            occlusion: crate::snapshot::OcclusionSettings::default(),
            occlusion_flags: None,
            gi_enabled: false,
            probe_volumes: Vec::new(),
            probe_gi: false,
            indirect_enabled: false,
            glass_enabled: false,
            transparency_mode: Default::default(),
            glass_depth_enabled: false,
            z_prepass_enabled: false,
            has_opaque: false,
            has_fade: false,
            pt_temporal_enabled: false,
            pt_denoise_enabled: false,
            pt_accum_enabled: false,
            gi_accum_enabled: false,
            ssrtgi_ycocg_enabled: false,
            directional_gi_enabled: false,
            directional_gi: Default::default(),
            ssrtgi: Default::default(),
            ray_backend: Default::default(),
            pt_reset_gi_switch: false,
            pt_reset_lights: false,
            pt_reset_camera: false,
            taa_history_alpha: crate::stage::TAA_HISTORY_ALPHA,
            render_scale: 1.0,
            pt_temporal_max_frames: crate::stage::PT_TEMPORAL_MAX_FRAMES,
            pt_outlier_sigmas: crate::stage::PT_TEMPORAL_OUTLIER_K,

            sg_envs: Vec::new(),
            sky_env_intensity: 1.0,
            scene_version: 0,
            scene_serial: 0,
            capture_frame_execution: false,
            selected: Vec::new(),
            editor_grid: None,
            surface_flash: None,
            exposure: 1.0,
            post: Default::default(),
            fog_volumes: Vec::new(),
            fog: crate::snapshot::FogSettingsSnapshot::default(),
            fog_noise: None,
            local_fog_enabled: true,
            fog_media: Vec::new(),
            cloud_thickness_map: None,
            surface_graphs: vec![crate::snapshot::SgFrameGraph {
                uid,
                graph: graph.clone(),
                params_key,
                params_page,
                params_storage_rows: None,
                statics: statics.clone(),
                identity_hash: crate::hash::fnv1a(
                    graph
                        .structure_key_with(&statics, &crate::shader_graph::NoFnSource)
                        .as_bytes(),
                ),
                code: None,
            }],
            post_graphs: Vec::new(),
            local_post: Default::default(),
            lut3d_asset: None,
            lens_dirt_mask: None,
        };

        let commands = renderer.render(device, queue, &snapshot, target_view, (SIZE, SIZE), false);
        queue.submit(Some(commands));

        // Readback неблокирующий: copy 128² RGBA8 (строка 512 Б кратна
        // требуемым 256 Б) ставится сразу, map_async — после submit;
        // подбор — позднее на рендер-потоке.
        Some(crate::preview::PreviewReadback::start(
            device, queue, target, SIZE,
        ))
    }

    /// Прогоняет все стадии и возвращает командный буфер кадра.
    /// Вызывающий делает submit и present.
    ///
    /// Legacy-путь (smoke, превью, тесты): один scene CB; GPU-подготовка
    /// при необходимости отправляется в queue перед возвратом.
    /// `GRAPHON_ENCODE_THREADS` здесь не учитывается.
    /// Multi-CB и scoped workers доступны через [`Self::render_batched`];
    /// живой цикл и `profiler_smoke` используют именно его.
    pub fn render(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        target_size: (u32, u32),
        photo: bool,
    ) -> CommandBuffer {
        let stage_names: Vec<&'static str> = self.stages.iter().map(|s| s.name).collect();
        let plan = EncodePlan::new(&stage_names, snapshot.debug_view, 1, false);
        let mut frame = self.encode_frame(
            device,
            queue,
            snapshot,
            target,
            target_size,
            photo,
            &plan,
            false,
            None,
            None,
        );
        // GPU deformation and AS builds may create a preparation CB even
        // when the staging belt is disabled. Preserve the single scene-CB
        // API and submit preparation on the same queue before its consumer.
        assert!(
            frame.compute.is_none(),
            "legacy render cannot use a separate compute queue"
        );
        assert_eq!(frame.scene.len(), 1, "legacy render requires one scene CB");
        let mut preparation = Vec::new();
        if let Some(upload) = frame.upload.take() {
            preparation.push(upload);
        }
        if let Some(before_scene) = frame.before_scene.take() {
            preparation.push(before_scene);
        }
        if !preparation.is_empty() {
            queue.submit(preparation);
        }
        frame.scene.pop().expect("legacy scene CB")
    }

    /// Прогоняет стадии кадра и возвращает буферы для ОДНОГО `queue.submit`
    /// в каноническом порядке (этап 4: multi-CB энкод).
    ///
    /// `GRAPHON_ENCODE_THREADS=N` — N непрерывных диапазонов стадий
    /// (1 = один буфер, legacy); `GRAPHON_PARALLEL_ENCODE=1` — диапазоны
    /// кодируются scoped-воркерами (по умолчанию выкл: N>1 — последовательный
    /// multi-CB). GPU-хвост таймера (resolve/copy) — в последнем буфере;
    /// `begin_map` — после submit у владельца ([`Self::service_gpu_timer`]).
    /// При `GRAPHON_UPLOAD_BELT=1` первый CB может быть staging-upload CB;
    /// остальные scene CB сохраняют канонический порядок за ним.
    pub fn render_batched(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        target_size: (u32, u32),
        photo: bool,
    ) -> Vec<CommandBuffer> {
        let stage_names: Vec<&'static str> = self.stages.iter().map(|s| s.name).collect();
        let (threads, parallel) = graphon_runtime_config::editor_runtime().map_or_else(
            || (encode_threads_from_env(), parallel_encode_from_env()),
            |config| config.encoding_policy(),
        );
        let plan = EncodePlan::new(&stage_names, snapshot.debug_view, threads, parallel);
        self.encode_frame(
            device,
            queue,
            snapshot,
            target,
            target_size,
            photo,
            &plan,
            self.upload_belt.is_some(),
            None,
            None,
        )
        .into_command_buffers()
    }

    /// Split-энкод кадра: графический prefix (gpu_cull..depth_pyramid),
    /// отдельный debug-сегмент, compute ssao, независимый mid
    /// (sao..probe_prefilter) и хвост (deferred_light..blit_to_swapchain).
    ///
    /// v1 — исполнение на ОДНОЙ graphics-очереди: каждый сегмент кодируется
    /// своим `CommandEncoder`/CB, вызывающий отправляет
    /// [`FrameCommands::into_command_buffers`] одним `queue.submit` — порядок
    /// сегментов канонический, поэтому результат эквивалентен одному CB.
    /// Отдельной compute-очереди нет (сегмент лишь помечен
    /// [`SegmentKind::Compute`]). Upload-belt CB, если он есть, всегда первый.
    ///
    /// Гейты (debug-вид, отсутствие канонических стадий) откатывают кадр на
    /// legacy [`Self::render_batched`] — `FrameCommands::fallback` = true.
    pub fn render_batched_split(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        target_size: (u32, u32),
        photo: bool,
    ) -> FrameCommands {
        let stage_names: Vec<&'static str> = self.stages.iter().map(|s| s.name).collect();
        // Debug-режимы меняют набор исполняемых стадий гейтами в EncodePlan;
        // split v1 проверен только на Final — падать в проверенный sync путь.
        let Some(schedule) = split_schedule_for(snapshot.debug_view, &stage_names) else {
            return FrameCommands::legacy(self.render_batched(
                device,
                queue,
                snapshot,
                target,
                target_size,
                photo,
            ));
        };
        debug_assert!(schedule.is_contiguous(self.stages.len()));
        let plan =
            EncodePlan::from_ranges(&stage_names, snapshot.debug_view, schedule.ranges(), false);
        self.encode_frame(
            device,
            queue,
            snapshot,
            target,
            target_size,
            photo,
            &plan,
            self.upload_belt.is_some(),
            Some(&schedule),
            None,
        )
    }

    /// Split-энкод с native async compute: тот же канонический split, но
    /// сегмент `ssao` кодируется в `ComputeCommandEncoder` выделенной
    /// очереди и возвращается отдельно ([`FrameCommands::compute`]).
    ///
    /// `compute = None` — обычный one-queue [`Self::render_batched_split`].
    /// Консервативные fallback'и (v1):
    /// - `snapshot.debug_view != Final` или неканонический список стадий;
    /// - любой `snapshot.free_compute` (свободный стек вытесняет встроенный
    ///   GTAO целиком — native-путь его v1 не гоняет);
    /// тогда кадр идёт legacy [`Self::render_batched`] одним graphics submit.
    /// Встроенный GTAO и фиксированный стек `compute_graphs` разрешены.
    ///
    /// Вызывающий обязан отправлять результат через [`FrameCommands::submit`]
    /// (F1 → C0 wait_for F1 → D1 → D2), а не `into_command_buffers`.
    pub fn render_batched_split_async(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        target_size: (u32, u32),
        photo: bool,
        compute: Option<&wgpu::ComputeQueue>,
    ) -> FrameCommands {
        let Some(compute) = compute else {
            return self.render_batched_split(device, queue, snapshot, target, target_size, photo);
        };
        // Свободный compute-стек v1 не поддерживается native-путём.
        if !snapshot.free_compute.is_empty() {
            return FrameCommands::legacy(self.render_batched(
                device,
                queue,
                snapshot,
                target,
                target_size,
                photo,
            ));
        }
        let stage_names: Vec<&'static str> = self.stages.iter().map(|s| s.name).collect();
        let Some(mut schedule) = split_schedule_for(snapshot.debug_view, &stage_names) else {
            return FrameCommands::legacy(self.render_batched(
                device,
                queue,
                snapshot,
                target,
                target_size,
                photo,
            ));
        };
        let settings = snapshot.shadows.dithering.sanitized();
        if settings.strict_camera()
            && settings.full_coverage
            && settings.spatial
            && settings.atrous_iterations > 0
            && RuntimeKey::DitherAsync.enabled()
        {
            if let Some(late) = FrameSchedule::dither(&stage_names) {
                schedule = late;
            }
        }
        debug_assert!(schedule.is_contiguous(self.stages.len()));
        let plan =
            EncodePlan::from_ranges(&stage_names, snapshot.debug_view, schedule.ranges(), false);
        self.encode_frame(
            device,
            queue,
            snapshot,
            target,
            target_size,
            photo,
            &plan,
            self.upload_belt.is_some(),
            Some(&schedule),
            Some(compute),
        )
    }

    /// Общая часть [`Self::render`]/[`Self::render_batched`]: CPU-подготовка
    /// кадра (ensure_*, uniforms, cull-данные), энкод диапазонов по плану и
    /// обновление истории рендерера. Возвращает буферы канонического порядка.
    #[allow(clippy::too_many_arguments)]
    fn encode_frame(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        target_size: (u32, u32),
        photo: bool,
        plan: &EncodePlan,
        use_upload_belt: bool,
        schedule: Option<&FrameSchedule>,
        compute: Option<&wgpu::ComputeQueue>,
    ) -> FrameCommands {
        let encode_start = Instant::now();
        self.last_encode_breakdown = EncodeBreakdown::default();
        // Внутренний размер кадра: рендерим в scaled таргетах, blit (фаза 5)
        // выводит в свопчейн — < 1: FSR1 EASU+RCAS (апскейл); = 1: passthrough;
        // > 1: brute-force SSAA (даунсэмпл, вариант против зерна hashed alpha).
        // Масштаб живёт в снапшоте (живое переключение из настроек, без
        // перезапуска): self.render_scale — только стартовое значение.
        let scale = if snapshot.render_scale.is_finite() && snapshot.render_scale > 0.0 {
            snapshot.render_scale.clamp(0.25, 2.0)
        } else {
            self.render_scale
        };
        self.last_scale = scale;
        let internal_size = (
            ((target_size.0 as f32) * scale) as u32,
            ((target_size.1 as f32) * scale) as u32,
        );
        let internal_size = (internal_size.0.max(1), internal_size.1.max(1));
        let want_directional = (self.directional_sh_requested || snapshot.directional_gi_enabled)
            && snapshot.gi_enabled
            && !snapshot.probe_gi
            && !snapshot.indirect_enabled
            && !matches!(
                snapshot.debug_view,
                crate::DebugView::GiHits
                    | crate::DebugView::GiRays
                    | crate::DebugView::GiScene
                    | crate::DebugView::GiProxy
                    | crate::DebugView::RtTlasHeat
                    | crate::DebugView::RtBlasHeat
                    | crate::DebugView::RtTriangleHeat
                    | crate::DebugView::RtTlasBounds
                    | crate::DebugView::RtBlasBounds
                    | crate::DebugView::PathTrace
            );
        // The stage list is the canonical renderer order. If a debug/partial
        // plan omits history, retain the prepass pyramid for the next frame.
        self.resources.frame_history_hiz_scheduled = self
            .stages
            .iter()
            .zip(&plan.skips)
            .any(|(stage, skip)| stage.name == "depth_pyramid" && skip.is_none());
        self.prewarm_active_ray_pipelines(device, snapshot, plan, want_directional);
        let divisor = if want_directional {
            snapshot.directional_gi.sanitized().resolution_divisor
        } else if snapshot.ssrtgi_rgb_active() {
            snapshot.ssrtgi.sanitized().resolution_divisor
        } else {
            4
        };
        // Strict spatial filtering can need a full-sized scratch copy for the
        // legacy confidence channel. It is not retained as temporal RGB history.
        let compact = snapshot.ssrtgi_ycocg_active()
            && !want_directional
            && !self.resources.rt.rgb_audit
            && !snapshot.shadows.dithering.strict_camera();
        self.resources.ensure_size_with_gi_layout(
            device,
            internal_size,
            target_size,
            divisor,
            compact,
        );
        // Bind only views belonging to this target generation. Missing producers
        // yield black, never contents left over from a previous scene, viewport or GI mode.
        if let Some(required) = snapshot.debug_view.transparency_producers() {
            let mut scheduled = self
                .stages
                .iter()
                .zip(&plan.skips)
                .filter(|(_, skip)| skip.is_none())
                .map(|(stage, _)| stage.name);
            let ready = snapshot.glass_enabled
                && (snapshot.debug_view != crate::DebugView::TransparentDepthOrder
                    || snapshot.glass_depth_enabled)
                && required
                    .iter()
                    .chain([&"post_composite"])
                    .all(|name| scheduled.any(|stage| stage == *name))
                && snapshot.instances.iter().any(|i| i.transparent);
            let format = self.resources.target_format;
            self.resources.rt.prepare_transparency_debug(
                device,
                format,
                snapshot.debug_view,
                ready,
            );
        } else if self.resources.rt.transparency_debug.is_some() {
            self.resources.rt.transparency_debug = None;
        }
        // Смотрим ПОКОЛЕНИЕ, а не возврат ensure_size: render-поток зовёт
        // overlay_view до encode, и таргеты могли быть пересозданы там.
        // Пирамида глубины пересоздана — первый кадр после неё окклюзионный
        // тест cs_cull пропускает; история TAA другого разрешения невалидна.
        let size_generation = self.resources.rt_size_generation();
        if self.last_size_generation != size_generation {
            self.last_size_generation = size_generation;
            self.pyramid_valid = false;
            self.prev_view_proj = None;
            self.prev_skin_blocks.clear();
            self.prev_morph_weights.clear();
        }
        // Размер теневого атласа (узел «Мир»): смена пересоздаёт текстуру
        // и группы; история теневого TAA гасится ключом ниже.
        self.resources
            .ensure_shadow_atlas(device, snapshot.shadows.validated().atlas_size());
        // Таргет planar-зеркала — доля внутреннего кадра (снапшот «Мира»;
        // Э2 плана снятия ограничений). Смена доли/ресайз пересоздают
        // таргет и группы с его вью (ensure_planar_size). Гисторий у
        // зеркала нет (prev_vp=vp) — пересоздание ничего не гасит.
        let slots = snapshot.planar_slots();
        self.resources.planar_resolved = slots;
        self.resources.planar_capture_scheduled =
            plan.planar_publication_scheduled(&self.stages, snapshot.debug_view);
        let requested = slots.captures.map(|plane| plane
            .filter(|p| self.resources.planar_capture_scheduled &&
                super::frame_data::planar_projection_sampleable(&snapshot.camera, p.normal, p.offset))
            .map(|p| crate::resources::planar_target_size(internal_size, p.scale)));
        let admitted = crate::resources::FrameResources::admitted_planar_slots(requested);
        self.resources.ensure_planar_slots(device, admitted);
        self.resources.planar_resident_sizes = admitted;
        let mirror_light = plan.planar_shadow_light_with_slots(snapshot, &self.stages, slots);
        let need_atlas = mirror_light.is_some() && (0..admitted.len()).any(|i| {
            admitted[i].is_some() && slots.captures[i].is_some_and(|p| p.shadows)
        });
        self.resources.ensure_planar_shadow_residency(device, need_atlas);
        let budget = self.resources.planar_updates.budget_override.unwrap_or_else(||
            RuntimeKey::PlanarCaptureBudget.integer().unwrap_or(4) as usize);
        let sky_epoch = if admitted.iter().any(Option::is_some) && snapshot.env_spec_enabled {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            let sky = crate::passes::env_spec::SkyPlan::for_frame(snapshot,&self.resources,self.frame_index);
            let last = self.resources.sky_plan;
            (sky.source,sky.env_key,self.resources.env_spec_hash,
             last.source == sky.source && self.resources.env_spec_hash == Some(last.env_key),
             self.resources.brdf_lut_ready).hash(&mut h);
            h.finish()
        } else {0};
        let dynamic_gpu = self.resources.deformable_gpu.is_active() || self.resources.deformable_gpu.has_published();
        let mut updates=std::mem::take(&mut self.resources.planar_updates);
        self.resources.planar_frame_sizes = updates.begin(snapshot,slots,admitted,&self.resources,
            self.resources.planar_publication_generation,sky_epoch,dynamic_gpu,mirror_light.is_some(),
            RuntimeKey::PlanarDirtyReuse.enabled(),budget);
        self.resources.planar_updates=updates;
        let params = self.resources.planar_updates.published_params();
        let valid = std::array::from_fn(|i| self.resources.planar_frame_sizes[i].is_some() || params[i][17] != 0.);
        self.resources.set_planar_debug_validity(device,valid);
        // Режим кодирования нормалей GBuffer1 (настройка редактора; в игре
        // константа): смена пересоздаёт gbuffer1 и gbuffer-семейство
        // пайплайнов, гасит SG-кеши. История TAA/PT валидна — цветовые цепи
        // не тронуты, сброс накопителей не нужен. GRAPHON_NORMALS_MODE
        // (rgba8_oct/rg16_oct/rgb10a2_xyz) — отладочный форс поверх настроек
        // (A/B без правки YAML, смок-проверка режимов).
        let normals_mode = RuntimeKey::NormalsMode
            .external()
            .and_then(|value| match value {
                graphon_runtime_config::Value::Text(key) => {
                    crate::passes::gbuffer::NormalsMode::from_key(&key)
                }
                _ => None,
            })
            .unwrap_or(snapshot.normals_mode);
        // Temporal group holds the normal view; recreate on normal-format changes.
        if self.resources.normals_mode != normals_mode {
            self.resources.rt.shadow_denoiser = None;
            self.resources.rt.local_shadow_dirty |=
                self.resources.rt.local_shadow_channels.is_some();
            self.resources.rt.local_shadow_channels = None;
            self.resources.rt.release_directional_sh();
            self.gi_sh_prev_key = None;
            self.gi_prev_key = None;
        }
        self.resources
            .ensure_gbuffer_normals_mode(device, normals_mode);
        // Keep legacy ray-debug views, APV and Webray on their original path.
        // Allocation/pipeline compilation happens before any parallel encoders.
        let was_directional = self
            .resources
            .rt
            .directional_sh()
            .is_some_and(|sh| sh.trace_pipeline().is_some());
        // want_directional was determined before target allocation.
        if want_directional {
            if let Err(error) = self.resources.rt.ensure_directional_sh_trace(
                device,
                &self.resources.bgl_frame,
                &self.resources.gi_directional_trace_pipeline,
                &self.resources.bgl_gi_apply,
                [
                    &self.resources.probe_meta_buffer,
                    &self.resources.probe_sh_buffer,
                ],
                &self.resources.bgl_sg_screen_indirect,
                snapshot.ray_backend.uses_triangles(),
                self.resources.terrain_sdf_published,
            ) {
                log::warn!("Directional SH GI disabled: {error}");
                self.directional_sh_requested = false;
                self.resources.rt.release_directional_sh();
            }
        } else {
            self.resources.rt.release_directional_sh();
        }
        let directional = self
            .resources
            .rt
            .directional_sh()
            .is_some_and(|sh| sh.trace_pipeline().is_some());
        if was_directional != directional {
            // Do not mix RGB samples from two different sampling domains.
            self.gi_prev_key = None;
            self.gi_sh_prev_key = None;
        }
        // Native async compute: общие shared-таргеты обязаны быть
        // инициализированы ДО энкода compute CB, иначе compute-submit несёт
        // init-action и core требует graphics render-pass clear. Поколение
        // ловит и resize через overlay_view, и смену normal-режима.
        self.execution_pre_scene.clear();
        // A frame may bind vacant material slots before any asset revision
        // triggers a descriptor sync. Pending graphics writes are submitted
        // before D0; the native C0 semaphore orders their visibility.
        self.resources
            .gpu_texture_descriptors
            .initialize_vacant_slot(queue);
        let shared_generation = self.resources.rt_shared_generation();
        let init_rt = compute.is_some() && self.shared_ready_generation != Some(shared_generation);
        let solar = &self.resources.cloud_shadow_view;
        let init_solar = self.initialized_cloud_shadow.as_ref() != Some(solar);
        if init_rt || init_solar {
            super::renderer_encode::init_shared_targets(
                device,
                queue,
                init_rt.then_some(&self.resources.rt),
                init_solar.then_some(solar),
            );
            if init_solar {
                self.initialized_cloud_shadow = Some(solar.clone());
            }
            if snapshot.capture_frame_execution {
                self.execution_pre_scene.push(if init_rt {
                    "async shared targets initialization"
                } else {
                    "cloud solar transmission initialization"
                });
            }
        }
        if init_rt {
            self.shared_ready_generation = Some(shared_generation);
            // init зануляет depth_pyramid (BufferCopy) — прежняя пирамида
            // невалидна до пересборки стадией depth_pyramid в этом кадре.
            self.pyramid_valid = false;
        }

        // Смена источника вида (35c) или мира целиком (загрузка/новая сцена —
        // серийник в scene_serial; last_view_source умирает вместе с миром и
        // смену не видит): история TAA/CSM прошлого ракурса/сцены невалидна —
        // кадр начинается как первый (PT сбросит свой ключ сам по
        // scene_version, её база — тот же серийник мира). Флаг едет в кадр:
        // shadow_taa за счёт prev_csm=None пишет историю весом 1.0, а
        // point_shadow гасит атлас огней прежней сцены (№6 аудита смены сцен).
        let scene_changed = snapshot.scene_serial != self.prev_scene_serial;
        if snapshot.reset_history
            || scene_changed
            || self
                .resources
                .deformable_gpu
                .needs_history_reset(&snapshot.meshes)
        {
            self.pyramid_valid = false;
            self.ray_scene.reset_shared_history();
            self.prev_view_proj = None;
            self.prev_skin_blocks.clear();
            self.prev_morph_weights.clear();
            self.prev_csm = None;
            self.prev_cam_near = None;
            self.prev_cam_far = None;
            self.prev_camera_fwd = None;
        }
        self.prev_scene_serial = snapshot.scene_serial;

        // --- CPU-подготовка uniform'ов -----------------------------------
        self.last_encode_breakdown.setup_ms = encode_start.elapsed().as_secs_f32() * 1000.0;
        let t_frame = Instant::now();
        let csm_start = Instant::now();
        let csm = Self::compute_csm(snapshot);
        self.last_encode_breakdown.csm_ms = csm_start.elapsed().as_secs_f32() * 1000.0;
        self.shadow_cascade_count = csm.len();
        // Смена числа каскадов/дальности/сплитов/разрешения атласа
        // перестраивает раскладку атласа: prev_csm прошлого кадра описывает
        // другие тайлы — история теневого TAA невалидна, кадр пишется
        // весом 1.0.
        let sh_key = snapshot.shadows.validated();
        let shadow_key = Some((
            sh_key.cascades,
            (sh_key.max_distance * 8.0) as u32,
            [
                (sh_key.splits[0] * 8.0) as u32,
                (sh_key.splits[1] * 8.0) as u32,
                (sh_key.splits[2] * 8.0) as u32,
            ],
            sh_key.cascade_size,
        ));
        if self.prev_shadow_key.is_some() && self.prev_shadow_key != shadow_key {
            self.prev_csm = None;
        }
        self.prev_shadow_key = shadow_key;
        let mut upload_belt = if use_upload_belt {
            self.upload_belt.take()
        } else {
            None
        };
        let mut uploads = FrameUploads::new(
            device,
            queue,
            upload_belt.as_mut(),
            self.upload_belt_all_writes,
        );
        if self.resources.rt.shadow_denoiser.is_some() && !snapshot.shadows.denoiser.enabled {
            self.prev_csm = None;
        }
        let pre_taa_signature = crate::post_chain::prepare_pre_taa_signature(
            device,
            &mut self.resources,
            snapshot,
            &self.stages,
            &plan.skips,
        );
        // The post chain accumulates reflected radiance as well as SSR's own history.
        // Ignore edits while the SSR pass is disabled/skipped.
        let ssr_distance = snapshot.ssr_trace_distance();
        let range_edit = self.prev_ssr_trace_distance != ssr_distance
            && snapshot.ssr_enabled
            && self
                .stages
                .iter()
                .zip(&plan.skips)
                .any(|(s, skip)| s.name == "ssr" && skip.is_none());
        let reset_post_history = pre_taa_signature != self.prev_pre_taa_signature || range_edit;
        let dither_active = snapshot.shadows.dithering.strict_camera()
            && self
                .stages
                .iter()
                .enumerate()
                .filter(|(_, s)| matches!(s.name, "gbuffer" | "taa"))
                .all(|(i, _)| plan.skips[i].is_none());
        // TAA history has a different meaning on the two paths. Never
        // sample the previous strict output on return to recursive TAA.
        if self.resources.rt.dither_camera.is_some() != dither_active {
            self.prev_view_proj = None;
            self.prev_csm = None;
        }
        crate::resources::dither_camera::DitherCamera::prepare(
            &mut self.resources,
            device,
            snapshot.normals_mode,
            dither_active,
            snapshot.shadows.dithering,
            self.frame_index,
            self.prev_view_proj.is_none()
                || reset_post_history
                || self.prev_cam_near != Some(snapshot.camera.near)
                || self.prev_cam_far != Some(snapshot.camera.far),
        );
        if compute.is_some()
            && schedule.is_some_and(|s| {
                s.segments
                    .iter()
                    .any(|segment| segment.label == "compute_dither")
            })
        {
            let initialized = self.resources.rt.dither_camera.as_mut()
                .expect("strict dither camera").init_native(device, queue);
            if initialized && snapshot.capture_frame_execution {
                self.execution_pre_scene.push("async dither targets initialization");
            }
        }
        crate::resources::signal_spatial::SignalFilters::prepare(
            &mut self.resources,
            device,
            snapshot,
        );
        let prepare_start = Instant::now();
        let post = plan.post_for_composite(snapshot.post, &self.stages, snapshot.debug_view);
        // mirror_light was resolved before capture resource admission and scheduling.
        let view_proj = match self.prepare_frame_uniforms(
            device,
            queue,
            &mut uploads,
            snapshot,
            &post,
            internal_size,
            target_size,
            &csm,
            mirror_light,
            photo,
            reset_post_history,
        ) {
            Ok(view_proj) => {
                self.last_draw_capacity_error = None;
                view_proj
            }
            Err(message) => {
                if self.last_draw_capacity_error.as_ref() != Some(&message) {
                    log::error!("Frame rejected: {message}");
                    self.last_draw_capacity_error = Some(message);
                }
                // Do not emit a partial scene. Submit any queued resource writes so the
                // upload belt and asset caches remain coherent; force history reset on retry.
                let (upload, _) = uploads.finish();
                if use_upload_belt {
                    self.upload_belt = upload_belt;
                }
                let index = self.frame_index;
                self.abort_frame();
                self.frame_index = index;
                self.graph_eligibility.invalidate();
                self.graph_sources = Default::default();
                self.pending_report = None;
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("GPU draw capacity exceeded"),
                });
                {
                    let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("GPU draw capacity exceeded"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: target,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 0.45,
                                    g: 0.0,
                                    b: 0.15,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                }
                let mut frame = FrameCommands::legacy(vec![encoder.finish()]);
                frame.upload = upload;
                return frame;
            }
        };

        let implicit_motion_cut = snapshot.post.motion_blur.active()
            && crate::advanced_post::camera_cut(
                self.prev_camera_pos.zip(self.previous_motion_basis),
                snapshot.camera.position,
                glam::Mat3::from_mat4(snapshot.camera.inv_view),
            );
        let reset_motion = implicit_motion_cut
            || snapshot.reset_history
            || reset_post_history
            || self.prev_cam_near != Some(snapshot.camera.near)
            || self.prev_cam_far != Some(snapshot.camera.far);
        crate::advanced_post::AdvancedPost::prepare(
            &mut self.resources,
            device,
            queue,
            snapshot,
            &post,
            &self.stages,
            &plan.skips,
            self.current_jitter_ndc,
            self.previous_jitter_ndc,
            self.prev_view_proj,
            reset_motion,
        );

        let shadow_denoise_active = self
            .stages
            .iter()
            .enumerate()
            .any(|(i, stage)| stage.name == "shadow_taa" && plan.skips[i].is_none());
        self.resources.rt.prepare_shadow_denoiser(
            device,
            snapshot,
            self.frame_index,
            shadow_denoise_active,
            &self.resources.bgl_frame_compute,
            &self.resources.bgl_frame,
            &self.resources.bgl_shadow_march,
            &self.resources.bgl_sg_screen_indirect,
            self.prev_view_proj.is_none(),
        );
        self.resources
            .rt
            .prepare_forward_vgsf(device, &self.resources.bgl_sg_forward_vgsf);
        let point_shadow_active = self
            .stages
            .iter()
            .enumerate()
            .any(|(i, stage)| stage.name == "point_shadow" && plan.skips[i].is_none());
        self.resources.prepare_local_shadows(
            device,
            snapshot,
            self.frame_index,
            shadow_denoise_active,
            point_shadow_active,
            self.prev_view_proj.is_none(),
        );
        self.resources.contact_shadows.ensure_active(
            device,
            &self.resources.rt,
            &self.resources.blue_noise_view,
            &self.resources.gi_proxy_buffer,
            snapshot,
        );
        if compute.is_some() && RuntimeKey::ContactAsync.enabled() {
            let initialized = self.resources.contact_shadows.init_async_targets(device, queue);
            if initialized && snapshot.capture_frame_execution {
                self.execution_pre_scene.push("async contact targets initialization");
            }
        }
        self.last_encode_breakdown.prepare_uniforms_ms =
            prepare_start.elapsed().as_secs_f32() * 1000.0;
        if let Some(verts) = crate::passes::ui::prepare_vertices(
            snapshot.ui.as_ref(),
            self.resources.ui_overlay_content,
            self.resources.rt.full_size,
        ) {
            let frame = snapshot.ui.as_ref().expect("UI vertices требуют кадр");
            uploads.write_buffer(&self.resources.ui_vertex_buffer, 0, f32_bytes(&verts));
            uploads.write_buffer(
                &self.resources.ui_index_buffer,
                0,
                cluster_bytes(&frame.indices),
            );
        }
        let upload_finish_start = Instant::now();
        let (upload_command, upload_stats) = uploads.finish();
        self.last_encode_breakdown.upload_finish_ms =
            upload_finish_start.elapsed().as_secs_f32() * 1000.0;
        if use_upload_belt {
            self.upload_belt = upload_belt;
        }

        // Procedural candidates are GPU-only Object slots following the CPU
        // instance prefix. Encode after capacity/texture preparation and before
        // ANY cull, depth, shadow, motion-vector or color draw submissions.
        // Only dirty generation needs an early queue submission; camera-only
        // tile visibility is prepended to the existing FrameCommands submit.
        let mut scatter_camera_commands = None;
        if let Some(scene) = crate::procedural_scatter::attached_scene(snapshot)
            .filter(|scene| !scene.tiles.is_empty())
        {
            if self.scatter_gpu.is_none() {
                self.scatter_gpu = Some(crate::procedural_scatter::GpuScatter::new(device, queue));
            }
            let scatter = self.scatter_gpu.as_mut().expect("initialized GPU scatter");
            let pending_settle = scatter.has_pending_settle();
            let mut generation = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("GPU-resident procedural scatter before culling"),
            });
            let metrics = scatter
                .encode(
                    device,
                    queue,
                    &mut generation,
                    &self.resources.instances_buffer,
                    self.resources.instance_capacity,
                    snapshot.instances.len() as u32,
                    0, // A regular World edit must not globally dirty unrelated tiles.
                    scene,
                )
                .unwrap_or_else(|error| {
                    panic!("GPU procedural scatter rejected unsafe instance generation: {error}")
                });
            let generated = generation.finish();
            if pending_settle || metrics.scatter_generation_dispatches != 0 {
                queue.submit([generated]);
                if snapshot.capture_frame_execution {
                    self.execution_pre_scene.push("scatter generation / settle");
                }
                scatter.begin_telemetry_map();
            }
            // Camera visibility shares the frame's existing ordered submit:
            // upload belt -> tile visibility -> cull -> render. Avoid an
            // extra queue.submit on each camera-only frame.
            scatter_camera_commands = scatter
                .encode_camera_visibility(
                    device,
                    queue,
                    &self.resources.instances_buffer,
                    view_proj,
                    snapshot.instances.len() as u32,
                )
                .unwrap_or_else(|error| {
                    panic!("GPU Scatter camera tile visibility failed: {error}")
                });
            self.scatter_metrics = metrics;
            self.scatter_metrics.scatter_gpu_resident_bytes +=
                scene.candidate_count() * crate::procedural_scatter::SCATTER_RECORD_BYTES;
        } else {
            self.scatter_gpu = None;
            self.scatter_metrics = Default::default();
        }

        // Use the actually submitted prefix, including explicit stage skips; never sample stale diffusion.
        self.resources.frame_forward_sss_valid = snapshot.has_forward
            && self.resources.sg_free_light.is_none()
            && self.resources.sss_diffusion.forward_needed()
            && crate::resources::SssDiffusion::produced_before_forward(
                plan.ranges
                    .iter()
                    .flat_map(|r| r.clone())
                    .filter(|&i| plan.skips[i].is_none())
                    .map(|i| self.stages[i].name),
            );
        self.resources.frame_forward_fill_reuse =
            crate::passes::forward_lit::can_reuse_prelit_fill(&self.resources, snapshot)
                && crate::passes::forward_lit::prelit_chain_is_intact(
                    plan.ranges
                        .iter()
                        .flat_map(|r| r.clone())
                        .filter(|&i| plan.skips[i].is_none())
                        .map(|i| self.stages[i].name),
                );
        self.resources.frame_forward_depth_matched = self.resources.forward_exact_depth_enabled
            && snapshot.has_forward
            && snapshot.debug_view.scene_view() == crate::DebugView::Final
            && !self.resources.frame_two_phase
            && self.resources.rt.dither_camera.is_none()
            && crate::passes::forward_lit::fill_depth_chain_is_intact(
                plan.ranges
                    .iter()
                    .flat_map(|range| range.clone())
                    .map(|i| (self.stages[i].name, plan.skips[i].is_none())),
                !self.resources.material_pass_draws.is_empty(),
            );

        let prep_ms = t_frame.elapsed().as_secs_f32() * 1000.0;
        self.last_prep_ms = prep_ms;

        // --- Стадии --------------------------------------------------------
        let stages_start = Instant::now();
        // GPU-таймер (этап 3): дочитываем период таймера с очереди
        // (Renderer::new без queue). Подъём готовых таймингов и маппинг
        // resolve'а — в service_gpu_timer, после submit'а кадра.
        if let Some(timer) = &mut self.gpu_timer {
            timer.ensure_period(queue);
        }
        // All shader variants, pages and typed textures are prepared; workers
        // see the same source revision, regardless of parallel range placement.
        self.resources.sky_plan = crate::passes::env_spec::SkyPlan::for_frame(
            snapshot,
            &self.resources,
            self.frame_index,
        );
        let encoded = self.encode_frame_ranges(
            device,
            queue,
            snapshot,
            target,
            internal_size,
            scale,
            scene_changed,
            reset_post_history,
            plan,
            schedule,
            compute,
        );
        self.last_encode_breakdown.stages_wall_ms = stages_start.elapsed().as_secs_f32() * 1000.0;
        let tail_start = Instant::now();
        let commands = encoded.graphics;
        let compute_cb = encoded.compute;
        if let Some(report) = self.pending_report.as_mut() {
            if snapshot.capture_frame_execution && upload_command.is_some() {
                self.execution_pre_scene.push("GPU uploads / preparation");
            }
            if snapshot.capture_frame_execution && scatter_camera_commands.is_some() {
                self.execution_pre_scene.push("scatter camera visibility");
            }
            report.execution.pre_scene = std::mem::take(&mut self.execution_pre_scene);
            report.upload_belt_writes = upload_stats.belt_writes;
            report.upload_belt_bytes = upload_stats.belt_bytes;
            report.upload_direct_writes = upload_stats.direct_writes;
            report.upload_direct_bytes = upload_stats.direct_bytes;
            report.upload_direct_large_writes = upload_stats.direct_large_writes;
        }
        let segments = schedule.map(|s| s.segments.clone()).unwrap_or_default();
        if let Some(schedule) = schedule {
            // Split v1: последовательный план, ровно один CB на graphics-сегмент.
            // Native async: compute-сегмент вынесен в отдельный compute CB.
            let expected = schedule.segments.len() - usize::from(compute_cb.is_some());
            debug_assert_eq!(
                commands.len(),
                expected,
                "split: graphics CB на каждый graphics-сегмент канонического порядка"
            );
        }
        // Периодический расклад кадра: CPU-подготовка (там write_buffer,
        // который может блокироваться на занятой очереди) против стадий.
        if self.frame_index % 120 == 0 {
            let total_ms = t_frame.elapsed().as_secs_f32() * 1000.0;
            log::info!(
                "frame {}: cpu-подготовка (write_buffer) {prep_ms:.2} ms, весь render() {total_ms:.2} ms",
                self.frame_index
            );
            if use_upload_belt {
                log::info!(
                    "upload belt prepare: {} записей/{} Б, direct {} записей/{} Б (крупных {}), chunk {} Б",
                    upload_stats.belt_writes,
                    upload_stats.belt_bytes,
                    upload_stats.direct_writes,
                    upload_stats.direct_bytes,
                    upload_stats.direct_large_writes,
                    UPLOAD_BELT_CHUNK_BYTES
                );
            }
        }

        self.resources.planar_updates.commit(self.resources.planar_frame_params);
        self.frame_index += 1;
        self.prev_decal_models.clear();
        self.prev_decal_models.extend(
            snapshot
                .decals
                .iter()
                .take(crate::snapshot::MAX_DECALS)
                .filter(|d| d.id != 0 && d.alpha > 0.0 && d.blend != 0)
                .map(|d| (d.id, d.model)),
        );
        self.prev_view_proj = Some(view_proj);
        self.previous_jitter_ndc = self.current_jitter_ndc;
        self.previous_motion_basis = Some(glam::Mat3::from_mat4(snapshot.camera.inv_view));
        self.prev_pre_taa_signature = pre_taa_signature;
        self.prev_ssr_trace_distance = ssr_distance;
        self.prev_camera_pos = Some(snapshot.camera.position);
        self.prev_cam_near = Some(snapshot.camera.near);
        self.prev_cam_far = Some(snapshot.camera.far);
        // z-столбец view-матрицы — назад камеры в мировых осях.
        self.prev_camera_fwd = Some((-snapshot.camera.view.z_axis.truncate()).normalize());
        // Стадия depth_pyramid в этом кадре обновит пирамиду —
        // со следующего кадра окклюзионный тест cs_cull ей может пользоваться.
        self.pyramid_valid = snapshot.occlusion.active(snapshot.instances.len());
        if !csm.is_empty() {
            // Хвост под текущий максимум (4): тайлы сверх числа каскадов не
            // рисуются, репроекция туда не попадает (cascade_index клампит).
            let mut mats = [Mat4::IDENTITY; 4];
            for (m, c) in mats.iter_mut().zip(&csm) {
                *m = c.view_proj;
            }
            self.prev_csm = Some(mats);
        }
        self.last_encode_breakdown.tail_ms = tail_start.elapsed().as_secs_f32() * 1000.0;
        FrameCommands {
            before_scene: scatter_camera_commands,
            // Upload belt CB, если он есть, обязан идти до всех сцен-CB —
            // структура FrameCommands гарантирует это в into_command_buffers
            // и в submit (D0).
            upload: upload_command,
            scene: commands,
            compute: compute_cb,
            segments,
            fallback: false,
        }
    }
}

impl Renderer {
    /// Freeze the selected environment for a background diffuse probe bake.
    /// Call only after a successful submit for `snapshot`. HDRI revisions own
    /// immutable allocations. The graph reuses its target, so copy it once in
    /// queue order before the next frame is allowed to overwrite it.
    pub fn freeze_probe_sky(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        snapshot: &crate::snapshot::RenderSnapshot,
    ) -> Result<Option<wgpu::Texture>, String> {
        use crate::snapshot::SkySource;
        let r = &self.resources;
        let submitted_frame = self
            .frame_index
            .checked_sub(1)
            .ok_or("Запекание проб: ни один кадр ещё не готов")?;
        let requested = crate::passes::env_spec::SkyPlan::for_frame(snapshot, r, submitted_frame);
        if r.sky_plan.key != requested.key {
            return Err("Запекание проб: источник неба изменился после подготовки кадра".into());
        }
        match &snapshot.sky_source {
            SkySource::Procedural => Ok(None),
            SkySource::Hdri(Some(env))
                if r.sky_env_key == Some((env.key, env.width, env.height)) =>
            {
                Ok(Some(r.sky_env_tex.clone()))
            }
            SkySource::Graph(Some(_)) | SkySource::Atmosphere(_)
                if (r.sky_plan.variant.is_some() || r.atmosphere.is_some())
                    && r.sky_bake_hash == Some(r.sky_plan.panorama_key) =>
            {
                let src = r
                    .sky_bake_tex
                    .as_ref()
                    .ok_or("Нет текстуры запечённого неба")?;
                let frozen = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("APV frozen Sky Graph"),
                    size: src.size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: src.format(),
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let mut encoder = device.create_command_encoder(&Default::default());
                encoder.copy_texture_to_texture(
                    src.as_image_copy(),
                    frozen.as_image_copy(),
                    src.size(),
                );
                queue.submit([encoder.finish()]);
                Ok(Some(frozen))
            }
            _ => Err("Запекание проб: выбранное небо не готово в текущем кадре".into()),
        }
    }
}
