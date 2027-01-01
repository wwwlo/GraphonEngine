//! Загрузка сцены: from_scene/from_scene_in — библиотеки мешей и
//! текстур, спавн сущностей из SceneData.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;
use graphon_runtime_config::Key as RuntimeKey;

/// Серийник миров ([`World::scene_serial`]): каждый from_scene_in выдаёт
/// следующий номер. Загрузка/создание сцены всегда меняет pt_scene_key
/// (база scene_version) и scene_serial снапшота — история рендера не
/// переживает смену мира, даже когда обе сцены не правились.
static NEXT_SCENE_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Ключ звука → нормализованный ключ библиотеки (`assets/...`). Пустые и
/// `procedural:` — не ассеты (None). Один вид ключа у загрузки и у событий
/// секвенции, иначе `buffer_for_region` не находит буфер.
pub(crate) fn normalize_audio_buffer_key(key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() || key.starts_with("procedural:") {
        return None;
    }
    Some(format!(
        "assets/{}",
        key.strip_prefix("assets/").unwrap_or(key)
    ))
}

fn surface_audio_disk_path(key: &str) -> std::path::PathBuf {
    // Loose-моды: звук поверхности может быть переопределён модом.
    if let Some(p) = crate::asset_mounts::resolve_asset(key) {
        return p;
    }
    #[cfg(test)]
    {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../")
            .join(key)
    }
    #[cfg(not(test))]
    {
        std::path::PathBuf::from(key)
    }
}

/// rel от корня assets → путь на диске с учётом мод-оверлея (шум/карта высот тумана). Без активной таблицы — прежний `assets/<rel>`.
fn asset_disk_path(rel: &str) -> std::path::PathBuf {
    crate::asset_mounts::resolve_rel(rel)
        .unwrap_or_else(|| std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(rel))
}

impl World {
    /// Holder IDs belong to the authoring scene even if the asset is not resident.
    pub(crate) fn unresolved_prefab_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.unresolved_prefabs.iter().map(|p| p.record.id)
    }

    pub(crate) fn authored_prefab_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.prefab_instances.iter().map(|p| p.instance_id).chain(self.unresolved_prefab_ids())
    }

    pub(crate) fn unresolved_prefab_warnings(&self) -> impl Iterator<Item = &str> + '_ {
        self.unresolved_prefabs.iter().map(|p| p.warning.as_str())
    }

    /// Мир из данных сцены: контент (объекты/свет/солнце/окружение/камера)
    /// — из сцены, режимы рендера — дефолты. Орбита тёплого света
    /// остаётся частью симуляции — см. `update()`; прыгун — .geb-скрипт.
    pub fn from_scene(scene: &SceneData) -> Self {
        Self::from_scene_in(scene, &crate::asset_ids::AssetRegistry::empty())
    }

    /// Замена контента мира на другую сцену с сохранением сессионных
    /// настроек: рендер-тоглы и ассет-база. `from_scene_in` ставит везде
    /// дефолты — без переноса база стиралась пустой, и списки неба/браузера
    /// требовали ручного ↻-рескана после каждого старта и Ctrl+O.
    pub fn replace_with_scene(&mut self, scene: &SceneData) {
        let prepared = Self::from_scene_in(scene, &self.assets);
        self.replace_with_prepared_scene(prepared);
    }

    /// Use a world validated off to the side before committing a save restore.
    pub(super) fn replace_with_prepared_scene(&mut self, prepared: Self) {
        self.install_prepared_world(prepared);
        self.reload_surface_audio();
        // Миграция inline-кривых частиц → .gecv (идемпотентна; старые .ges
        // и .gesp-патчи с inline-ключами получают ассеты в assets/curves/).
        // Только на файловых загрузках редактора: демо-сцена и плейер
        // оценивают legacy inline (миграция писала бы на диск).
        self.migrate_particle_curves();
    }

    /// Commit staged runtime without rerunning scene migrations or resetting audio.
    pub(super) fn install_prepared_world(&mut self, mut prepared: Self) {
        if prepared.component_schemas.is_none() {
            prepared.adopt_component_catalog(self);
        }
        let render = self.render_prefs();
        let behavior_mt = self.behavior_multithreading;
        let behavior_threads = self.behavior_worker_threads;
        let asset_db = std::mem::take(&mut self.asset_db);
        // Проект — не контент сцены: переживает замену (как ассет-база).
        let project = std::mem::take(&mut self.project);
        let project_error = self.project_load_error.take();
        let project_path = std::mem::take(&mut self.project_path);
        // Незабранная live-record — вне контента сцены: смена сцены не
        // должна терять готовый take (панель заберёт его по своему адресу).
        let sequence_record_pending = std::mem::take(&mut self.sequence_record_pending);
        *self = prepared;
        self.sequence_record_pending = sequence_record_pending;
        self.apply_render_prefs(&render);
        self.behavior_multithreading = behavior_mt;
        let _ = self.set_behavior_worker_threads(behavior_threads);
        self.asset_db = asset_db;
        self.project = project;
        self.project_load_error = project_error;
        self.project_path = project_path;
        self.warn_unknown_graph_tags();
    }

    /// Догружает звуки project surface-каталога после установки project.
    /// Вызывается при старте, смене сцены и правке каталога; IO во время шага
    /// отсутствует, уже известные буферы повторно не декодируются.
    pub fn reload_surface_audio(&mut self) {
        self.footsteps.reset_sound_bags();
        self.footsteps.has_impact_profiles = self.project.surfaces.iter().any(|s| !s.profile.impact.clips.is_empty());
        for reference in self.project.surface_audio_refs() {
            if reference.path.starts_with("procedural:") {
                continue;
            }
            let path = (reference.uid != 0)
                .then(|| self.assets.path_of(reference.uid))
                .flatten()
                .unwrap_or(&reference.path);
            if path.is_empty() {
                continue;
            }
            let key = format!("assets/{}", path.strip_prefix("assets/").unwrap_or(path));
            if self.audio_buffers.id_of(&key).is_some() {
                continue;
            }
            match graphon_audio::buffer::load_audio(surface_audio_disk_path(&key)) {
                Ok(asset) => {
                    // Файл появился после неудачной загрузки: снимаем
                    // пометку, иначе ensure_audio_buffer продолжит молчать.
                    self.missing_audio_buffers.remove(&key);
                    Arc::make_mut(&mut self.audio_buffers).push(
                        key,
                        asset.samples,
                        asset.freq,
                        asset.channels,
                    );
                }
                Err(e) => log::warn!("звук поверхности «{key}»: {e}"),
            }
        }
    }

    /// Догружает один звук в аудиобиблиотеку мира по ключу ассета
    /// (`assets/x.wav`, `x.wav`). `procedural:`/пустые и уже загруженные
    /// пропускаются; ошибка чтения — warn, мир живёт без буфера. Нужен
    /// событиям секвенции: их звуки не приходят из эмиттеров сцены, а
    /// `buffer_for_region` ищет буфер по нормализованному ключу.
    pub(crate) fn ensure_audio_buffer(&mut self, key: &str) {
        let Some(key) = normalize_audio_buffer_key(key) else {
            return;
        };
        if self.audio_buffers.id_of(&key).is_some() {
            self.missing_audio_buffers.remove(&key);
            return;
        }
        // Отсутствующий файл запоминаем: скраб событий зовёт это каждый
        // шаг, повторное чтение и warn на каждом кадре не нужны.
        if self.missing_audio_buffers.contains(&key) {
            return;
        }
        match graphon_audio::buffer::load_audio(surface_audio_disk_path(&key)) {
            Ok(asset) => {
                self.missing_audio_buffers.remove(&key);
                Arc::make_mut(&mut self.audio_buffers).push(
                    key,
                    asset.samples,
                    asset.freq,
                    asset.channels,
                );
            }
            Err(e) => {
                log::warn!("звук секвенции «{key}»: {e}");
                self.missing_audio_buffers.insert(key);
            }
        }
    }

    /// То же с реестром ассетов (этап 18): реестр нужен ДО спавна —
    /// инстансы из сцены резолвят свои uid-ссылки при спавне, а пустой
    /// реестр молча ронял их на путь-фолбэк (и терялся после Ctrl+O).
    pub fn from_scene_in(scene: &SceneData, assets: &crate::asset_ids::AssetRegistry) -> Self {
        // Resolve scene-owned field templates with the same mesh/material code as old
        // nodes, but remove their temporary slots before prefab/physics/animation setup.
        let authored_count = scene.objects.len();
        let field_info: Vec<_> = scene
            .scatter_fields
            .iter()
            .map(|f| (f.seed_id, Mat4::from_cols_array(&f.basis)))
            .collect();
        let prepared = (!field_info.is_empty()).then(|| {
            let mut doc = scene.clone();
            for f in std::mem::take(&mut doc.scatter_fields) {
                let mut o = f.owner;
                o.parent = None;
                o.mesh = "cube".into();
                o.pos = [0.; 3];
                o.scale = [1.; 3];
                o.rot_x = 0.;
                o.rot_y = 0.;
                o.rot_z = 0.;
                o.physics = None;
                o.ragdoll = false;
                o.behavior_graph.clear();
                o.canvas = None;
                o.animation_nla = None;
                o.animation_machine = None;
                o.skeleton = None;
                o.interactable = None;
                doc.objects.push(o);
            }
            doc
        });
        let scene = prepared.as_ref().unwrap_or(scene);
        let scene_serial = NEXT_SCENE_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Библиотека мешей (этап 7): процедурные слоты 0..3 + файловые из
        // сцены. Неудачная загрузка — куб-заглушка с warn, мир живёт.
        // Капа числа мешей нет — раскладка рендера растёт с библиотекой.
        let mut library = MeshLibrary::procedural();
        for mesh_ref in scene.file_mesh_refs() {
            match load_file_mesh_full(mesh_ref) {
                Ok((name, mut loaded)) => {
                    bake_env_morphs(&mut loaded);
                    // Группа LOD (49b): ключ — base-ссылка; пушится один раз,
                    // ссылки с суффиксами `_LODk` регистрируются алиасами.
                    if library.id_of(&name).is_none() {
                        log::info!(
                            "меш «{name}»: {} вершин, {} индексов{}{}",
                            loaded.cpu.vertices.len(),
                            loaded.cpu.indices.len(),
                            if loaded.skin.is_some() {
                                ", скин"
                            } else {
                                ""
                            },
                            if loaded.morphs.is_some() {
                                ", морфы"
                            } else {
                                ""
                            }
                        );
                        push_file_mesh(&mut library, &name, loaded);
                    }
                    if name != mesh_ref {
                        if let Some(id) = library.id_of(&name) {
                            library.add_alias(mesh_ref.to_string(), id);
                        }
                    }
                }
                Err(e) => log::warn!("{e} — объект получит куб-заглушку"),
            }
        }
        // Текстуры материалов (этап 7b): белый слой 0 + PNG из сцены.
        // Капа числа текстур нет — массив слоёв растёт с библиотекой.
        let mut textures = TextureLibrary::with_white_layer();
        // Процедурная «мягкая точка» (этап 17): радиальный спад для
        // билбордов частиц без файловых ассетов (аналог procedural:ping
        // у звука). Ключ — «procedural:soft».
        {
            const S: u32 = 64;
            let mut soft = vec![0u8; (S * S * 4) as usize];
            for y in 0..S {
                for x in 0..S {
                    let dx = (x as f32 + 0.5) / S as f32 * 2.0 - 1.0;
                    let dy = (y as f32 + 0.5) / S as f32 * 2.0 - 1.0;
                    let d = (dx * dx + dy * dy).sqrt().clamp(0.0, 1.0);
                    let a = ((1.0 - d) * (1.0 - d) * 255.0) as u8;
                    let i = ((y * S + x) * 4) as usize;
                    soft[i..i + 4].copy_from_slice(&[255, 255, 255, a]);
                }
            }
            textures.push("procedural:soft".to_string(), &soft, S, S);
        }
        for tex_ref in scene.texture_refs() {
            if textures.id_of(tex_ref).is_some() {
                continue; // процедурные ключи уже в библиотеке — не файлы
            }
            match crate::texture_import::load_material_asset(tex_ref) {
                Ok(asset) => {
                    log::info!("текстура «{tex_ref}» → слой {}", textures.len());
                    textures.push_asset(asset);
                }
                Err(e) => log::warn!("{e} — материал останется без текстуры"),
            }
        }
        let textures = Arc::new(textures);
        // Data-библиотека карт (44b): normal/MR загружаются БЕЗ sRGB-декода
        // (GPU-формат линейный) — сэмплы данных, не цвета. Слой 0 — белый
        // нейтральный (нормаль +Y → гладкая поверхность без карты).
        let mut textures_data = TextureLibrary::with_white_layer();
        for tex_ref in scene.data_texture_refs() {
            if textures_data.id_of(tex_ref).is_some() {
                continue;
            }
            match crate::texture_import::load_material_asset(tex_ref) {
                Ok(asset) => {
                    log::info!("карта «{tex_ref}» → data-слой {}", textures_data.len());
                    textures_data.push_asset(asset);
                }
                Err(e) => log::warn!("{e} — материал останется без карты"),
            }
        }
        let textures_data = Arc::new(textures_data);
        // Библиотека звука (этап 11b): процедурные тоны всегда (демо живёт
        // на свежей выгрузке) + WAV из сцены; неудачный файл — warn.
        let mut audio_buffers = graphon_audio::tone::procedural_library();
        for wav in scene.audio_buffer_refs() {
            match graphon_audio::buffer::load_audio(wav) {
                Ok(asset) => {
                    log::info!(
                        "звук «{}»: {:.2} сек, {} кан.",
                        asset.name,
                        asset.duration_secs(),
                        asset.channels
                    );
                    audio_buffers.push(asset.name, asset.samples, asset.freq, asset.channels);
                }
                Err(e) => log::warn!("{e} — эмиттер останется беззвучным"),
            }
        }
        let audio_buffers = Arc::new(audio_buffers);
        // Визуальные скрипты (23b): прогрузка до построения мира — uid
        // и граф едут в инстансы и в реестры вместе. Скрипты камер —
        // в том же списке (35b): резолв по id камеры ниже.
        let mut bg_loaded: Vec<(u64, u64, String, Option<crate::behavior_graph::BehaviorGraph>)> =
            Vec::new();
        // Несколько скриптов на сущность: обходим списки в порядке .ges.
        let mut push_loaded =
            |bg: &mut Vec<(u64, u64, String, Option<crate::behavior_graph::BehaviorGraph>)>,
             owner: u64,
             paths: &[String],
             what: &str| {
                for path in paths {
                    match load_component_graph_asset(path) {
                        Ok((uid, g)) => {
                            bg.push((owner, uid, graph_rel_key(path), Some(g)));
                        }
                        Err(e) => {
                            log::warn!("скрипт {what} «{path}»: {e}");
                            bg.push((owner, missing_component_graph_uid(path), graph_rel_key(path), None));
                        }
                    }
                }
            };
        for o in &scene.objects {
            push_loaded(&mut bg_loaded, o.id, &o.behavior_graph, "");
        }
        for c in &scene.cameras {
            push_loaded(&mut bg_loaded, c.id, &c.behavior_graph, "камеры");
        }
        // Скрипты огней и пустышек (анимация света) — тот же список.
        for l in &scene.lights {
            push_loaded(&mut bg_loaded, l.id, &l.behavior_graph, "огня");
        }
        for g in &scene.groups {
            push_loaded(&mut bg_loaded, g.id, &g.behavior_graph, "пустышки");
        }
        // Поворот/масштаб узлов для прямых ссылок (BL2): геометрия в
        // библиотеке локальная и стоит пивотом в нуле, авторская ориентация
        // компонуется в трансформ объекта. Префабы не компонуют — у них
        // авторские локали уже в нодах .gesp.
        let mut instance_tuples = scene.to_instances(&library, &textures, &textures_data);
        for (entry, o) in instance_tuples.iter_mut().zip(&scene.objects) {
            if !o.mesh.starts_with("file:") {
                continue;
            }
            if let Some(m) = crate::gltf::node_rot_scale_of_ref(&o.mesh) {
                let (_, _, _, instance, ..) = entry;
                let composed = m * instance.transform;
                instance.transform = composed;
                instance.prev_transform = composed;
            }
        }
        // Index only authored gameplay data once. A linear search for each
        // spawned mesh would turn large grass/instance scenes into O(n²).
        let metadata_by_id: HashMap<_,_> = scene.objects.iter()
            .filter(|o| !o.component_metadata.is_empty())
            .map(|o| (o.id,o.component_metadata.clone())).collect();
        let gameplay_by_id: std::collections::HashMap<u64, crate::scene::GameplayComponents> =
            scene
                .objects
                .iter()
                .filter(|object| !object.gameplay.is_empty())
                .map(|object| (object.id, object.gameplay.clone()))
                .collect();
        let instances: Vec<WorldObject> = instance_tuples
            .into_iter()
            .map(
                |(id, name, parent, instance, physics, enabled, tags, layer, grass, scatter)| {
                    WorldObject {
                        component_metadata: metadata_by_id.get(&id).cloned().unwrap_or_default(),
                        gameplay: gameplay_by_id.get(&id).cloned().unwrap_or_default(),
                        id,
                        name,
                        parent,
                        ragdoll: scene
                            .objects
                            .iter()
                            .find(|o| o.id == id)
                            .map(|o| o.ragdoll)
                            .unwrap_or_default(),
                        // to_instances даёт ЛОКАЛЬНЫЙ трансформ (у корней =
                        // мировой); мировые матрицы собирает recompute_hierarchy
                        // ниже.
                        local: instance.transform,
                        instance,
                        physics,
                        nav_source: scene
                            .objects
                            .iter()
                            .find(|o| o.id == id)
                            .is_some_and(|o| o.nav_source),
                        behavior_graph: bg_loaded
                            .iter()
                            .filter(|(oid, _, _, _)| *oid == id)
                            .map(|(_, uid, _, _)| *uid)
                            .collect(),
                        script_params: scene
                            .objects
                            .iter()
                            .find(|o| o.id == id)
                            .map(|o| o.script_params.clone())
                            .unwrap_or_default(),
                        canvas: scene
                            .objects
                            .iter()
                            .find(|o| o.id == id)
                            .and_then(|o| o.canvas.clone()),
                        enabled,
                        tags,
                        layer,
                        grass,
                        scatter,
                        // Звуковые поверхности/footsteps: авторские данные
                        // меш-ноды сцены; из tuple не идут (runtime их не
                        // использует) — берём по id, как ragdoll выше.
                        sound_surfaces: scene
                            .objects
                            .iter()
                            .find(|o| o.id == id)
                            .map(|o| o.sound_surfaces.clone())
                            .unwrap_or_default(),
                        footsteps: scene
                            .objects
                            .iter()
                            .find(|o| o.id == id)
                            .and_then(|o| o.footsteps.clone()),
                        interactable: scene
                            .objects
                            .iter()
                            .find(|o| o.id == id)
                            .and_then(|o| o.interactable.clone()),
                    }
                },
            )
            .collect();
        let decals = scene.to_decals();
        let post_volumes = scene.to_post_volumes();
        let fog_volume_nodes = scene.to_fog_volumes();
        let reflection_probe_nodes = scene.to_reflection_probes();
        let mut world = Self {
            scene_name: scene.name.clone(),
            deformable_scene: scene.deformables.clone(),
            deformable_play: None,
            deformable_load_error: None,
            play_deformable_original_meshes: None,
            play_deformable_mesh_aliases: Default::default(),
            scene_path: String::new(),
            play_scene_path: None,
            scene_load_error: None,
            project: crate::project::ProjectSettings::default(),
            project_load_error: None,
            project_path: crate::project::default_project_path(),
            assets: assets.clone(),
            asset_db: crate::asset_db::AssetDatabase::default(),
            meshes: Arc::new(library),
            textures,
            textures_data,
            audio_buffers,
            missing_audio_buffers: std::collections::BTreeSet::new(),
            sg_envs: std::cell::RefCell::new(crate::sky_env::SgEnvRegistry::default()),
            groups: {
                let gs: Vec<GroupNode> = scene
                    .groups
                    .iter()
                    .map(|g| {
                        let local = trs(
                            vec3(g.pos[0], g.pos[1], g.pos[2]),
                            vec3(g.rot_x, g.rot_y, g.rot_z),
                            vec3(g.scale[0], g.scale[1], g.scale[2]),
                        );
                        GroupNode {
                            id: g.id,
                            name: g.name.clone(),
                            tags: g.tags.clone(),
                            parent: g.parent,
                            local,
                            transform: local,
                            prev_transform: local,
                            // uid из общего списка bg_loaded (как у камер).
                            behavior_graph: bg_loaded
                                .iter()
                                .filter(|(oid, _, _, _)| *oid == g.id)
                                .map(|(_, uid, _, _)| *uid)
                                .collect(),
                            script_params: g.script_params.clone(),
                            canvas: g.canvas.clone(),
                            spline: g.spline.clone(),
                            reflection_plane: g.reflection_plane.clone(),
                        }
                    })
                    .collect();
                gs
            },
            cameras: {
                let mut cams = scene.to_cameras();
                // Скрипты камер (35b): uid из общего списка bg_loaded по id.
                for c in &mut cams {
                    c.behavior_graph = bg_loaded
                        .iter()
                        .filter(|(oid, _, _, _)| *oid == c.id)
                        .map(|(_, uid, _, _)| *uid)
                        .collect();
                }
                cams
            },
            view_camera: None,
            playing: false,
            play_bg: Default::default(),
            behavior_multithreading: RuntimeKey::BehaviorMt.enabled(),
            behavior_force_parallel: RuntimeKey::BehaviorForce.enabled(),
            behavior_worker_threads: 0,
            behavior_executor: crate::background::BatchExecutor::new(
                crate::background::default_behavior_worker_count(),
            ),
            behavior_snapshot_cache: Default::default(),
            behavior_owner_slots: Default::default(),
            behavior_meta_cache: Default::default(),
            behavior_batch_cache: Default::default(),
            behavior_results_cache: Default::default(),
            behavior_command_pool: Default::default(),
            behavior_async_executor: None,
            behavior_async_sequence: 0,
            behavior_fixed_active: false,
            behavior_async_navigation: true,
            behavior_parallel_jobs: 0,
            behavior_parallel_batches: 0,
            behavior_serial_jobs: 0,
            behavior_parallel_wall_ms: 0.0,
            behavior_serial_wall_ms: 0.0,
            behavior_debug_draw: Vec::new(),
            vehicle_telemetry: Default::default(),
            vehicle_resources: Default::default(),
            vehicle_drivetrain_commands: Default::default(),
            vehicle_advanced: Default::default(),
            bg_grounded: std::collections::HashMap::new(),
            bg_ground_entity: std::collections::HashMap::new(),
            footsteps: super::footsteps::FootstepRuntime::default(),
            bg_air_carrier_velocity: std::collections::HashMap::new(),
            play_time_s: 0.0,
            simulation_session: None,
            alife_authoring: scene.alife_authoring.clone(),
            behavior_graphs: bg_loaded
                .iter()
                .filter_map(|(_, uid, _, g)| g.as_ref().map(|g|(*uid,g.clone())))
                .collect(),
            // Планы компилируются лениво (bg_plan) — кеш стартует пустым.
            bg_plans: std::collections::HashMap::new(),
            behavior_graph_paths: bg_loaded
                .iter()
                .map(|(_, uid, rel, _)| (*uid, rel.clone()))
                .collect(),
            // Кривые .gecv: ссылки загружаются пост-пассом ниже, после
            // спавна префабов; инспектор догружает только новые назначения.
            curves: HashMap::new(),
            curve_paths: HashMap::new(),
            // NLA-композиции .genla — тоже ленивая библиотека:
            // догружают аниматоры (animation_nla) и окно «НЛА».
            nla_assets: HashMap::new(),
            nla_paths: HashMap::new(),
            // Анимационные машины .geam — ленивая библиотека: догружает
            // назначение аниматору (animation_machine) и ноды графов.
            machines: HashMap::new(),
            machine_paths: HashMap::new(),
            skeleton_paths: HashMap::new(),
            skeleton_assets: HashMap::new(),
            skeleton_warned: HashMap::new(),
            machine_fade_scale: 1.0,
            physics_gravity: Vec3::new(
                scene.physics.gravity[0],
                scene.physics.gravity[1],
                scene.physics.gravity[2],
            ),
            physics_joints: scene
                .physics
                .joints
                .iter()
                .map(|j| crate::world::PhysicsJoint {
                    a: j.a,
                    b: j.b,
                    kind: match j.kind {
                        crate::scene::GesJointKind::Fixed => graphon_physics::JointKind::Fixed,
                        crate::scene::GesJointKind::Revolute => {
                            graphon_physics::JointKind::Revolute {
                                axis: glam::vec3(j.axis[0], j.axis[1], j.axis[2]),
                                limits: j.limits.map(|l| (l[0], l[1])),
                            }
                        }
                        crate::scene::GesJointKind::Spherical => {
                            graphon_physics::JointKind::Spherical
                        }
                        crate::scene::GesJointKind::Slider => graphon_physics::JointKind::Slider {
                            axis: glam::vec3(j.axis[0], j.axis[1], j.axis[2]),
                            limits: j.limits.map(|l| (l[0], l[1])),
                        },
                        crate::scene::GesJointKind::Distance => {
                            let (min, max) = j.limits.map(|l| (l[0], l[1])).unwrap_or((0.0, 0.0));
                            graphon_physics::JointKind::Distance { min, max }
                        }
                    },
                    anchor_a: glam::vec3(j.anchor_a[0], j.anchor_a[1], j.anchor_a[2]),
                    anchor_b: glam::vec3(j.anchor_b[0], j.anchor_b[1], j.anchor_b[2]),
                })
                .collect(),
            fog: scene.fog.to_snapshot(),
            fog_noise: None,
            fog_authored: scene.fog.clone(),
            fog_migration_warning: scene.fog.migration_warning(),
            legacy_fog_pref: true,
            exposure: scene.exposure,
            local_post_assets: Default::default(),
            scene_lut: Default::default(),
            scene_dirt: Default::default(),
            cloud_thickness: Default::default(),
            post: PostSettingsSnapshot {
                order: scene.post_effect_order,
                ..PostSettingsSnapshot::default()
            },
            // Локальные туманные объёмы — ноды иерархии (kind: fog_volume);
            // центр = pos ноды, радиус — поле. Кап MAX_FOG_VOLUMES = 16
            // рендер применяет при сборке кадрового снапшота (extract).
            fog_volume_nodes,
            // Reflection-пробы — ноды иерархии (kind: reflection_probe;
            // легаси-список settings.reflection_probes мигрирован в ноды
            // конвертером сцены). Кап MAX_REFLECTION_PROBES — в extract.
            reflection_probe_nodes,
            reflection_probe_baked: std::collections::HashMap::new(),
            play_physics: None,
            play_deformable_colliders: Vec::new(),
            ragdolls: Default::default(),
            ragdoll_poses: Default::default(),
            physics_accum: 0.0,
            play_input_state: crate::input::InputState::default(),
            player_control_enabled: true,
            player_control_epoch: 0,
            camera_control_enabled: true,
            component_ranges: Default::default(),
            component_schemas: None,
            component_inputs: Default::default(),
            component_property_writes: Default::default(),
            interaction_focus: None,
            inspect_session: None,
            play_fixed_input_state: crate::input::InputState::default(),
            play_events: Vec::new(),
            play_frame_event_base: 0,
            play_fixed_events: Vec::new(),
            tag_warned: Default::default(),
            tag_version: 0,
            tag_cache: Default::default(),
            bg_group_vars: Default::default(),
            bg_slots: Default::default(),
            nav_requests: Default::default(),
            nav_queue: Default::default(),
            nav_ready: Default::default(),
            nav_inflight: Default::default(),
            nav_executor: crate::background::BackgroundExecutor::new(
                crate::background::default_nav_worker_count(),
                4096,
            ),
            nav_epoch: 1,
            nav_path_budget: 4,
            nav_paths_processed: 0,
            bg_spatial: Default::default(),
            bg_spatial_stamp: f32::NEG_INFINITY,
            play_remove: Vec::new(),
            play_fx: Vec::new(),
            play_cam: PlayCamera {
                pos: Vec3::ZERO,
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
            },
            play_camera_render_models: HashMap::new(),
            play_camera_bg_events: Vec::new(),
            play_camera_skip_events: 0,
            play_fixed_previous: HashMap::new(),
            fixed_objects: HashMap::new(),
            fixed_wheel_meshes: HashMap::new(),
            fixed_wheel_tags_version: None,
            play_vehicle_wheel_visuals: HashMap::new(),
            play_render_serial: 0,
            play_render_cache: Default::default(),
            scatter_model_cache: Default::default(),
            play_cam_manual: false,
            emitters: scene.to_audio_emitters(),
            bg_sounds: Vec::new(),
            hierarchy_ordinals: Default::default(),
            audio_source_transport: Default::default(),
            play_sound_requests: Vec::new(),
            pad_rumble_requests: Vec::new(),
            save_requests: Vec::new(),
            load_request: None,
            scene_load_request: None,
            scene_fade: None,
            quit_request: false,
            cursor_request: None,
            cursor_capture_request: None,
            graph_cursor_capture: None,
            particles_enabled: true,
            particles: scene.to_particles(),
            particle_sim: crate::particles::ParticleSimulator::default(),
            shader_graphs: HashMap::new(),
            shader_graph_paths: HashMap::new(),
            shader_codes: HashMap::new(),
            materials: HashMap::new(),
            material_paths: HashMap::new(),
            decal_materials: HashMap::new(),
            decal_material_paths: HashMap::new(),
            material_asset_cache: std::cell::RefCell::new(HashMap::new()),
            shader_functions: HashMap::new(),
            shader_function_paths: HashMap::new(),
            post_graph_uids: Vec::new(),
            camera_post_unavailable: Default::default(),
            post_sg_params: HashMap::new(),
            compute_graph_uids: Vec::new(),
            compute_sg_params: HashMap::new(),
            free_light: None,
            free_compute: Vec::new(),
            last_view_source: std::cell::Cell::new((false, None, None)),
            warned_sg_textures: std::cell::RefCell::new(std::collections::HashSet::new()),
            sg_param_cache: std::cell::RefCell::new(HashMap::new()),
            sg_graph_revision: 0,
            material_revision: 0,
            sg_identity_cache: std::cell::RefCell::new(HashMap::new()),
            particle_frame: crate::particles::ParticleFrame::default(),
            audio: scene.audio_settings(),
            time_s: 0.0,
            camera_orbit_radius: scene.camera.orbit_radius,
            camera_height: scene.camera.height,
            orbit_yaw: 0.0,
            camera_target: vec3(
                scene.camera.target[0],
                scene.camera.target[1],
                scene.camera.target[2],
            ),
            // Ракурс «по умолчанию» текущей сцены — цель сброса вида камеры
            // (ленты ribbon): радиус, высота, цель орбиты (как в файле).
            cam_default: (
                scene.camera.orbit_radius,
                scene.camera.height,
                vec3(
                    scene.camera.target[0],
                    scene.camera.target[1],
                    scene.camera.target[2],
                ),
            ),
            navigation: Default::default(),
            free_cam: false,
            free_cam_pos: Vec3::ZERO,
            free_cam_yaw: 0.0,
            free_cam_pitch: 0.0,
            // Клип-плоскости редакторской камеры: до синка из сессии (App)
            // — дефолты бывших констант (см. world/camera.rs).
            editor_cam_near: NEAR,
            editor_cam_far: FAR,
            // Кастомные параметры проекта (42a): layout из .ges.
            custom_params: crate::scene::custom_params_of(&scene.custom_params).0,
            scene_serial,
            scene_version: scene_serial,
            instances,
            scene_scatter: Vec::new(),
            animators: Vec::new(),
            animator_undo_cache: HashMap::new(),
            anim_events: Vec::new(),
            anim_curves: Vec::new(),
            sync_groups: SyncGroups::default(),
            anim_event_log: VecDeque::new(),
            lights: {
                let mut ls = scene.to_point_lights();
                // Скрипты огней: uid из общего списка bg_loaded (как у камер).
                for l in &mut ls {
                    l.behavior_graph = bg_loaded
                        .iter()
                        .filter(|(oid, _, _, _)| *oid == l.id)
                        .map(|(_, uid, _, _)| *uid)
                        .collect();
                }
                ls
            },
            // Солнце и приглушённый заполняющий свет — часть сцены
            // (баланс и комментарии — в scene.rs::demo).
            weather: scene.weather,
            weather_runtime: scene.weather.runtime(),
            weather_preview: false,
            weather_roof: Default::default(),
            time_of_day: scene.time_of_day.clone(),
            time_state: scene.time_of_day.clock.initial_state(),
            time_overrides: Default::default(),
            sky_time_cache: Default::default(),
            sun: scene.to_sun(),
            ambient_sky: scene.ambient_sky(),
            ambient_ground: scene.ambient_ground(),
            debug_view: DebugView::Final,
            shadow_debug: false,
            forward_mask_debug: false,
            shadow_debug_level: 1.0,
            debug_shadow_range: [0.0, 1.0],
            normals_mode: graphon_render::passes::gbuffer::NormalsMode::default(),
            shadows_enabled: true,
            lod_enabled: true,
            lod_bias: 0.0,
            paused: false,
            step_frames: 0,
            bg_trace: false,
            behavior_debug: Default::default(),
            taa_enabled: true,
            vsync: VSync::EveryVBlank,
            output_depth: graphon_gfx::OutputDepth::Auto,
            max_fps: 0.0,
            fog_enabled: scene.fog.global_enabled.unwrap_or(true),
            local_fog_enabled: scene.fog.local_enabled,
            ssr_enabled: true,
            ssr_temporal_enabled: true,
            ssr_roughness_threshold: graphon_render::stage::DEFAULT_SSR_ROUGHNESS_THRESHOLD,
            reflection_probes_enabled: false,
            env_spec_enabled: true,
            planar_reflections_enabled: false,
            planar_plane_y: 0.0,
            planar_plane_normal: glam::Vec3::Y,
            planar_reflection_scale: graphon_render::resources::PLANAR_REFLECTION_DEFAULT_SCALE,
            planar_shadows_enabled: false,
            cas_enabled: true,
            shadow_taa_enabled: true,
            shadows: scene.shadows.validated(),
            ssao: scene.ssao,
            sao: scene.sao,
            occlusion: scene.occlusion,
            occlusion_flags: None,
            bloom_enabled: true,
            dof_enabled: true,
            dlaa_enabled: true,
            dlaa_debug: false,
            smaa_enabled: false,
            smaa_debug: false,
            flares_enabled: true,
            auto_exposure_enabled: true,
            gi_mode: GiMode::Webray,
            gi_accum_enabled: true,
            directional_gi: Default::default(),
            ssrtgi: Default::default(),
            ray_backend: Default::default(),
            glass_enabled: true,
            transparency_mode: Default::default(),
            glass_depth_enabled: true,
            z_prepass_enabled: true,
            mesh_blend_enabled: true,
            pt_temporal_enabled: true,
            pt_denoise_enabled: true,
            pt_accum_enabled: true,
            pt_reset_gi_switch: true,
            pt_reset_lights: false,
            pt_reset_camera: false,
            taa_history_alpha: graphon_render::stage::TAA_HISTORY_ALPHA,
            render_scale: 1.0,
            pt_temporal_max_frames: graphon_render::stage::PT_TEMPORAL_MAX_FRAMES,
            pt_outlier_sigmas: graphon_render::stage::PT_TEMPORAL_OUTLIER_K,
            sky: Default::default(),
            atmosphere: scene.atmosphere.validated(),
            sky_env_intensity: 1.0,
            navmesh: None,
            navmesh_rel: None,
            ui_doc: scene.ui_doc.clone(),
            alife_region_ui: Default::default(),
            sequence_ref: scene.sequence.clone(),
            sequence_refs: scene.sequences.clone(),
            sequence_active: scene.active_sequence as usize,
            sequence_takes: scene.sequence_takes.iter().map(|t| *t as usize).collect(),
            sequence_take: scene.active_take as usize,
            sequence_asset: None,
            sequence_rel: None,
            sequence_layers: Vec::new(),
            sequence_play: None,
            mechanism_sequence_plays: Vec::new(),
            sequence_accum: 0.0,
            sequence_record: None,
            sequence_record_accum: 0.0,
            sequence_record_pending: Vec::new(),
            seq_scrub_active: false,
            seq_scrub_instances: Vec::new(),
            seq_scrub_applied_layers: Vec::new(),
            seq_scrub_warned_clips: std::collections::BTreeSet::new(),
            seq_scrub_backup: std::collections::BTreeMap::new(),
            seq_scrub_layer_backup: std::collections::BTreeMap::new(),
            seq_scrub_nla_backup: std::collections::BTreeMap::new(),
            seq_scrub_view_camera: None,
            seq_scrub_active_camera: None,
            ui_lang: scene.ui_lang.clone(),
            ui_theme_override: String::new(),
            ui: std::cell::RefCell::new(None),
            ui_src: std::collections::BTreeMap::new(),
            ui_input_mode: super::UiInputMode::default(),
            planar_material_bindings: scene.planar_material_bindings.clone(),
            inactive_planar_bindings: Default::default(),
            probe_volumes: scene
                .probe_volumes
                .iter()
                .map(|v| super::probe_volume::ProbeVolumeRuntime {
                    name: v.name.clone(),
                    volume: v.volume,
                    bake: v.bake,
                    density: v.density,
                    density_boxes: v.density_boxes.clone(),
                    bricks: Vec::new(),
                    rel: None,
                })
                .collect(),
            decals,
            post_volumes,
            prefab_instances: Vec::new(),
            packed_slots: Default::default(),
            prefab_reload: Default::default(),
            unresolved_prefabs: Vec::new(),
            prefab_links: std::collections::HashMap::new(),
            editor_hidden: std::collections::HashSet::new(),
            isolated: None,
            // Явный порядок детей (v2): из сцены (вложенность .ges), реордер
            // дерева пишет сюда же.
            child_order: scene.child_order.clone(),
        };
        // Volume-графы локальных объёмов резолвятся после сборки World:
        // loader Shader Graph пишет в общий реестр мира, а нода хранит uid.
        let volume_refs: Vec<(usize, String)> = world
            .fog_volume_nodes
            .iter()
            .enumerate()
            .filter_map(|(i, v)| v.shader_rel.clone().map(|rel| (i, rel)))
            .collect();
        for (i, rel) in volume_refs {
            match world.load_shader_graph(&rel) {
                Ok(uid)
                    if world
                        .shader_graphs
                        .get(&uid)
                        .is_some_and(|g| g.kind == graphon_render::SgKind::Volume) =>
                {
                    world.fog_volume_nodes[i].shader = uid;
                }
                Ok(_) => {
                    log::warn!("volume-граф «{rel}» — класс не Volume, используется legacy fog")
                }
                Err(e) => log::warn!("volume-граф «{rel}»: {e}"),
            }
        }

        world.sky_env_intensity = scene.sky_env_intensity;
        world
            .cloud_thickness
            .selected
            .clone_from(&scene.cloud_thickness_map);
        world.restore_sky_selection(scene);
        world.apply_scene_fog(&scene.fog);
        // Навмеш (.genav): декод сетки из rel-пути — та же сетка в
        // редакторе (оверлей) и в Play (поиск путей).
        if let Some(rel) = &scene.navmesh_rel {
            if let Err(e) = world.load_navmesh(rel) {
                log::warn!("навмеш «{rel}»: {e}");
            }
        }
        // Игровой UI (Этап 1+3, docs/ui.md): .gui-документ уровня и канвасы
        // объектов с компонентом Canvas → единый рантайм (мега-документ,
        // world/ui.rs; шрифты из assets/fonts, «default» → roboto-regular.ttf).
        // Рендерит и в редакторе (смок без Play), интерактивен в Play.
        super::ui::load_scene_ui(&mut world);
        // Постановочная последовательность (.geseq): ссылка из settings,
        // uid резолвится реестром; ошибка — warn, сцена живёт без неё.
        world.load_scene_sequence(assets);
        // Объёмы световых проб (.gepv): геометрия сеток уже в мире (поле
        // выше), декод запечённых SH + валидности — тот же путь, что у
        // навмеша: ассет на вольюм, живёт и в редакторе (оверлей), и
        // в Play (ambient/GI из проб).
        for (index, volume) in scene.probe_volumes.iter().enumerate() {
            if let Some(rel) = &volume.rel {
                if let Err(e) = world.load_probe_volume(index, rel) {
                    log::warn!("объём проб «{rel}»: {e}");
                }
            }
        }
        // Запечённые кубмапы reflection-проб (.gecube, этап В): ноды
        // режима Baked/Custom с baked_rel — чтение тела в карту мира.
        let baked_ids: Vec<u64> = world
            .reflection_probe_nodes
            .iter()
            .filter(|v| v.mode != crate::world::ProbeMode::Realtime && v.baked_rel.is_some())
            .map(|v| v.id)
            .collect();
        for id in baked_ids {
            if let Err(e) = world.load_reflection_probe_baked(id) {
                log::warn!("проба отражений: {e}");
            }
        }
        // Шейдеры материалов из .ges (SG5; 41b — и у поверхностей): в файле
        // путь, в мире — uid; резолв тем же загрузчиком, что у префабов —
        // раньше назначение графа через .ges терялось (to_material даёт 0).
        // Сначала прогрузка (мутабельный мир), потом применение к инстансам.
        for o in &scene.objects {
            let object_shader = match &o.material.shader {
                Some(path) => match world.load_shader_any(path) {
                    Ok(uid) => Some(uid),
                    Err(e) => {
                        log::warn!("материал «{}»: {e}", o.name);
                        // Файл потерян: сентинел — extract рисует розовый
                        // дефолт (не тихий PBR без шейдера).
                        Some(crate::world::MISSING_SHADER_UID)
                    }
                },
                None => None,
            };
            let mut surface_shaders: Vec<(u32, u64)> = Vec::new();
            for s in &o.surfaces {
                let Some(path) = &s.material.shader else {
                    continue;
                };
                match world.load_shader_any(path) {
                    Ok(uid) => surface_shaders.push((s.index, uid)),
                    Err(e) => {
                        log::warn!("поверхность {} «{}»: {e}", s.index, o.name);
                        // Файл потерян: сентинел — розовый дефолт секции.
                        surface_shaders.push((s.index, crate::world::MISSING_SHADER_UID));
                    }
                }
            }
            let Some(inst) = world.instances.iter_mut().find(|i| i.id == o.id) else {
                continue;
            };
            if let Some(uid) = object_shader {
                inst.instance.material.shader = uid;
            }
            for (index, uid) in surface_shaders {
                if let Some(sm) = inst.instance.surface_mats.get_mut(&index) {
                    sm.material.shader = uid;
                }
            }
        }
        // Материалы-ассеты (43): в файле путь, в мире — uid; резолв тем же
        // загрузчиком (он прогружает шейдер и текстуру ассета). Сборка
        // после построения мира — как у шейдеров выше.
        for o in &scene.objects {
            let object_material = match &o.material.material {
                Some(path) => match world.load_material_asset(path) {
                    Ok(uid) => Some(uid),
                    Err(e) => {
                        log::warn!("материал «{}»: {e}", o.name);
                        // Файл потерян: сентинел — extract рисует мадженту,
                        // инспектор показывает «потерян» (не тихий inline).
                        Some(crate::world::MISSING_MATERIAL_UID)
                    }
                },
                None => None,
            };
            let mut surface_materials: Vec<(u32, u64)> = Vec::new();
            for s in &o.surfaces {
                let Some(path) = &s.material.material else {
                    continue;
                };
                match world.load_material_asset(path) {
                    Ok(uid) => surface_materials.push((s.index, uid)),
                    Err(e) => {
                        log::warn!("поверхность {} «{}»: {e}", s.index, o.name);
                        // Файл потерян: сентинел — секция рисуется маджентой.
                        surface_materials.push((s.index, crate::world::MISSING_MATERIAL_UID));
                    }
                }
            }
            let Some(inst) = world.instances.iter_mut().find(|i| i.id == o.id) else {
                continue;
            };
            if let Some(uid) = object_material {
                inst.instance.material_asset = uid;
            }
            for (index, uid) in surface_materials {
                if let Some(sm) = inst.instance.surface_mats.get_mut(&index) {
                    sm.material_asset = uid;
                }
            }
        }
        // Particle-материалы: тот же .gmat-загрузчик прогружает .gsg,
        // overrides и текстуры; потерянный/неподходящий граф оставляет
        // встроенный particle pipeline.
        for p in &scene.particles {
            if let Some(path) = p.params.material.as_ref().filter(|p| !p.is_empty()) {
                if let Err(e) = world.load_material_asset(path) {
                    log::warn!("материал частиц «{}»: {e}", p.name);
                }
            }
        }
        // SG с текстурными нодами на меше без UV: uv = 0 у всех вершин —
        // ноды сэмплят один тексель (0,0) с макс. мипом и материал
        // выглядит плоским «фасетным» (реальный кейс: террейн из Blender
        // без UV-слоя). Развёртка — на стороне контента; обход —
        // мировая проекция (ноды WorldPos/Uv).
        let mut uv_warned: std::collections::HashSet<graphon_render::mesh::MeshId> =
            Default::default();
        for obj in &world.instances {
            let shader = if obj.instance.material_asset != 0 {
                world
                    .resolve_material_asset(obj.instance.material_asset)
                    .map(|a| a.shader)
                    .unwrap_or(0)
            } else {
                obj.instance.material.shader
            };
            if shader == 0 || !uv_warned.insert(obj.instance.mesh) {
                continue;
            }
            let asset = world.meshes.asset(obj.instance.mesh);
            if asset
                .cpu
                .vertices
                .iter()
                .any(|v| v[6] != 0.0 || v[7] != 0.0)
            {
                continue;
            }
            let uses_textures = world
                .shader_graphs
                .get(&shader)
                .map(|g| {
                    g.nodes.iter().any(|n| {
                        matches!(
                            n.kind,
                            graphon_render::shader_graph::SgNodeKind::ConstantTexture { .. }
                                | graphon_render::shader_graph::SgNodeKind::BakedTexture { .. }
                                | graphon_render::shader_graph::SgNodeKind::SampleTextureLevel
                        )
                    })
                })
                .unwrap_or(false);
            if uses_textures {
                log::warn!(
                    "меш «{}» без UV: текстурные ноды шейдер-графа сэмплят один тексель — разверните меш или используйте мировую UV-проекцию",
                    asset.name
                );
            }
        }
        // Материалы вариантов типов расселения (Э7): ссылки .gmat → uid тем
        // же загрузчиком, что у объектов; ошибка — сентинел, слой рисуется
        // маджентой (потеря материала видна, как у объектов).
        for o in &scene.objects {
            let Some(host) = &o.scatter else {
                continue;
            };
            // (тип, вариант) → uid; плоский список параллельно вариантам.
            let mut uids: Vec<Vec<Option<u64>>> = Vec::with_capacity(host.types.len());
            for t in &host.types {
                let mut per_variant = Vec::with_capacity(t.variants.len());
                for v in &t.variants {
                    let path = v.material.as_ref().and_then(|m| m.material.as_deref());
                    per_variant.push(match path {
                        Some(p) => match world.load_material_asset(p) {
                            Ok(uid) => Some(uid),
                            Err(e) => {
                                log::warn!("материал варианта слоя расселения «{p}»: {e}");
                                // Файл потерян: сентинел — слой рисуется маджентой.
                                Some(crate::world::MISSING_MATERIAL_UID)
                            }
                        },
                        None => None,
                    });
                }
                uids.push(per_variant);
            }
            let Some(inst) = world.instances.iter_mut().find(|i| i.id == o.id) else {
                continue;
            };
            let Some(scatter) = inst.scatter.as_mut() else {
                continue;
            };
            for (ti, per_variant) in uids.into_iter().enumerate() {
                if let Some(rt) = scatter.types.get_mut(ti) {
                    for (vi, uid) in per_variant.into_iter().enumerate() {
                        if let (Some(rv), Some(uid)) = (rt.variants.get_mut(vi), uid) {
                            rv.material_asset = uid;
                        }
                    }
                }
            }
        }
        // Материал меша типа расселения без назначения (Э7): сажаемый меш
        // рисуется своим материалом источника (паритет спавна) — общим
        // extract-.gmat рядом с мешем (правка — на всех пользователей,
        // как в Unity/Unreal) + inline-снимок фолбэком. Резолв один раз,
        // при сборке мира: текстуры источника доливаются в библиотеки.
        // Материал хоста остаётся встроенной траве (mesh: None → BLADE) и
        // мешам без материала источника; у .gem он теперь ищется как
        // sibling-.gmat по имени поверхности (gem_scatter_material_of_ref).
        for o in &scene.objects {
            let Some(host) = &o.scatter else {
                continue;
            };
            // Сначала резолв материалов (&mut World целиком), потом
            // применение — иначе заем instances дерётся с библиотеками.
            let pending: Vec<(usize, usize, String)> = host
                .types
                .iter()
                .enumerate()
                .flat_map(|(ti, t)| {
                    t.variants
                        .iter()
                        .enumerate()
                        .filter_map(move |(vi, v)| v.mesh.clone().map(|key| (ti, vi, key)))
                })
                .collect();
            let mut fills: Vec<(
                usize,
                usize,
                graphon_render::snapshot::MaterialSnapshot,
                u64,
            )> = Vec::new();
            for (ti, vi, key) in pending {
                // glTF/blend — материал источника; .gem — sibling-.gmat по
                // имени поверхности; ни того ни другого — слой без правки
                // (материал хоста, прежний вид).
                let filled = if let Some(mi) = crate::editor::spawn::source_material_of_ref(&key) {
                    Some(crate::editor::spawn::scatter_material_of_info(
                        &mut world, &key, &mi,
                    ))
                } else {
                    crate::editor::spawn::gem_scatter_material_of_ref(&mut world, &key)
                };
                if let Some((snapshot, uid)) = filled {
                    fills.push((ti, vi, snapshot, uid));
                }
            }
            let Some(inst) = world.instances.iter_mut().find(|i| i.id == o.id) else {
                continue;
            };
            let Some(scatter) = inst.scatter.as_mut() else {
                continue;
            };
            for (ti, vi, snapshot, uid) in fills {
                let Some(rv) = scatter
                    .types
                    .get_mut(ti)
                    .and_then(|rt| rt.variants.get_mut(vi))
                else {
                    continue;
                };
                if rv.material.is_some() || rv.material_asset != 0 {
                    continue; // inline/.gmat назначены — они главнее
                }
                rv.material = Some(snapshot);
                rv.material_asset = uid;
            }
        }
        if !field_info.is_empty() {
            for (mut owner, (seed_id, basis)) in
                world.instances.drain(authored_count..).zip(field_info)
            {
                owner.local = basis;
                owner.instance.transform = basis;
                owner.instance.prev_transform = basis;
                world
                    .scene_scatter
                    .push(WorldScatterField { owner, seed_id });
            }
        }
        // Материалы декалей (50b): ссылки .gdm → слои пулов + флаги каналов;
        // ошибка резолва — пятно без материала (прежний вид).
        for i in 0..world.decals.len() {
            let mut node = world.decals[i].clone();
            if let Some(gesref) = node.material.clone() {
                if let Err(e) = world.resolve_decal_material(&mut node.snapshot, &gesref) {
                    log::warn!("декаль {}: материал «{}»: {e}", node.id, gesref.path);
                }
            }
            world.decals[i] = node;
        }
        // Reserve every authored holder before derived children can claim its ID.
        // This set lives only during this load; holders are not gameplay entities.
        let prefab_holders: std::collections::HashSet<_> = scene.instances.iter().map(|p| p.id).collect();
        for inst in &scene.instances {
            let t = &inst.transform;
            let m = trs(
                vec3(t.pos[0], t.pos[1], t.pos[2]),
                vec3(t.rot_x, t.rot_y, t.rot_z),
                vec3(t.scale[0], t.scale[1], t.scale[2]),
            );
            if let Err(e) = world.spawn_prefab_ref_reserved(
                inst.id, &inst.source, &inst.name, m, &inst.patches, Some(&prefab_holders),
            ) {
                let warning = format!(
                    "Префаб «{}» (UID {}, путь «{}») не загружен: {e}. Ссылка, трансформация и локальные правки сохранены. Проверьте шаблон и откройте сцену снова.",
                    inst.name, inst.source.uid, inst.source.path,
                );
                log::warn!("{warning}");
                world.unresolved_prefabs.push(UnresolvedPrefabInstance {
                    record: inst.clone(),
                    warning,
                });
            }
        }
        // Материализация поверхностей (41b): у объектов старых сцен нет
        // слотов SurfaceMat — добираются из материала объекта (после резолва
        // шейдеров/ассетов выше, чтобы не потерять uid'ы).
        world.materialize_surface_materials();
        // Аниматоры скин-объектов (этап 13d, слои — этап 31a): после спавна
        // префабов, чтобы инстансы из префабов тоже попали. Старт — первый
        // клип базового слоя с мягким входом; GRAPHON_ANIM_CLIP /
        // GRAPHON_ANIM переопределяют в new().
        world.animators = world
            .instances
            .iter()
            .enumerate()
            .filter_map(|(i, o)| {
                let skin = world.meshes.skin_of(o.instance.mesh)?;
                let mut controller = LayeredAnimator::new(skin.skeleton.rest_local.clone());
                // Поз-модификаторы (32a): авторские цепочки aim/look из
                // sidecar через блок MODS в .gesk (+ их состояния).
                controller.set_modifiers(skin.modifiers.clone());
                if !skin.clips.is_empty() {
                    controller.play_on(0, 0, 0.5);
                }
                Some(Animator {
                    instance: i,
                    mesh: o.instance.mesh,
                    controller,
                    nla: None,
                    machine: None,
                    skeleton_asset: None,
                })
            })
            .collect();
        // Стартовые слои из сцены (этап 31c) — см. World::apply_start_animation_layers.
        world.apply_start_animation_layers(scene);
        world.restore_prefab_animations();
        // NLA-композиции меш-нод (.genla): назначаются аниматору после
        // стартовых слоёв — монтаж оценивается поверх их позы.
        for obj in &scene.objects {
            let Some(gref) = &obj.animation_nla else {
                continue;
            };
            let Some(idx) = world.instances.iter().position(|o| o.id == obj.id) else {
                continue;
            };
            if let Err(e) = world.play_nla(idx, &gref.path) {
                log::warn!("NLA «{}» объекта «{}»: {e}", gref.path, obj.name);
            }
        }
        // Анимационные машины меш-нод (.geam): привязка к аниматору —
        // переходы между записями потом гоняют скрипты.
        for obj in &scene.objects {
            let Some(gref) = &obj.animation_machine else {
                continue;
            };
            let Some(idx) = world.instances.iter().position(|o| o.id == obj.id) else {
                continue;
            };
            if let Err(e) = world.set_machine(idx, &gref.path) {
                log::warn!("машина «{}» объекта «{}»: {e}", gref.path, obj.name);
            }
        }
        // Явно привязанные скелеты меш-нод (.gskel/.gesk): регдолл/ИК/
        // NLA-оценка берут их через pick_skeleton (фолбэк на скелон скина
        // при несовпадении раскладки; assign_skeleton отказывает с warn).
        for obj in &scene.objects {
            let Some(gref) = &obj.skeleton else { continue };
            let Some(idx) = world.instances.iter().position(|o| o.id == obj.id) else {
                continue;
            };
            if let Err(e) = world.assign_skeleton(idx, &gref.path) {
                log::warn!("скелет «{}» объекта «{}»: {e}", gref.path, obj.name);
            }
        }
        // Пост-цепочка сцены (SG7c): только пост-графы, кривые пути — warn.
        world.apply_post_chain(&scene.post_graphs);
        for volume in &scene.post_volumes {
            world.preload_camera_post_stack(&volume.profile.resources.post_stack);
        }
        for camera in &scene.cameras {
            world.preload_camera_post_stack(&camera.post_stack);
        }
        // Пост-параметры (SG9): rel-ключ («assets/…») → uid цепочки.
        // SG16: ключ может быть и рукописным .wgsl — ищем в обоих картах.
        for (key, params) in &scene.post_params {
            if let Some(uid) = world
                .shader_uid_of(key)
                .or_else(|| world.shader_code_uid_of(key))
            {
                world.post_sg_params.insert(uid, params.clone());
            } else {
                log::warn!("пост-параметры «{key}»: граф не в цепочке");
            }
        }
        // Стек compute-графов (SG15) и его параметры.
        world.apply_compute_stack(&scene.compute_graphs);
        for (key, params) in &scene.compute_params {
            if let Some(uid) = world
                .shader_uid_of(key)
                .or_else(|| world.shader_code_uid_of(key))
            {
                world.compute_sg_params.insert(uid, params.clone());
            } else {
                log::warn!("compute-параметры «{key}»: граф не в стеке");
            }
        }
        // Все кривые частиц (включая спавненные префабами) нужны уже первому
        // кадру: отложенный резолв в инспекторе менял картинку при выборе ноды.
        world.load_particle_curve_assets();
        world.recompute_hierarchy();
        world.detach_legacy_scatter(authored_count);
        world.apply_advanced_post(&scene.advanced_post);
        world.sync_local_post_inputs();
        crate::fog_asset::load_world_fields(&mut world, assets);
        world
    }
}
