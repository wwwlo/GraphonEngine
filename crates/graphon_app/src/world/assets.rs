//! Ассеты: поиск по имени/id, рескан реестра, реимпорт мешей,
//! текстур и звуков; загрузка файловых мешей (glTF/blend/gem).
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

/// Диспетчер файловых ссылок мешей по расширению (этапы 7c/13/16b):
/// `.gem` читается напрямую, `.blend` конвертируется Blender'ом в
/// runtime-GLB ([`crate::blend`]), glTF-семейство идёт через runtime-.gem
/// ([`crate::gem_convert`]). Единая точка: сцена .ges и редактор кладут в
/// библиотеку через неё, формат ссылок один — "file:путь#имя".
pub(crate) fn load_file_mesh(r#ref: &str) -> Result<(String, CpuMesh), String> {
    load_file_mesh_full(r#ref).map(|(name, lm)| (name, lm.cpu))
}

/// Полная версия диспетчера (этапы 13a/16e–16g): `LoadedMesh` — геометрия,
/// скин, морфы и запечённый BVH.
///
/// LOD-группы (49b): ссылка `#base_LODk` — тот же ассет, что `#base`;
/// диспетчер только канонизирует КЛЮЧ до `file:путь#base` (уровни 1..n
/// несёт файл LOD0 — путь канонизирует [`crate::gem_convert::load_via_gem`]),
/// пин уровня ставится на инстанс отдельно ([`lod_pin_of_ref`]).
pub(crate) fn load_file_mesh_full(r#ref: &str) -> Result<(String, LoadedMesh), String> {
    let rest = r#ref
        .strip_prefix("file:")
        .ok_or_else(|| format!("«{}»: не file-ссылка", r#ref))?;
    let (path_str, name) = match rest.split_once('#') {
        Some((p, n)) => (p, Some(n)),
        None => (rest, None),
    };
    let resolved = crate::gltf::resolve_asset_path(path_str);
    let lower = path_str.to_ascii_lowercase();
    if lower.ends_with(".gem") {
        let mut lm = crate::gem_convert::load_gem_full(&resolved)?;
        resolve_skeleton_asset(&resolved, &mut lm);
        merge_anim_clips(&resolved, &mut lm);
        return Ok((r#ref.to_string(), lm));
    }
    // Б1 (билд): исходника нет в data/ — конверсия невозможна и не нужна;
    // runtime-.gem резолвится по .meta-сайдкару в load_via_gem.
    let glb = if lower.ends_with(".blend") && resolved.is_file() {
        Some(crate::blend::ensure_glb(&resolved)?)
    } else {
        None
    };
    let mesh_src = glb.clone().unwrap_or_else(|| resolved.clone());
    // Канонический ключ группы LOD: `#base` и `#base_LODk` пушатся в
    // библиотеку одним ассетом, суффиксные ссылки регистрируются алиасами
    // вызывающим (load.rs, content_browser — как раньше). Загрузка идёт по
    // имени LOD0: его файл несёт уровни 1..n (load_via_gem члена канонизирует
    // так же — единый путь).
    let canon = name.and_then(|w| {
        // Б1: в билде имён из источника не достать — LOD-группа резолвится
        // эвристикой в runtime-ветке load_via_gem.
        if !mesh_src.is_file() {
            return None;
        }
        let names = crate::content_browser::read_visual_mesh_names(&mesh_src);
        match lod_group_of(&names, w) {
            Some((base, levels)) if levels.len() >= 2 => {
                Some((format!("file:{path_str}#{base}"), levels[0].1.clone()))
            }
            _ => None,
        }
    });
    let key = canon
        .as_ref()
        .map(|(k, _)| k.clone())
        .unwrap_or_else(|| r#ref.to_string());
    let want = match canon {
        Some((_, lod0)) => Some(lod0),
        None => name.map(str::to_string),
    };
    let mut lm = match glb {
        Some(glb) => crate::gem_convert::load_via_gem(&resolved, &glb, want.as_deref())?,
        None => crate::gem_convert::load_via_gem(&resolved, &resolved, want.as_deref())?,
    };
    resolve_skeleton_asset(&resolved, &mut lm);
    merge_anim_clips(&resolved, &mut lm);
    Ok((key, lm))
}

/// Скелет из ассета `.gskel` (52b): рядом с источником лежит каноничный
/// скелет на несколько мешей — скин переключается на него (remap вершин,
/// каналов клипов и модификаторов по именам, фолбэк при расхождении —
/// см. [`crate::gem_convert::resolve_skeleton_asset`]). До merge `.gean`,
/// чтобы клипы книги валидировались уже против финального скелета.
fn resolve_skeleton_asset(mesh_file: &std::path::Path, lm: &mut LoadedMesh) {
    let Some(skin) = lm.skin.as_mut() else {
        return;
    };
    crate::gem_convert::resolve_skeleton_asset(
        skin,
        mesh_file.parent().unwrap_or(std::path::Path::new(".")),
    );
}

/// Догрузка отдельных клипов `.gean` (AN1) в скин загруженного меша:
/// наборы берутся из папки ФАЙЛА ИСТОЧНИКА (тот, что в ссылке библиотеки
/// «file:путь#имя»), так клипы рядом с source видят и .gem, и
/// glTF/GLB/.blend. Без скина — no-op.
fn merge_anim_clips(mesh_file: &std::path::Path, lm: &mut LoadedMesh) {
    let Some(skin) = lm.skin.as_mut() else {
        return;
    };
    crate::gem_convert::merge_anim_clip_sets(
        skin,
        mesh_file.parent().unwrap_or(std::path::Path::new(".")),
    );
}

/// A _SLOD0 entry opts into separate skinned streams in the same source.
/// The ordinary _LOD path only stores joint indices for the first stream.
pub(crate) fn push_file_mesh(meshes: &mut MeshLibrary, name: &str, loaded: LoadedMesh) {
    let skinned = loaded.skin.is_some() && loaded.morphs.is_none();
    meshes.push_full(name.to_owned(), loaded);
    if !skinned || !name.contains('#') {
        return;
    }
    let Some(prefix) = name.strip_suffix("_SLOD0") else {
        return;
    };
    for level in 1..graphon_render::mesh::SKIN_LOD_COUNT {
        let key = format!("{prefix}_SLOD{level}");
        if meshes.id_of(&key).is_some() {
            continue;
        }
        match load_file_mesh_full(&key) {
            Ok((actual, stream)) if actual == key => {
                meshes.push_full(key, stream);
            }
            _ => break,
        }
    }
}

/// Догрузка файлового меша по ссылке перед спавном из браузера (DnD и
/// двойной клик) и перед запросом 3D-превью тайла: библиотека сцены
/// содержит только меши самой сцены, и ссылка без загрузки промахивалась
/// в куб-заглушку ([`crate::scene::resolve_mesh`]). Регистрация — как при
/// импорте и загрузке сцены: ключ —
/// base-имя, суффиксные ссылки `_LODk` — алиасы. Уже загруженный ключ и
/// не-file-ключи (процедурные примитивы, текстуры) — no-op.
pub(crate) fn ensure_file_mesh(meshes: &mut MeshLibrary, key: &str) {
    if !key.starts_with("file:") || meshes.id_of(key).is_some() {
        return;
    }
    match load_file_mesh_full(key) {
        Ok((name, lm)) => {
            if meshes.id_of(&name).is_none() {
                push_file_mesh(meshes, &name, lm);
            }
            if name != key {
                if let Some(id) = meshes.id_of(&name) {
                    meshes.add_alias(key.to_string(), id);
                }
            }
            log::info!("меш «{name}» догружен по запросу (спавн/превью)");
        }
        Err(e) => log::warn!("{e} — объект получит куб-заглушку"),
    }
}

/// Разбор LOD-суффикса имени (49b): `Anomaly_tree_01_LOD0` ->
/// («Anomaly_tree_01», 0). Суффикс — `_LOD<k>` без учёта регистра, k —
/// непустой хвост цифр. Имя без суффикса — None.
pub(crate) fn parse_lod_suffix(name: &str) -> Option<(String, u32)> {
    let b = name.as_bytes();
    let mut end = b.len();
    while end > 0 && b[end - 1].is_ascii_digit() {
        end -= 1;
    }
    if end == b.len() || end < 4 {
        return None; // после суффикса нет цифр / суффикс не помещается
    }
    let sfx = end - 4;
    if sfx == 0 {
        return None; // base пустой — имя целиком суффикс
    }
    if !b[sfx..end].eq_ignore_ascii_case(b"_lod") {
        return None;
    }
    let level: u32 = name[end..].parse().ok()?;
    Some((name[..sfx].to_string(), level))
}

/// Уровень из суффикса ссылки (49b): `file:путь#base_LOD2` -> Some(2).
/// Ссылки без `#имя` и процедурные имена — None. Пин ставится на инстанс
/// при спавне/загрузке сцены независимо от того, слилась ли группа (у
/// одноуровневого ассета выбор всё равно клампится к 0).
pub(crate) fn lod_pin_of_ref(r#ref: &str) -> Option<u8> {
    let name = r#ref.split_once('#')?.1;
    parse_lod_suffix(name.split('@').next().unwrap_or(name)).map(|(_, k)| k as u8)
}

/// Группировка имён субмешей по LOD-суффиксам (49b): имена `<base>_LOD<k>`
/// одного base собираются в группу. Возвращает (base, уровни (k, имя)) —
/// отсортированы по уровню автора и ПЕРЕНУМЕРОВАНЫ плотно с 0 (дыры
/// 0,2 -> 0,1; кап MAX_MESH_LODS). Запрос — либо сам base, либо суффиксный
/// член группы; прочие имена — None.
pub(crate) fn lod_group_of(
    names: &[String],
    requested: &str,
) -> Option<(String, Vec<(u32, String)>)> {
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<String, BTreeMap<u32, String>> = BTreeMap::new();
    for n in names {
        if let Some((base, level)) = parse_lod_suffix(n) {
            groups.entry(base).or_default().insert(level, n.clone());
        }
    }
    if groups.is_empty() {
        return None;
    }
    let (base, group) = if let Some((b, l)) = parse_lod_suffix(requested) {
        let g = groups.get(&b)?;
        if !g.contains_key(&l) {
            return None; // суффикс не из группы — обычное имя субмеша
        }
        (b, g)
    } else {
        let g = groups.get(requested)?;
        (requested.to_string(), g)
    };
    if !group.contains_key(&0) {
        log::warn!(
            "lod: у «{base}» нет уровня 0 — нумерация начинается с {:?}, перенумеровано с 0",
            group.keys().next()
        );
    }
    let mut levels = Vec::with_capacity(group.len());
    for (i, (_k, name)) in group.iter().enumerate() {
        if i >= graphon_render::mesh::MAX_MESH_LODS {
            log::warn!(
                "lod: у «{base}» уровней больше капа {} — лишние отброшены",
                graphon_render::mesh::MAX_MESH_LODS
            );
            break;
        }
        levels.push((i as u32, name.clone()));
    }
    Some((base, levels))
}

/// GRAPHON_MORPH="индекс:вес,…" (этап 16g, диагностика): статически запечь
/// веса морф-таргетов в геометрию при загрузке — визуальный смоук морфов
/// без GPU-пути (анимация весов — будущий этап).
pub(crate) fn bake_env_morphs(loaded: &mut LoadedMesh) {
    let Ok(spec) = std::env::var("GRAPHON_MORPH") else {
        return;
    };
    let Some(morphs) = loaded.morphs.clone() else {
        return;
    };
    let mut weights = vec![0.0f32; morphs.names.len()];
    for pair in spec.split(',') {
        let Some((idx, w)) = pair.split_once(':') else {
            continue;
        };
        if let (Ok(i), Ok(w)) = (idx.trim().parse::<usize>(), w.trim().parse::<f32>()) {
            if i < weights.len() {
                weights[i] = w;
            }
        }
    }
    if weights.iter().any(|&w| w != 0.0) {
        loaded.cpu = morphs.apply(&loaded.cpu, &weights);
        log::info!(
            "GRAPHON_MORPH: запечены веса {weights:?} ({:?})",
            morphs.names
        );
    }
}

impl World {
    /// Индекс первого объекта с именем `name` (панели и логи; спавн-имена
    /// «Куб N» уникальны). Для ссылок на сущности есть `index_of_id`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn index_of_name(&self, name: &str) -> Option<usize> {
        self.instances.iter().position(|o| o.name == name)
    }

    /// Индекс объекта по стабильному id (иерархия, attach, ссыл сцены).
    pub(crate) fn index_of_id(&self, id: u64) -> Option<usize> {
        self.instances.iter().position(|o| o.id == id)
    }

    /// Свежий скан реестра и базы ассетов (после импорта/перемещения
    /// файлов, структурных событий вотчера).
    pub fn rescan_assets(&mut self) {
        let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
        self.assets.rescan(root);
        self.asset_db = crate::asset_db::AssetDatabase::scan(root);
        self.reload_component_graphs_after_rescan(root);
        self.refresh_linked_catalog(root);
        self.refresh_asset_consumers_in(root);
    }

    /// Rebind scene-owned resources after paths or UID mappings change.
    pub(crate) fn refresh_asset_consumers_in(&mut self, root: &std::path::Path) {
        self.refresh_sky_after_rescan(root);
        self.reload_cloud_thickness_in(root);
        self.refresh_camera_post_assets();
        self.sync_local_post_inputs_in(root, Some("*"));
        self.reload_scene_lut_in(root);
        self.reload_scene_dirt_in(root);
    }

    /// Update only a changed folder and its descendants. The database is
    /// authoritative for UID mappings; the shared AssetRegistry receives the
    /// resulting path changes without a full rescan.
    pub fn reconcile_asset_subtree(
        &mut self,
        rel: &str,
    ) -> Result<crate::asset_db::SubtreeChanges, String> {
        self.reconcile_asset_subtree_in(std::path::Path::new(crate::content_browser::ROOT), rel)
    }

    pub fn reconcile_asset_subtree_in(
        &mut self,
        root: &std::path::Path,
        rel: &str,
    ) -> Result<crate::asset_db::SubtreeChanges, String> {
        let changes = self.asset_db.reconcile_subtree(root, rel)?;
        for removed in &changes.removed {
            self.assets.remove_record(removed);
        }
        for added in &changes.upserted {
            if let Some(uid) = self.asset_db.by_rel.get(added).copied() {
                self.assets.upsert_record(root, added, uid);
            }
        }
        for path in &changes.upserted {
            if path.to_ascii_lowercase().ends_with(".geb") {
                if let Err(e)=self.reimport_component_graph(root,path){log::warn!("{e}");}
            }
        }
        for path in &changes.removed {
            if path.to_ascii_lowercase().ends_with(".geb"){self.on_component_graph_removed(path);}
        }
        if changes.removed.iter().chain(&changes.upserted).any(|p|Self::linked_asset_extension(p)) {
            self.refresh_linked_catalog(root);
        }
        Ok(changes)
    }

    /// Обновление записи ассета в базе (вотчер: изменился один файл) —
    /// без полного рескана.
    pub fn refresh_asset_record(&mut self, rel: &str) -> Option<bool> {
        self.refresh_asset_record_in(std::path::Path::new(crate::content_browser::ROOT), rel)
    }

    /// Вариант с явным корнем (тесты используют временный каталог).
    pub fn refresh_asset_record_in(&mut self, root: &std::path::Path, rel: &str) -> Option<bool> {
        // Direct reimport callers (including an explicitly selected source
        // shader) may supply its absolute filename together with the root.
        // Store only its relative filename; never persist an absolute key or
        // allow a filename outside the supplied root to enter the index.
        let relative;
        let rel = if std::path::Path::new(rel).is_absolute() {
            let base = std::path::absolute(root).ok()?;
            relative = std::path::Path::new(rel)
                .strip_prefix(base)
                .ok()?
                .to_str()?
                .replace('\\', "/");
            relative.as_str()
        } else {
            rel
        };
        let changed = self.asset_db.refresh_one(root, rel)?;
        self.sync_index_uid(root, rel);
        Some(changed)
    }

    pub(crate) fn refresh_asset_record_verified_in(
        &mut self,
        root: &std::path::Path,
        rel: &str,
    ) -> Option<bool> {
        let changed = self.asset_db.refresh_one_verified(root, rel)?;
        self.sync_index_uid(root, rel);
        Some(changed)
    }

    fn sync_index_uid(&mut self, root: &std::path::Path, rel: &str) {
        if let Some(uid) = self.asset_db.by_rel.get(rel).copied() {
            self.assets.upsert_record(root, rel, uid);
        }
    }

    /// Keep the UID resolver and search index consistent after an external
    /// deletion. File watchers can report a remove without a structural event.
    pub fn remove_asset_record(&mut self, rel: &str) {
        self.remove_asset_record_in(std::path::Path::new(crate::content_browser::ROOT), rel);
    }

    pub fn remove_asset_record_in(&mut self, root: &std::path::Path, rel: &str) {
        self.asset_db.remove_and_persist(root, rel);
        if rel.to_ascii_lowercase().ends_with(".geb"){self.on_component_graph_removed(rel);}
        self.assets.remove_record(rel);
        if Self::linked_asset_extension(rel){self.refresh_linked_catalog(root);}
    }

    fn linked_asset_extension(path:&str)->bool{
        std::path::Path::new(path).extension().and_then(|x|x.to_str())
            .is_some_and(|ext| ["gcs","gcp","geb"].iter().any(|e|ext.eq_ignore_ascii_case(e)))
    }
    fn refresh_linked_catalog(&mut self,root:&std::path::Path){
        if self.component_schemas.is_some(){
            if let Err(e)=self.reload_component_schemas_in(root){log::warn!("Компоненты: {e}");}
        }
    }

    /// Reimport a live filesystem change and synchronize the searchable index.
    /// Some runtime documents (.gstyle, .guit, .guivm) have no MetaKind and
    /// must keep their existing successful reload path without an index row.
    pub(crate) fn reimport_asset_from_watcher(
        &mut self,
        root: &std::path::Path,
        rel: &str,
    ) -> Result<(), String> {
        if crate::asset_ids::checked_index_path(root, rel).is_none() {
            return Err(format!("invalid watcher asset path: {rel}"));
        }
        let revision = self.asset_db.revision;
        let result = self.reimport_asset_in(root, rel);
        let index_ok = revision != self.asset_db.revision
            || crate::asset_ids::meta_kind_of(rel).is_none()
            || self.refresh_asset_record_verified_in(root, rel).is_some();
        result.and_then(|()| {
            if index_ok {
                Ok(())
            } else {
                Err(format!("asset index refresh failed: {rel}"))
            }
        })
    }

    /// Реимпорт ассета (этап 15c, Unigine-стиль): свежий контент с диска
    /// подменяет загруженный НА МЕСТЕ — MeshId/слой текстуры/ключ звука
    /// стабильны, инстансы и эмиттеры не ремапятся, рендер перезаливает
    /// буферы по поколениям. Ассет не загружен в библиотеки — обновляется
    /// только запись (контент подхватится при следующей загрузке сцены).
    /// Операция над ассетом, не над авторскими данными сцены — не-undoable.
    pub fn reimport_asset(&mut self, rel: &str) -> Result<(), String> {
        self.reimport_asset_in(std::path::Path::new(crate::content_browser::ROOT), rel)
    }

    /// Вариант с явным корнем (тесты используют временный каталог).
    pub fn reimport_asset_in(&mut self, root: &std::path::Path, rel: &str) -> Result<(), String> {
        if crate::asset_ids::meta_kind_of(rel) == Some(crate::asset_ids::MetaKind::ColorLut) {
            self.refresh_asset_record_in(root, rel);
            self.reload_selected_lut_if_changed(root, rel);
            return Ok(());
        }
        self.reload_cloud_thickness_if_changed(root, rel);
        self.reload_selected_dirt_if_changed(root, rel);
        let shader = rel.ends_with(".gsg") || rel.ends_with(".wgsl");
        let previous = shader
            .then(|| {
                self.shader_uid_of(rel)
                    .or_else(|| self.shader_code_uid_of(rel))
            })
            .flatten();
        let selected_sky = self.is_selected_sky_path(rel);
        let result = if selected_sky && self.sky_mode() == SkyMode::Graph {
            // The same load updates the graph library and the explicit sky selection.
            self.reload_selected_sky(root)
        } else {
            // A texture can also be used by a material: preserve its normal reimport.
            let sky_result = if selected_sky {
                self.reload_selected_sky(root)
            } else {
                Ok(())
            };
            self.reimport_asset_content(root, rel).and(sky_result)
        };
        if shader {
            if let Some(uid) = previous {
                let file = root.join(rel);
                let actual = crate::asset_ids::global_uid_of(&file)
                    .or_else(|| crate::asset_ids::read_meta(&file).map(|meta| meta.uid));
                if result.is_err() || actual != Some(uid) {
                    self.camera_post_unavailable.insert(uid);
                }
            }
        }
        let texture =
            crate::asset_ids::meta_kind_of(rel) == Some(crate::asset_ids::MetaKind::Texture);
        if result.is_ok() && (shader || texture) {
            // A missing camera graph or a texture override can first arrive via
            // a single Changed event (without a structural rescan).
            let key = super::graphs::graph_rel_key(rel);
            let affected: Vec<_> = self
                .cameras
                .iter()
                .flat_map(|c| {
                    c.post_stack
                        .iter()
                        .take(graphon_render::resources::MAX_POST_STACK_ENTRIES)
                })
                .chain(self.post_volumes.iter().flat_map(|v| {
                    v.profile
                        .resources
                        .post_stack
                        .iter()
                        .take(graphon_render::resources::MAX_POST_STACK_ENTRIES)
                }))
                .filter(|e| {
                    if shader {
                        super::graphs::graph_rel_key(
                            self.assets.path_of(e.graph.uid).unwrap_or(&e.graph.path),
                        ) == key
                    } else {
                        e.params.values().any(|v| {
                            matches!(v, graphon_render::shader_graph::SgParamValue::Texture(t)
                        if super::graphs::graph_rel_key(&t.path) == key)
                        })
                    }
                })
                .cloned()
                .collect();
            for entry in &affected {
                self.preload_camera_post_stack(std::slice::from_ref(entry));
            }
        }
        result
    }

    fn reimport_asset_content(&mut self, root: &std::path::Path, rel: &str) -> Result<(), String> {
        let path = root.join(rel);
        if !path.is_file() {
            return Err(format!("реимпорт {rel}: файла нет на диске"));
        }
        if rel.to_ascii_lowercase().ends_with(".geb"){
            let result=self.reimport_component_graph(root,rel);
            self.refresh_asset_record_in(root,rel);
            if self.component_schemas.is_some() {
                let catalog=self.reload_component_schemas_in(root);
                return result.and(catalog);
            }
            return result;
        }
        if Self::linked_asset_extension(rel) {
            self.refresh_asset_record_in(root,rel);
            if self.component_schemas.is_some(){self.reload_component_schemas_in(root)?;}
            return Ok(());
        }
        if rel.ends_with(".gstyle") {
            return super::ui::reload_ui_style_if_active(self, rel);
        }
        if rel.ends_with(".guit") {
            self.rebuild_ui();
            return Ok(());
        }
        if rel.ends_with(".guivm") {
            // Recompile typed property ids after a schema asset changes.
            self.rebuild_ui();
            return Ok(());
        }
        match crate::content_browser::classify(
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default(),
        ) {
            Some(crate::content_browser::AssetKind::Mesh) => self.reimport_mesh(root, rel, &path),
            Some(crate::content_browser::AssetKind::Texture) => {
                self.reimport_texture(root, rel, &path)
            }
            Some(crate::content_browser::AssetKind::Sound) => self.reimport_sound(root, rel, &path),
            // Шейдер-граф (SG11a): перезагрузка в мир — uid тот же, вариант
            // перекомпилируется на следующем кадре по structure_key.
            Some(crate::content_browser::AssetKind::ShaderGraph) => self
                .load_shader_graph(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Материал-ассет (43): перезагрузка .gmat — uid тот же, все
            // пользователи (объекты/поверхности) обновляются на кадре.
            Some(crate::content_browser::AssetKind::Material) => self
                .load_material_asset(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Игровой UI (.gui, Этап 2): активный документ сцены
            // пересобирает рантайм; чужой — только запись в базе.
            Some(crate::content_browser::AssetKind::UiDocument) => {
                super::ui::reload_ui_doc_if_active(self, rel)
                    .map_err(|e| format!("реимпорт {rel}: {e}"))?;
                self.refresh_asset_record_in(root, rel)
                    .map(|_| ())
                    .ok_or_else(|| format!("реимпорт {rel}: файл не читается"))
            }
            // Граф-функция (SG19): перезагрузка .gsf — тело в снапшоте
            // кадра обновится, потребитель пересоберётся по structure_key.
            Some(crate::content_browser::AssetKind::ShaderFunction) => self
                .load_shader_function(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Исходник шейдера (SG14b/SG16): правка .wgsl перегенерирует
            // соседний .gsg (если импорт уже делался — тот перезагрузится
            // вотчером отдельным событием); иначе перезагружает назначенный
            // рукописный шейдер — рендер перекомпилирует вариант по хэшу
            // текста. Битый файл: ошибка наружу, старый вариант остаётся.
            Some(crate::content_browser::AssetKind::ShaderCode) => {
                if let Some(gsg_rel) = crate::importer::regen_wgsl_graph_if_exists(rel) {
                    self.load_shader_graph(&gsg_rel)
                        .map(|_| ())
                        .map_err(|e| format!("реимпорт {rel}: {e}"))?;
                }
                let wanted_by_camera = self.cameras.iter().flat_map(|c| &c.post_stack).any(|e| {
                    let path = self.assets.path_of(e.graph.uid).unwrap_or(&e.graph.path);
                    super::graphs::graph_rel_key(path) == super::graphs::graph_rel_key(rel)
                });
                if self.shader_code_uid_of(rel).is_some() || wanted_by_camera {
                    self.load_shader_code(rel)
                        .map(|_| ())
                        .map_err(|e| format!("реимпорт {rel}: {e}"))?;
                }
                self.refresh_asset_record_in(root, rel)
                    .map(|_| ())
                    .ok_or_else(|| format!("реимпорт {rel}: файл не читается"))
            }
            // Кривая/градиент (.gecv): перезагрузка в библиотеку мира — uid
            // тот же; частицы подхватывают новую форму на следующем кадре.
            // Битый файл: ошибка наружу, старый ассет остаётся (загрузчик
            // не затирает).
            Some(crate::content_browser::AssetKind::Curve) => self
                .load_curve_asset(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // NLA-композиция (.genla): перезагрузка в библиотеку мира —
            // аниматоры подхватывают новый монтаж на следующем кадре.
            Some(crate::content_browser::AssetKind::NlaComposition) => self
                .load_nla_asset(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Анимационная машина (.geam): перезагрузка в библиотеку мира —
            // аниматоры подхватывают новые кривые на следующем кадре.
            Some(crate::content_browser::AssetKind::AnimMachine) => self
                .load_machine_asset(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Последовательность (.geseq): активный файл сцены перечитывается
            // в рантайм, чужой — только запись в базе (docs/ASSETS.md).
            Some(crate::content_browser::AssetKind::Sequence) => {
                self.reload_sequence_if_active(root, rel)
                    .map_err(|e| format!("реимпорт {rel}: {e}"))?;
                self.refresh_asset_record_in(root, rel)
                    .map(|_| ())
                    .ok_or_else(|| format!("реимпорт {rel}: файл не читается"))
            }
            // Сцены/префабы — только данные: контент читается при загрузке.
            Some(_) => self
                .refresh_asset_record_in(root, rel)
                .map(|_| ())
                .ok_or_else(|| format!("реимпорт {rel}: файл не читается")),
            None => Err(format!("реимпорт {rel}: тип не распознан")),
        }
    }

    /// Реимпорт меша: имена мешей файла (для .blend — после конверсии
    /// runtime; .gem — один ключ без «#имя», этап 16c) → замена загруженных
    /// ключей «file:rel#имя» на месте. П2: контент, совпадающий с записанным
    /// в .meta хэшем, реимпорт не запускает — вотчер шумит событиями и на
    /// mtime-пляску (сохранение без изменений, копирование), а конверсия
    /// (Blender!) дорога. П5а: разошёлся отпечаток sidecar-покраски
    /// (`.paint` поправлен извне) — пропуск не работает, цвета обязаны
    /// доехать до runtime.
    pub(crate) fn reimport_mesh(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        // Настройки импорта (18a×48): контент не менялся, но сменились
        // настройки — runtime-.gem устарел по отпечатку, пропускать нельзя:
        // полный путь через load_via_gem переконвертирует. Без gem-слоя в
        // .meta (нативные .gem, неконвертированные) — прежнее поведение.
        let runtime_stale_by_settings = crate::asset_ids::read_meta(path)
            .filter(|m| m.runtime_conv_gem.is_some())
            .map(|m| {
                let st = m.settings.clone().unwrap_or_default();
                !m.runtime_fresh(&st)
            })
            .unwrap_or(false);
        if crate::asset_ids::content_matches_meta(path)
            && !paint_sidecar_changed(path)
            && !runtime_stale_by_settings
        {
            log::debug!("реимпорт {rel}: хэш контента не изменился — пропуск");
            self.refresh_asset_record_in(root, rel);
            return Ok(());
        }
        // SpeedTree raw XML: переконверсия в .gem/текстуры/.gmat, дальше
        // ключи как у .gem (файл-результат рядом с источником).
        let mut eff_rel = rel.to_string();
        if crate::content_browser::is_speedtree_raw(path) {
            crate::speedtree::import_speedtree_source(path)?;
            let stem = rel.rsplit_once('.').map(|(s, _)| s).unwrap_or(rel);
            eff_rel = format!("{stem}.gem");
        }
        let keys: Vec<String> = if crate::content_browser::is_gem(path)
            || crate::content_browser::is_speedtree_raw(path)
        {
            vec![format!("file:{eff_rel}")]
        } else {
            let mesh_src = if crate::content_browser::is_blend(path) {
                crate::blend::ensure_glb(path)?
            } else {
                path.to_path_buf()
            };
            crate::content_browser::read_visual_mesh_names(&mesh_src)
                .iter()
                .map(|n| format!("file:{rel}#{n}"))
                .collect()
        };
        if keys.is_empty() {
            return Err(format!("реимпорт {rel}: мешей нет или файл не читается"));
        }
        let mut replaced = 0usize;
        let mut replaced_ids = std::collections::HashSet::new();
        for key in &keys {
            let Some(id) = self.meshes.id_of(key) else {
                continue;
            };
            // Группа LOD (49b): ключи `#base_LODk` — алиасы одного ассета,
            // замена один раз.
            if !replaced_ids.insert(id) {
                continue;
            }
            match load_file_mesh_full(key) {
                Ok((_, lm)) => {
                    // Имена поверхностей до/после: правки surface_mats/
                    // surface_params привязаны индексами — при изменении
                    // порядка/набора примитивов переезжают по именам (как
                    // назначения .gmat по source_name).
                    let old_names: Vec<String> = self
                        .meshes
                        .try_asset(id)
                        .map(|a| a.surfaces.iter().map(|s| s.name.clone()).collect())
                        .unwrap_or_default();
                    let new_names: Vec<String> =
                        lm.surfaces.iter().map(|s| s.name.clone()).collect();
                    if Arc::make_mut(&mut self.meshes).replace_full(
                        id,
                        lm.cpu,
                        lm.skin,
                        lm.morphs,
                        lm.bvh,
                        lm.surfaces,
                        lm.lods,
                        lm.cols,
                    ) {
                        replaced += 1;
                        remap_surface_edits(&mut self.instances, id, &old_names, &new_names);
                    }
                }
                Err(e) => log::warn!("реимпорт {key}: {e} — старая геометрия осталась"),
            }
        }
        self.refresh_asset_record_in(root, rel);
        // .blend (BL6): первоклассные .gem/.gesk рядом с source
        // переписываются вместе с runtime — иначе правка .blend оставляет
        // их протухшими. Рескан — новые/переписанные файлы в базу.
        if crate::content_browser::is_blend(path) {
            if let Err(e) =
                crate::content_browser::asset_ops::export_gem_for_source_in(root, self, rel)
            {
                log::warn!("{e}");
            } else {
                self.rescan_assets();
            }
        }
        if replaced == 0 {
            log::info!("реимпорт {rel}: в библиотеках загруженных мешей нет — обновлена запись");
            return Ok(());
        }
        self.touch();
        log::info!("реимпорт {rel}: мешей заменено {replaced}");
        Ok(())
    }

    /// Пользовательская покраска кисти → sidecar source (П5c). Отпечаток в
    /// .meta не трогается: следующий же реимпорт (событие вотчера на
    /// записанном .paint) конвертирует runtime ПОД свежий sidecar и сам
    /// записывает отпечаток — цикл не образуется. Вызывается после КАЖДОЙ
    /// смены цветов меша: мазок (commit) и undo/redo `PaintStroke` — иначе
    /// откатанная кисть воскресает после рестарта из sidecar.
    ///
    /// Процедурные меши — session-only, no-op. Файловый: ВСЕ уровни CPU-
    /// ассета записываются ПОЛНОСТЬЮ (история кисти), чужие уровни/меши
    /// sidecar сохраняются. Размещение уровней (П5d):
    /// - нативный `.gem` один файл несёт все LOD (block'и LODS) — уровни
    ///   0..k идут в ОДНУ запись под именем header'а;
    /// - glTF/GLB/.blend-группы (49b) — уровни запечены в файл LOD0, ключи
    ///   записей — ИМЕНА ЧЛЕНОВ группы (конверсия читает sidecar по имени
    ///   субмеши уровня; имя base-ссылки членом не является), уровень 0 —
    ///   под именем субмеши LOD0;
    /// - прочие glTF-меши — уровень 0 под `#имя` ссылки (или первый
    ///   визуальный), уровни 1.. — под `MeshLod::name`.
    pub(crate) fn sync_paint_sidecar(&self, mesh: MeshId) -> Result<(), String> {
        let Some(asset) = self.meshes.try_asset(mesh) else {
            return Ok(()); // меш реимпортом уехавшего id панели — синчить некуда
        };
        let Some(rest) = asset.name.strip_prefix("file:") else {
            return Ok(()); // процедурный «cube» и т.п. — покраска session-only
        };
        let (rel, pinned) = match rest.split_once('#') {
            Some((p, n)) => (p.to_string(), Some(n)),
            None => (rest.to_string(), None),
        };
        let resolved = crate::gltf::resolve_asset_path(&rel);
        let is_gem = rel.to_ascii_lowercase().ends_with(".gem");
        // Ключ уровня 0 по виду source: у .gem — имя header'а; у glTF/GLB/
        // .blend — `#имя` ссылки, иначе первый визуальный меш файла.
        let source_name = if is_gem {
            graphon_render::gem::read_mesh_name(&resolved)?
        } else {
            match pinned {
                Some(n) => n.to_string(),
                None => {
                    let mesh_src = if rel.to_ascii_lowercase().ends_with(".blend") {
                        crate::blend::ensure_glb(&resolved)?
                    } else {
                        resolved.clone()
                    };
                    let first = crate::content_browser::read_visual_mesh_names(&mesh_src)
                        .into_iter()
                        .next()
                        .ok_or_else(|| format!("sync_paint: {} — мешей нет", rel))?;
                    first
                }
            }
        };
        // Цвета CPU-вершинами уровня (канал [12..16]) в плотный список.
        let cpu_colors = |cpu: &graphon_render::mesh::CpuMesh| -> Vec<[f32; 4]> {
            cpu.vertices
                .iter()
                .map(|v| {
                    let mut c = [0.0f32; 4];
                    c.copy_from_slice(&v[12..16]);
                    c
                })
                .collect()
        };
        // Ключи уровней glTF-группы (49b) — ИМЕНА ЧЛЕНОВ: уровни 1..n
        // живут в файле LOD0 и конверсия читает sidecar по авторскому
        // имени субмеши уровня (уровень 0 её записи, П5d); имя base-ссылки
        // членом не является (и имена уровней файла — header LOD0 для всех
        // уровней, под ними записи затирали бы друг друга). Не-группа —
        // прежние ключи (#имя ссылки / lod.name).
        let group_members: Option<Vec<String>> = (|| {
            if is_gem {
                return None;
            }
            let mesh_src = if rel.to_ascii_lowercase().ends_with(".blend") {
                crate::blend::ensure_glb(&resolved).ok()?
            } else {
                resolved.clone()
            };
            let names = crate::content_browser::read_visual_mesh_names(&mesh_src);
            let (_, levels) = lod_group_of(&names, &source_name)?;
            (levels.len() >= 2).then(|| levels.into_iter().map(|(_, m)| m).collect())
        })();
        // Записи уровня: (ключ sidecar, индекс уровня в его списке, цвета).
        let mut levels: Vec<(String, usize, Vec<[f32; 4]>)> = Vec::new();
        if is_gem {
            // Все уровни нативного `.gem` (LOD-блоки файла) — в одну запись
            // по имени header'а, уровни подряд по индексу.
            levels.push((source_name.clone(), 0, cpu_colors(&asset.cpu)));
            for lod in &asset.lods {
                levels.push((source_name.clone(), levels.len(), cpu_colors(&lod.cpu)));
            }
        } else {
            // GlTF-семейство: уровень красит запись МОЕГО уровня (уровень 0
            // в его записи) — группа по именам членов, иначе по lod.name.
            let key_of = |k: usize, fallback: &str| -> String {
                group_members
                    .as_ref()
                    .and_then(|members| members.get(k).cloned())
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| fallback.to_string())
            };
            levels.push((key_of(0, &source_name), 0, cpu_colors(&asset.cpu)));
            for (k, lod) in asset.lods.iter().enumerate() {
                if group_members.is_none() && lod.name.is_empty() {
                    log::warn!("sync_paint: у «{source_name}» уровень без имени автора — пропущен");
                    continue;
                }
                levels.push((key_of(k + 1, &lod.name), 0, cpu_colors(&lod.cpu)));
            }
        }
        let mut set = graphon_render::paint::read_paint_sidecar(&resolved)
            .unwrap_or_else(graphon_render::paint::PaintSet::new);
        for (key, level, colors) in &levels {
            if !set.set_level(key, *level, colors.clone()) {
                return Err(format!(
                    "sync_paint: {key}: уровень {level} недостижим ({} цветов)",
                    colors.len()
                ));
            }
        }
        let sidecar = graphon_render::paint::paint_sidecar_path(&resolved);
        graphon_render::paint::write_paint_sidecar(&sidecar, &set)
            .map_err(|e| format!("sync_paint: {e}"))?;
        let (key0, _level0, colors0) = levels[0].clone();
        log::info!(
            "покраска «{key0}» сохранена (уровней {}): {} вершин → {}",
            levels.len(),
            colors0.len(),
            sidecar.display()
        );
        Ok(())
    }

    /// Реимпорт текстуры: замена слоя на месте (ключ «<корень>/<путь>» —
    /// в мире ключи текстур выглядят как «assets/…»). Контент не менялся и
    /// конверсия `.gtex` свежа — mtime-шум отсеивается без переконверсии.
    pub(crate) fn reimport_texture(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        // Guard вотчера (П2): правки без изменения содержимого + свежая
        // tex-конверсия — ничего не делаем (как reimport_mesh).
        let settings = crate::texture_import::tex_settings_of(path);
        let verified = crate::asset_ids::content_hash(path)
            .ok_or_else(|| format!("{rel}: cannot read source"))?;
        let meta = crate::asset_ids::refresh_meta_hashed(
            path,
            crate::asset_ids::MetaKind::Texture,
            Some(verified),
        )
        .ok_or_else(|| format!("{rel}: cannot refresh texture metadata"))?
        .record;
        let gtex = crate::texture_import::runtime_gtex_path(path, meta.uid);
        if crate::texture_import::tex_runtime_fresh(&meta, &settings, &gtex) {
            log::info!("реимпорт {rel}: контент и конверсия не менялись — пропуск");
            return Ok(());
        }
        self.publish_texture_import(root, rel, path, None)
    }

    pub(crate) fn apply_texture_import_settings(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        draft: &crate::texture_import::TextureSettings,
    ) -> Result<(), String> {
        let path = crate::texture_import::texture_import_target(root, rel)?;
        let asset = crate::texture_import::apply_import_settings(&path, rel, draft)?;
        self.publish_texture_import(root, rel, &path, Some(asset))
    }

    fn publish_texture_import(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
        prepared: Option<graphon_render::textures::TextureAsset>,
    ) -> Result<(), String> {
        let name = format!(
            "{}/{rel}",
            root.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(crate::content_browser::ROOT)
        );
        // Слот по роли (44b): альбедо/emissive живут в цветной библиотеке,
        // normal/MR — в линейной data-библиотеке; текстура может быть в обеих.
        // A graph can serialize an assets-relative name, the legacy assets/... name,
        // or an absolute path. Reload all existing spellings from one decoded source.
        let absolute = path.to_string_lossy().replace('\\', "/");
        let aliases: std::collections::BTreeSet<&str> = [name.as_str(), rel, absolute.as_str()]
            .into_iter()
            .collect();
        let color: Vec<_> = aliases
            .iter()
            .copied()
            .filter(|s| self.textures.graph_asset(s).is_some())
            .collect();
        let data: Vec<_> = aliases
            .iter()
            .copied()
            .filter(|s| self.textures_data.graph_asset(s).is_some())
            .collect();
        if color.is_empty() && data.is_empty() {
            self.refresh_asset_record_in(root, rel);
            log::info!("реимпорт {rel}: текстура не загружена — обновлена запись");
            return Ok(());
        }
        let asset = match prepared {
            Some(asset) => asset,
            None => crate::texture_import::load_material_asset_at(&name, path)
                .map_err(|e| format!("реимпорт {rel}: {e}"))?,
        };
        for (keys, lib) in [(color, &mut self.textures), (data, &mut self.textures_data)] {
            if keys.is_empty() {
                continue;
            }
            let lib = Arc::make_mut(lib);
            for key in keys {
                let mut src = asset.clone();
                src.name = key.into();
                lib.set_graph_asset(src);
            }
        }
        self.invalidate_sg_texture_bindings();
        self.refresh_asset_record_in(root, rel);
        self.touch();
        log::info!("реимпорт {rel}: слои обновлены");
        Ok(())
    }

    /// Реимпорт звука: замена по ключу «<корень>/<путь>», поколение
    /// библиотеки двигается — AL-кэш пересоздаёт буфер.
    pub(crate) fn reimport_sound(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let name = format!(
            "{}/{rel}",
            root.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(crate::content_browser::ROOT)
        );
        // Незагруженный звук реимпортится, только если он ждал появления
        // файла (ensure_audio_buffer пометил ключ missing): иначе контракт
        // «не загружен — обновляется запись» остаётся прежним.
        let was_missing = self.missing_audio_buffers.contains(&name);
        let loaded = self.audio_buffers.id_of(&name).is_some();
        if !loaded && !was_missing {
            self.refresh_asset_record_in(root, rel);
            log::info!("реимпорт {rel}: звук не загружен — обновлена запись");
            return Ok(());
        }
        let asset =
            graphon_audio::buffer::load_audio(path).map_err(|e| format!("реимпорт {rel}: {e}"))?;
        if loaded {
            Arc::make_mut(&mut self.audio_buffers).replace(
                &name,
                asset.samples,
                asset.freq,
                asset.channels,
            );
        } else {
            Arc::make_mut(&mut self.audio_buffers).push(
                name.clone(),
                asset.samples,
                asset.freq,
                asset.channels,
            );
        }
        self.missing_audio_buffers.remove(&name);
        self.refresh_asset_record_in(root, rel);
        self.touch();
        log::info!("реимпорт {rel}: буфер обновлён");
        Ok(())
    }
}

/// Перецепить индексные правки поверхностей (surface_mats/surface_params)
/// инстансов меша на новые индексы по именам поверхностей: реимпорт мог
/// изменить порядок/набор примитивов glTF. Записи без пары по имени
/// удаляются; дубликаты имён (экзотика) — последний выигрывает.
fn remap_surface_edits(
    instances: &mut [WorldObject],
    mesh: MeshId,
    old_names: &[String],
    new_names: &[String],
) {
    if old_names == new_names {
        return;
    }
    let new_idx_of: std::collections::HashMap<&str, u32> = new_names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i as u32))
        .collect();
    for obj in instances.iter_mut() {
        if obj.instance.mesh != mesh {
            continue;
        }
        if obj.instance.surface_mats.is_empty() && obj.instance.surface_params.is_empty() {
            continue;
        }
        obj.instance.surface_mats = std::mem::take(&mut obj.instance.surface_mats)
            .into_iter()
            .filter_map(|(old_idx, v)| {
                let name = old_names.get(old_idx as usize)?;
                Some((*new_idx_of.get(name.as_str())?, v))
            })
            .collect();
        obj.instance.surface_params = std::mem::take(&mut obj.instance.surface_params)
            .into_iter()
            .filter_map(|(old_idx, v)| {
                let name = old_names.get(old_idx as usize)?;
                Some((*new_idx_of.get(name.as_str())?, v))
            })
            .collect();
    }
}

#[cfg(test)]
mod surface_remap_tests {
    use super::*;

    fn object_with(mesh: MeshId, mats: Vec<(u32, &str)>) -> WorldObject {
        WorldObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id: crate::scene::new_scene_id(),
            name: "Секции".into(),
            parent: None,
            tags: Vec::new(),
            layer: 0,
            local: Default::default(),
            instance: MeshInstance {
                lod_override: None,
                mesh,
                transform: Default::default(),
                prev_transform: Default::default(),
                material: Default::default(),
                transparent: false,
                cast_shadows: true,
                sg_params: Default::default(),
                material_params: Default::default(),
                material_asset: 0,
                surface_mats: mats
                    .iter()
                    .map(|(i, name)| {
                        (
                            *i,
                            SurfaceMat {
                                material: graphon_render::snapshot::MaterialSnapshot {
                                    emissive_intensity: name.len() as f32,
                                    ..Default::default()
                                },
                                sg_params: Default::default(),
                                material_asset: 0,
                                material_params: Default::default(),
                                transparent: false,
                            },
                        )
                    })
                    .collect(),
                surface_params: mats
                    .iter()
                    .map(|(i, name)| (*i, BTreeMap::from([("k".into(), name.len() as f32)])))
                    .collect(),
                morph_weights: Vec::new(),
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
            },
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            enabled: true,

            canvas: None,
        }
    }

    /// Реимпорт изменил набор/порядок примитивов: правки поверхностей
    /// (surface_mats/surface_params) едут за именами, бесхозные удаляются,
    /// инстансы чужого меша не трогаются; одинаковые имена — без ремапа.
    #[test]
    fn surface_edits_remapped_by_name() {
        let mine = MeshId(11);
        let mut instances = vec![
            object_with(mine, vec![(0, "Кора"), (1, "Листва")]),
            object_with(MeshId(12), vec![(0, "Чужой")]),
        ];
        // Вставка «Ствол» вперёд: Кора 0→1, Листва 1→2.
        let old = ["Кора".to_string(), "Листва".to_string()];
        let new = [
            "Ствол".to_string(),
            "Кора".to_string(),
            "Листва".to_string(),
        ];
        remap_surface_edits(&mut instances, mine, &old, &new);
        let me = &instances[0];
        // name.len() — байты (UTF-8, кириллица ×2): Кора=8, Листва=12.
        let names: Vec<f32> = me
            .instance
            .surface_mats
            .values()
            .map(|sm| sm.material.emissive_intensity)
            .collect();
        assert_eq!(names, vec![8.0, 12.0], "Кора и Листва на новых местах");
        assert_eq!(
            me.instance.surface_mats.keys().collect::<Vec<_>>(),
            vec![&1, &2],
            "ключи — новые индексы"
        );
        assert_eq!(
            me.instance.surface_params.keys().collect::<Vec<_>>(),
            vec![&1, &2],
            "params переехали вместе"
        );
        assert_eq!(
            instances[1]
                .instance
                .surface_mats
                .keys()
                .collect::<Vec<_>>(),
            vec![&0],
            "чужой меш не тронут"
        );

        // Удалённая поверхность: правка без пары по имени пропадает.
        let old2 = new;
        let new2 = ["Листва".to_string()];
        remap_surface_edits(&mut instances, mine, &old2, &new2);
        assert_eq!(
            instances[0]
                .instance
                .surface_mats
                .keys()
                .collect::<Vec<_>>(),
            vec![&0],
            "осталась только Листва"
        );

        // Идентичные имена — ранний выход, ничего не меняется.
        let before: Vec<f32> = instances[1]
            .instance
            .surface_mats
            .values()
            .map(|sm| sm.material.emissive_intensity)
            .collect();
        remap_surface_edits(
            &mut instances,
            MeshId(12),
            &["Чужой".to_string()],
            &["Чужой".to_string()],
        );
        let after: Vec<f32> = instances[1]
            .instance
            .surface_mats
            .values()
            .map(|sm| sm.material.emissive_intensity)
            .collect();
        assert_eq!(before, after, "идентичные имена — без изменений");
    }
}

#[cfg(test)]
mod lod_tests {
    use super::*;

    #[test]
    fn skinned_lod_preserves_actor_and_animation_across_five_distances() {
        let assets =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes/Hooded");
        let temp = std::env::temp_dir().join(format!("ge_skin_lods_{}", std::process::id()));
        std::fs::create_dir_all(&temp).unwrap();
        let source = temp.join("Hooded.glb");
        // Exercise the runtime-only path without decoding the source's external PNGs.
        let meta = crate::asset_ids::read_meta(&assets.join("Hooded.glb")).unwrap();
        let runtime = format!(".runtimes/{:02x}", meta.uid >> 56);
        std::fs::create_dir_all(temp.join(&runtime)).unwrap();
        std::fs::copy(assets.join("Hooded.glb.meta"), temp.join("Hooded.glb.meta")).unwrap();
        for file in std::fs::read_dir(assets.join(&runtime)).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), temp.join(&runtime).join(file.file_name())).unwrap();
        }
        let registry = AssetRegistry::default();
        let mut scene =
            crate::scene::SceneData::load(assets.join("Hooded.gesp").to_str().unwrap(), &registry)
                .unwrap();
        let saved = scene.to_ges_string(None).unwrap();
        let restored = crate::scene::SceneData::from_ges_str(&saved, &registry).unwrap();
        assert_eq!(restored.objects[0].mesh, scene.objects[0].mesh);
        assert_eq!(restored.objects[0].surfaces, scene.objects[0].surfaces);
        assert_eq!(scene.objects[0].surfaces.len(), 5);
        let actor = &mut scene.objects[0];
        actor.mesh = format!("file:{}#Hooded_SLOD0", source.display());
        actor.surfaces.clear();
        let actor_id = actor.id;
        let mut world = World::from_scene_in(&scene, &registry);
        world.update(1. / 60.);
        world.seek_anim(0.5);
        let mut pose = None;
        let mut limits = [66000, 35000, 15000, 5500, 1500].into_iter();
        for (i, distance) in [3., 10., 23., 56., 124.].into_iter().enumerate() {
            world.set_free_camera(Vec3::new(0., 1., distance), Vec3::Y);
            let frame = world.extract(1., 50., 0.1, 200.);
            let draw = frame
                .instances
                .iter()
                .find(|d| d.object_id == actor_id)
                .unwrap();
            let mesh = frame.meshes.asset(draw.mesh);
            assert!(mesh.name.ends_with(&format!("_SLOD{i}")), "{}", mesh.name);
            assert!(mesh.cpu.indices.len() / 3 <= limits.next().unwrap());
            assert_eq!(mesh.surfaces.len(), 5);
            let skin = mesh.skin.as_ref().unwrap();
            assert_eq!(skin.weights.len(), mesh.cpu.vertices.len());
            assert_eq!(skin.skeleton.num_joints(), 157);
            for clip in ["FieldMotion", "Walk", "Run", "HandGrip"] {
                assert!(skin.clip_index_by_name(clip).is_some(), "{clip}");
            }
            assert_eq!(frame.skin_palette.len(), 157);
            assert!(pose.get_or_insert_with(|| frame.skin_palette.clone()) == &frame.skin_palette);
        }
        world.update(1. / 60.);
        world.seek_anim(2.5);
        assert!(pose.unwrap() != world.extract(1., 50., 0.1, 200.).skin_palette);

        // Play uses its own camera. Both meshes must share one animated palette.
        let inst = &mut world.instances[0].instance;
        inst.surface_mats.insert(
            0,
            crate::world::SurfaceMat {
                material: inst.material,
                sg_params: Default::default(),
                material_asset: 0,
                material_params: Default::default(),
                transparent: false,
            },
        );
        world.start_play();
        let mut last_time = 0.;
        for (z, active) in [(3., 157), (10., 157), (23., 127), (56., 43), (124., 43)] {
            world.play_cam.pos = Vec3::new(0., 1., z);
            world.update(0.09);
            let frame = world.extract(1., 50., 0.1, 200.);
            let draws: Vec<_> = frame
                .instances
                .iter()
                .filter(|d| d.object_id == actor_id)
                .collect();
            assert_eq!(draws.len(), if z == 3. { 5 } else { 10 });
            let palette = graphon_render::anim::SkinPaletteView::new(
                &frame.skin_palette,
                draws[0].skin_base,
                157,
            )
            .unwrap();
            assert_eq!(palette.active_matrices().len(), active, "{z} m");
            assert_eq!(palette.block().len(), frame.skin_palette.len());
            if z > 3. {
                for pair in draws.chunks_exact(2) {
                    assert_ne!(pair[0].mesh, pair[1].mesh);
                    assert_eq!(pair[0].section, pair[1].section);
                    assert_eq!(pair[0].skin_base, pair[1].skin_base);
                    assert_eq!(pair[0].lod_fade, -pair[1].lod_fade);
                    assert!((pair[0].lod_fade - 0.5).abs() < 1e-4);
                }
            }
            let clip = &world.animators[0].controller.layers()[0]
                .controller
                .active_clips()[0];
            assert!(clip.time > last_time);
            last_time = clip.time;
            world.update(0.11);
            let after = world.extract(1., 50., 0.1, 200.);
            assert_eq!(
                after
                    .instances
                    .iter()
                    .filter(|d| d.object_id == actor_id)
                    .count(),
                5
            );
        }
        std::fs::remove_dir_all(temp).unwrap();
    }

    /// Суффикс `_LOD<k>` без учёта регистра; без суффикса или без цифр — None.
    #[test]
    fn lod_suffix_parse() {
        assert_eq!(
            parse_lod_suffix("Anomaly_tree_01_LOD0"),
            Some(("Anomaly_tree_01".into(), 0))
        );
        assert_eq!(parse_lod_suffix("tree_lod12"), Some(("tree".into(), 12)));
        assert_eq!(parse_lod_suffix("дерево_LOD2"), Some(("дерево".into(), 2)));
        assert_eq!(parse_lod_suffix("tree"), None, "без суффикса");
        assert_eq!(parse_lod_suffix("tree_LOD"), None, "нет цифр");
        assert_eq!(parse_lod_suffix("tree_lodX"), None, "не цифры");
        assert_eq!(parse_lod_suffix("_LOD3"), None, "пустой base");
    }

    /// Группировка: суффиксные члены одного base, запрос по base и по члену;
    /// плотная перенумерация дыр, кап уровней.
    #[test]
    fn lod_group_assembly() {
        let names: Vec<String> = [
            "tree",
            "куст",
            "tree_LOD0",
            "tree_LOD1",
            "tree_LOD2",
            "rock_LOD0",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (base, levels) = lod_group_of(&names, "tree").expect("группа по base");
        assert_eq!(base, "tree");
        assert_eq!(
            levels,
            vec![
                (0, "tree_LOD0".to_string()),
                (1, "tree_LOD1".to_string()),
                (2, "tree_LOD2".to_string())
            ]
        );
        // Запрос по суффиксному члену — та же группа.
        let (base2, levels2) = lod_group_of(&names, "tree_LOD1").expect("группа по члену");
        assert_eq!(base2, "tree");
        assert_eq!(levels2, levels);
        // Имя вне групп — None.
        assert_eq!(lod_group_of(&names, "куст"), None);
        // Группа из одного уровня возвращается, но вызывающий (загрузчик)
        // группирует только при >=2 — см. load_file_mesh_full.
        assert_eq!(
            lod_group_of(&names, "rock_LOD0"),
            Some(("rock".into(), vec![(0, "rock_LOD0".to_string())]))
        );
        // Дыры перенумеровываются: 0,2 → 0,1.
        let holed: Vec<String> = ["t_LOD0", "t_LOD2"].iter().map(|s| s.to_string()).collect();
        let (_, holed_levels) = lod_group_of(&holed, "t").expect("группа с дырой");
        assert_eq!(
            holed_levels,
            vec![(0, "t_LOD0".to_string()), (1, "t_LOD2".to_string())]
        );
    }

    /// Пин уровня из ссылки: суффикс учитывается, остальное — None.
    #[test]
    fn lod_pin_from_ref() {
        assert_eq!(lod_pin_of_ref("file:meshes/tree.blend#tree_LOD2"), Some(2));
        assert_eq!(lod_pin_of_ref("file:meshes/tree.blend#tree"), None);
        assert_eq!(lod_pin_of_ref("cube"), None);
    }

    /// Гард sidecar-покраски (П5а): совпадение отпечатков — false; после
    /// правки, создания (без записи в .meta) и удаления sidecar — true.
    #[test]
    fn paint_guard_follows_sidecar() {
        struct T(std::path::PathBuf);
        impl Drop for T {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("ge_paint_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _t = T(dir.clone());

        let source = dir.join("hero.gem");
        std::fs::write(&source, b"gem bytes").unwrap();
        let sidecar = graphon_render::paint::paint_sidecar_path(&source);
        let kind = crate::asset_ids::MetaKind::Mesh;
        let checkpoint = crate::asset_ids::refresh_meta(&source, kind)
            .map(|r| r.record.hash.unwrap())
            .expect("meta заведена");

        // Нет sidecar, .meta ничего не знает — гард не срабатывает.
        assert!(!paint_sidecar_changed(&source));

        // gem-конверсия П5а записала отпечаток sidecar → совпадение.
        let mut set = graphon_render::paint::PaintSet::new();
        set.set_levels("hero", vec![vec![[0.0, 1.0, 0.0, 1.0]; 3]]);
        graphon_render::paint::write_paint_sidecar(&sidecar, &set).unwrap();
        let fp = graphon_render::paint::paint_fingerprint(&source).unwrap();
        assert!(crate::asset_ids::set_runtime_info_with_glb(
            &source,
            checkpoint,
            None,
            7,
            Some(fp)
        ));
        assert!(!paint_sidecar_changed(&source), "отпечатки совпали");

        // Правка sidecar при неподвижном source — гард срабатывает.
        std::fs::write(&sidecar, b"other bytes").unwrap();
        assert!(paint_sidecar_changed(&source), "правка .paint поймана");

        // Удаление sidecar тоже устаревает.
        std::fs::remove_file(&sidecar).unwrap();
        assert!(paint_sidecar_changed(&source), "удаление .paint поймано");
    }
}

/// П5а: sidecar-покраска разошёлся с отпечатком в .meta — появился,
/// поправлен или удалён `.paint`. Верно только для файл-владельца sidecar
/// (source: .blend/.glb/.gem). Реимпорт при таком признаке НЕ пропускается,
/// даже если контент source не изменился.
fn paint_sidecar_changed(path: &std::path::Path) -> bool {
    let fp = graphon_render::paint::paint_fingerprint(path);
    match crate::asset_ids::read_meta(path).and_then(|m| m.runtime_paint) {
        None => fp.is_some(),
        Some(mp) => fp != Some(mp),
    }
}

/// Догрузка спавна: ссылка из браузера попадает в библиотеку, ключ и
/// алиасы резолвятся; не-file-ключи и повторный вызов — no-op.
#[test]
fn ensure_file_mesh_loads_for_spawn() {
    let mut lib = MeshLibrary::procedural();
    let procedural = lib.len();
    // Ключ текстуры (дроп PNG) и процедурный примитив — не меш-ссылки.
    ensure_file_mesh(&mut lib, "assets/textures/tree/tree_leaves.png");
    ensure_file_mesh(&mut lib, "cube");
    assert_eq!(lib.len(), procedural, "не-file-ключи библиотеку не растят");

    // Фикстура-кристалл: после догрузки и ссылка, и base резолвятся.
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf();
    let key = format!(
        "file:{}#Crystal",
        repo.join("assets/meshes/crystal.gltf").display()
    );
    ensure_file_mesh(&mut lib, &key);
    let id = lib.id_of(&key).expect("ключ ссылки после догрузки");
    assert_eq!(lib.id_of(&key), Some(id), "повторный вызов — тот же id");
    assert!(lib.asset(id).cpu.indices.len() > 0, "геометрия на месте");
}

/// sync_paint_sidecar (П5c): полный цветовой уровень уходит в `.paint`
/// рядом с source (ключ .gem — из header'а); процедурный меш, чужой id и
/// отсутствующий source — тихий no-op/ошибка без паник.
#[test]
fn sync_paint_sidecar_writes_full_level() {
    use graphon_render::mesh::{CpuMesh, VERTEX_COLOR_WHITE};

    let dir = std::env::temp_dir().join(format!("ge_paint_sync_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gem_path = dir.join("плита.gem");
    let n = 4usize;
    let cpu = CpuMesh {
        vertices: (0..n)
            .map(|i| {
                let mut v = [0.0f32; 16];
                v[..11]
                    .copy_from_slice(&[i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
                v[12..16].copy_from_slice(&VERTEX_COLOR_WHITE);
                v
            })
            .collect(),
        indices: vec![0, 1, 2, 0, 2, 3],
    };
    graphon_render::gem::write_mesh(&gem_path, "плитка_проезжей", &cpu, &[], None, None).unwrap();
    let sidecar = graphon_render::paint::paint_sidecar_path(&gem_path);

    // Мир с одним .gem-ассетом (ссылка без #имя — ключ берётся из header'а).
    let mut world = crate::world::World::new();
    let mut meshes = MeshLibrary::procedural();
    let id = meshes.push(
        format!("file:{}", gem_path.display()),
        crate::gem_convert::load_gem_full(&gem_path).unwrap().cpu,
    );
    world.meshes = Arc::new(meshes);

    // 1) Процедурный меш — no-op, sidecar не появляется.
    let procedural = world.meshes.id_of("cube").unwrap();
    assert!(world.sync_paint_sidecar(procedural).is_ok());
    assert!(!sidecar.exists(), "процедурный — без sidecar");

    // 2) Файл-меш: покраска вершины 1 — sidecar с ПОЛНЫМ уровнем (белый
    // фон + одна красная).
    let red = [1.0f32, 0.0, 0.0, 1.0];
    Arc::make_mut(&mut world.meshes).paint_colors(id, &[(1, red)]);
    world.sync_paint_sidecar(id).expect("синк пишет");
    let colors = graphon_render::paint::read_paint_sidecar(&gem_path)
        .and_then(|s| s.levels_of("плитка_проезжей").map(|l| l[0].clone()))
        .expect("уровень записан");
    assert_eq!(
        colors,
        vec![
            VERTEX_COLOR_WHITE,
            red,
            VERTEX_COLOR_WHITE,
            VERTEX_COLOR_WHITE
        ],
        "полная история уровня, не дифф"
    );

    // 3) Undo (белый возвращён) + синк — sidecar за состоянием библиотеки:
    // покраска не воскресает после рестарта.
    Arc::make_mut(&mut world.meshes).paint_colors(id, &[(1, VERTEX_COLOR_WHITE)]);
    world.sync_paint_sidecar(id).unwrap();
    let colors2 = graphon_render::paint::read_paint_sidecar(&gem_path)
        .and_then(|s| s.levels_of("плитка_проезжей").map(|l| l[0].clone()))
        .unwrap();
    assert!(colors2.iter().all(|c| *c == VERTEX_COLOR_WHITE));

    // 4) Уровень 1 sidecar (другая история) пережил перезаписи.
    let mut prior = graphon_render::paint::PaintSet::new();
    prior
        .set_level("плитка_проезжей", 0, vec![VERTEX_COLOR_WHITE; 2])
        .then(|| prior.set_level("плитка_проезжей", 1, vec![[0.0, 1.0, 0.0, 1.0]; 2]))
        .expect("уровни пишутся подряд");
    graphon_render::paint::write_paint_sidecar(&sidecar, &prior).unwrap();
    Arc::make_mut(&mut world.meshes).paint_colors(id, &[(1, red)]);
    world.sync_paint_sidecar(id).unwrap();
    let set3 = graphon_render::paint::read_paint_sidecar(&gem_path).unwrap();
    let levels3 = set3.levels_of("плитка_проезжей").unwrap();
    assert_eq!(levels3.len(), 2, "чужой уровень сохранён");
    assert_eq!(levels3[0][1], red, "уровень 0 — снова за библиотекой");

    // 5) Отсутствующий source — Err без паники (sidecar не появляется).
    let absent = dir.join("нет.gem");
    let mut lib2 = MeshLibrary::procedural();
    let id2 = lib2.push(format!("file:{}", absent.display()), cpu.clone());
    let mut world2 = crate::world::World::new();
    world2.meshes = Arc::new(lib2);
    assert!(world2.sync_paint_sidecar(id2).is_err(), "нет source");
    assert!(!graphon_render::paint::paint_sidecar_path(&absent).exists());

    std::fs::remove_dir_all(&dir).ok();
}

/// sync_paint_sidecar (П5d): уровни ассета расходятся по sidecar верно —
/// нативный `.gem` держит все LOD в ОДНОЙ записи (levels под именем
/// header'а), glTF-группа пишет каждое имя уровня (`MeshLod::name`) своей
/// записью.
#[test]
fn sync_paint_sidecar_writes_lod_levels() {
    use graphon_render::mesh::{CpuMesh, MeshLod, MeshSurface, VERTEX_COLOR_WHITE};

    fn white_cpu(n: usize) -> CpuMesh {
        CpuMesh {
            vertices: (0..n)
                .map(|i| {
                    let mut v = [0.0f32; 16];
                    v[..11].copy_from_slice(&[
                        i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                    ]);
                    v[12..16].copy_from_slice(&VERTEX_COLOR_WHITE);
                    v
                })
                .collect(),
            indices: vec![0, 1, 2],
        }
    }

    // ── 1) Нативный .gem: один ключ, уровни 0 и 1 в записи header'а ──
    let dir = std::env::temp_dir().join(format!("ge_paint_sync_lod_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gem_path = dir.join("мост.gem");
    let base = white_cpu(4);
    let lod1 = white_cpu(3);
    let lod_src = graphon_render::gem::GemLodSource {
        cpu: &lod1,
        surfaces: &[],
    };
    graphon_render::gem::write_mesh_full(
        &gem_path,
        "Мост",
        &base,
        &[],
        &[lod_src],
        None,
        None,
        &[],
    )
    .unwrap();
    let mut world = crate::world::World::new();
    let full = crate::gem_convert::load_gem_full(&gem_path).unwrap();
    assert_eq!(
        full.lods[0].name, "Мост",
        "уровни нативного .gem — имя header'а"
    );
    let id = std::sync::Arc::make_mut(&mut world.meshes)
        .push_full(format!("file:{}", gem_path.display()), full);
    // Кисть красит уровень 1 (П5d: paint_levels).
    let red = [1.0f32, 0.0, 0.0, 1.0];
    let mut levels = std::collections::BTreeMap::new();
    let lvl1: Vec<(u32, [f32; 4])> = vec![(0, red)];
    levels.insert(1_usize, lvl1.as_slice());
    assert!(std::sync::Arc::make_mut(&mut world.meshes).paint_levels(id, &levels));
    world.sync_paint_sidecar(id).unwrap();

    let set = graphon_render::paint::read_paint_sidecar(&gem_path).unwrap();
    let entry = set.levels_of("Мост").expect("запись header'а");
    assert_eq!(entry.len(), 2, "уровни 0 и 1 в одной записи");
    assert!(
        entry[0].iter().all(|c| *c == VERTEX_COLOR_WHITE),
        "level 0 не тронут кистью"
    );
    assert_eq!(entry[1][0], red, "покраска LOD1 в записи header'а");

    // ── 2) glTF-группа: ключи — имена членов, каждый уровень своя запись ──
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf();
    let crystal = repo.join("assets/meshes/crystal.gltf");
    if crystal.is_file() {
        let mut world2 = crate::world::World::new();
        let loded = graphon_render::mesh::LoadedMesh {
            cpu: base.clone(),
            skin: None,
            morphs: None,
            bvh: None,
            surfaces: vec![MeshSurface {
                name: "а".into(),
                first_index: 0,
                index_count: 3,
            }],
            lods: vec![MeshLod {
                name: "Crystal_LOD1".into(),
                cpu: lod1.clone(),
                surfaces: Vec::new(),
            }],
            cols: Vec::new(),
        };
        let id2 = std::sync::Arc::make_mut(&mut world2.meshes)
            .push_full(format!("file:{}#Crystal", crystal.display()), loded);
        world2.sync_paint_sidecar(id2).unwrap();
        let sidecar2 = graphon_render::paint::paint_sidecar_path(&crystal);
        let set2 = graphon_render::paint::read_paint_sidecar(&crystal).unwrap();
        let base_colors = set2.levels_of("Crystal").expect("запись LOD0 группы");
        assert_eq!(base_colors.len(), 1, "LOD0 — одна запись с уровнем 0");
        assert!(
            base_colors[0].iter().all(|c| *c == VERTEX_COLOR_WHITE),
            "не тронут — белый фон"
        );
        let lod_colors = set2.levels_of("Crystal_LOD1").expect("запись LOD1 группа");
        assert_eq!(lod_colors.len(), 1);
        assert_eq!(lod_colors[0].len(), 3, "полная история уровня LOD1");
        std::fs::remove_file(&sidecar2).ok();
    }

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn watcher_reimport_succeeds_for_unindexed_ui_style_documents() {
    let dir = std::env::temp_dir().join(format!("graphon_unindexed_style_{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let rel = "inactive.gstyle";
    std::fs::write(dir.join(rel), b"").unwrap();
    let mut world =
        World::from_scene_in(&crate::scene::SceneData::empty(), &AssetRegistry::default());
    let revision = world.asset_db.revision;
    assert!(crate::asset_ids::meta_kind_of(rel).is_none());
    let result = world.reimport_asset_from_watcher(&dir, rel);
    std::fs::remove_file(dir.join(rel)).unwrap();
    std::fs::remove_dir(&dir).unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(world.asset_db.revision, revision);
    assert!(world.asset_db.entry_of_rel(rel).is_none());
}
