//! Индекс ссылок ассетов (этап 15f) — аналог «Show Assets Using This One»
//! Unigine: скан всех `.ges`/`.gesp` дерева assets/, разбор готовым
//! парсером сцен ([`crate::scene::SceneData::from_ges_str`]), два
//! направления: `users_of` — в каких файлах используется ассет,
//! `uses_of` — какие ассеты использует файл. Индекс rebuildable, как
//! реестр: пересобирается лениво после пометки refs_dirty (импорт,
//! вотчер).

use std::collections::HashMap;
use std::path::Path;

use crate::asset_ids::{asset_scan_metadata, AssetRegistry};
use crate::project::ProjectSettings;
use crate::scene::{GesRef, SceneData};

/// «Пользователь» ассетов, живущий вне дерева scenes: сам файл проекта.
/// Таблица surfaces (footsteps) ссылается на звуки без сцены-посредника —
/// без этой записи «Используется в» теряет такие ссылки.
pub const PROJECT_USER: &str = "project.gproj";

/// rel-пути в индексах — с «/», относительно корня ассетов (как всюду).
#[derive(Default, Clone, Debug)]
pub struct RefsIndex {
    /// A replacement may have the same edge counts but different targets.
    build_id: u64,
    /// Reachable entries in this set need full geometry/fingerprint validation at build time.
    pub(crate) baked_fog_scenes: std::collections::BTreeSet<String>,
    /// Source image needed by a reachable scene, distinct from cooked material texture dependencies.
    pub(crate) raw_mask_sources: HashMap<String, HashMap<String, bool>>,
    /// Diagnostics belong to their author; an unrelated broken asset must not pollute a Player build.
    pub(crate) diagnostics: HashMap<String, Vec<String>>,
    pub(crate) component_errors: HashMap<String, Vec<String>>,
    /// Ассет → сцены/префабы, которые его используют.
    pub users_of: HashMap<String, Vec<String>>,
    /// Сцена/префаб → используемые ассеты.
    pub uses_of: HashMap<String, Vec<String>>,
}

fn next_build_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

mod component_assets;

impl RefsIndex {
    pub(crate) fn build_id(&self) -> u64 {
        self.build_id
    }
    /// Сборка индекса по дереву корня. Нечитаемые файлы пропускаются с
    /// предупреждением (индекс — диагностика, не критический путь).
    pub fn build(root: &Path) -> Self {
        Self::build_using_registry(root, &AssetRegistry::scan_read_only(root))
    }

    pub(crate) fn build_using_registry(root: &Path, registry: &AssetRegistry) -> Self {
        let mut index = Self {
            build_id: next_build_id(),
            ..Default::default()
        };
        let mut files = Vec::new();
        walk_scenes(root, "", &mut files);
        // Материалы-ассеты (43): shader/texture ссылки.
        let mut mats = Vec::new();
        walk_material_assets(root, "", &mut mats);
        // Материалы декалей (50b): albedo/normal/mr ссылки.
        let mut decal_mats = Vec::new();
        walk_decal_materials(root, "", &mut decal_mats);
        // .gmat: ссылки на шейдер и текстуру.
        for rel in mats {
            let path = root.join(&rel);
            let Ok(text) = std::fs::read_to_string(&path) else {
                log::warn!("индекс ссылок: {rel} не читается");
                continue;
            };
            let Ok(mat) = crate::graphon_material::GraphonMaterial::from_gmat_str(&text) else {
                log::warn!("индекс ссылок: {rel} не разбирается как .gmat");
                continue;
            };
            let mut uses: Vec<String> = Vec::new();
            let mut warnings = Vec::new();
            for asset in [&mat.shader, &mat.texture, &mat.texture_normal, &mat.texture_mr,
                &mat.texture_emissive, &mat.texture_height].into_iter().flatten() {
                uses.extend(resolved_edge(registry, asset, &mut warnings));
            }
            // Texture overrides входят в runtime-замыкание так же, как слоты.
            for value in mat.sg_params.values() {
                if let graphon_render::shader_graph::SgParamValue::Texture(t) = value {
                    if let Some(asset) = asset_rel_from_key(&t.path) {
                        uses.push(asset);
                    }
                }
            }
            // Многопроходный материал: pass-шейдеры, их текстурные параметры
            // и чтение целей других .gmat — тоже зависимости ассета.
            for pass in &mat.passes {
                if let Some(g) = &pass.shader {
                    if let Some(asset) = resolved_edge(registry, g, &mut warnings) {
                        uses.push(asset);
                    }
                }
                for value in pass.params.values() {
                    if let graphon_render::shader_graph::SgParamValue::Texture(t) = value {
                        if let Some(asset) = asset_rel_from_key(&t.path) {
                            uses.push(asset);
                        }
                    }
                }
                for read in &pass.reads {
                    if let Some(m) = &read.material {
                        if let Some(asset) = resolved_edge(registry, m, &mut warnings) {
                            uses.push(asset);
                        }
                    }
                }
            }
            index.record_warnings(&rel, warnings);
            uses.sort();
            uses.dedup();
            uses.retain(|a| a != &rel);
            index.uses_of.insert(rel.clone(), uses.clone());
            for asset in uses {
                let users = index.users_of.entry(asset).or_default();
                if !users.contains(&rel) {
                    users.push(rel.clone());
                }
            }
        }
        // .gdm (50b): ссылки на текстуры альбедо/normal/MR.
        for rel in decal_mats {
            let path = root.join(&rel);
            let Ok(text) = std::fs::read_to_string(&path) else {
                log::warn!("индекс ссылок: {rel} не читается");
                continue;
            };
            let Ok(mat) = crate::graphon_material::DecalMaterial::from_gdm_str(&text) else {
                log::warn!("индекс ссылок: {rel} не разбирается как .gdm");
                continue;
            };
            let mut uses: Vec<String> = Vec::new();
            let mut warnings = Vec::new();
            for asset in [&mat.albedo, &mat.normal, &mat.mr, &mat.shader].into_iter().flatten() {
                uses.extend(resolved_edge(registry, asset, &mut warnings));
            }
            index.record_warnings(&rel, warnings);
            for value in mat.sg_params.values() {
                if let graphon_render::shader_graph::SgParamValue::Texture(t) = value {
                    if let Some(asset) = asset_rel_from_key(&t.path) {
                        uses.push(asset);
                    }
                }
            }
            uses.sort();
            uses.dedup();
            uses.retain(|a| a != &rel);
            index.uses_of.insert(rel.clone(), uses.clone());
            for asset in uses {
                let users = index.users_of.entry(asset).or_default();
                if !users.contains(&rel) {
                    users.push(rel.clone());
                }
            }
        }
        // Шейдер-графы (Б2): текстурные ноды/значения параметров и
        // .gsf-функции — сбор сырых asset-строк из YAML (схема нод может
        // расти, строковая эвристика устойчивее разбора по типам).
        let mut graphs = Vec::new();
        walk_shader_graphs(root, "", &mut graphs);
        for rel in graphs {
            let path = root.join(&rel);
            let Ok(text) = std::fs::read_to_string(&path) else {
                log::warn!("индекс ссылок: {rel} не читается");
                continue;
            };
            let uses: Vec<String> = asset_strings_from_yaml(&text)
                .iter()
                .filter_map(|s| asset_rel_from_key(s))
                .collect();
            register_uses(&mut index, &rel, uses);
        }
        // Поведения (.geb, Б2): звуки PlaySound/PlaySoundLoop и будущие
        // ссылки нод (LoadScene и пр.) — тот же сбор по YAML.
        let mut behaviors = Vec::new();
        walk_behavior_graphs(root, "", &mut behaviors);
        let component_types = component_assets::index_component_assets(root, registry, &behaviors, &mut index);
        for rel in behaviors.into_iter().filter(|p| p.to_ascii_lowercase().ends_with(".geb")) {
            let path = root.join(&rel);
            let Ok(text) = std::fs::read_to_string(&path) else {
                log::warn!("индекс ссылок: {rel} не читается");
                continue;
            };
            let uses: Vec<String> = asset_strings_from_yaml(&text)
                .iter()
                .filter_map(|s| asset_rel_from_key(s))
                .collect();
            register_uses(&mut index, &rel, uses);
        }
        // Canvas documents and nested item templates can both reference .guit and images.
        let mut item_templates = Vec::new();
        walk_item_templates(root, "", &mut item_templates);
        for rel in item_templates {
            let Ok(source) = std::fs::read_to_string(root.join(&rel)) else {
                continue;
            };
            let uses: Vec<String> = asset_strings_from_yaml(&source)
                .iter()
                .filter_map(|path| asset_rel_from_key(path))
                .collect();
            register_uses(&mut index, &rel, uses);
        }
        // Последовательности (.geseq): звуки событий — типизированный
        // разбор модели, а не строковая эвристика: формат известен.
        let mut sequences = Vec::new();
        walk_sequences(root, "", &mut sequences);
        for rel in sequences {
            let path = root.join(&rel);
            let Ok(text) = std::fs::read_to_string(&path) else {
                log::warn!("индекс ссылок: {rel} не читается");
                continue;
            };
            let Ok(seq) = crate::sequence::SequenceAsset::from_geseq_str(&text) else {
                log::warn!("индекс ссылок: {rel} не разбирается как .geseq");
                continue;
            };
            let mut uses: Vec<String> = Vec::new();
            // Звуки событий ВСЕХ тейков (Э9): сборка тянет файл целиком,
            // поэтому звуки неактивного тейка тоже в замыкании.
            for take in 0..seq.take_count() {
                for track in seq.take_tracks(take) {
                    if let crate::sequence::SeqTrack::Event { events } = track {
                        for ev in events {
                            if let Some(sound) = &ev.sound {
                                if let Some(asset) = asset_rel_from_key(&sound.buffer) {
                                    uses.push(asset);
                                }
                            }
                        }
                    }
                }
            }
            register_uses(&mut index, &rel, uses);
        }
        // A template can be patched differently by many instances. Cache only the
        // immutable input; never share the mutable result of an instance's patches.
        let mut templates = HashMap::new();
        for rel in files {
            let path = root.join(&rel);
            let Ok(text) = std::fs::read_to_string(&path) else {
                index.record_warnings(&rel, vec!["файл сцены не читается".into()]);
                continue;
            };
            let (scene, gei) = match crate::scene::gei::index_document_kind(&text, registry, rel.ends_with(".gesp")) {
                Ok(scene) => scene,
                Err(e) => {
                    log::warn!("индекс ссылок: {rel} не разбирается как сцена: {e}");
                    index.record_warnings(&rel, vec![e]);
                    continue;
                }
            };
            let mut uses: Vec<String> = gei.into_iter().map(|r| r.path).collect();
            if scene.fog_volumes.iter().any(|v| {
                v.medium.bake.baked_uid != 0
                    || (scene.fog.local_enabled
                        && v.medium.mode == crate::scene::FogMediumMode::BakedVolume)
            }) {
                index.baked_fog_scenes.insert(rel.clone());
            }
            for node in &scene.fog_volumes {
                let uid = node.medium.bake.baked_uid;
                if uid != 0 {
                    if let Some(rel) = registry.path_of(uid) {
                        uses.push(rel.to_owned());
                    }
                }
            }
            let mut warnings = scene.warnings.clone();
            let mut component_errors = Vec::new();
            uses.extend(node_dependencies(&scene, &component_types, registry, &mut warnings, &mut component_errors));
            // A variant links to its base even when it overrides nothing. Preserve the
            // direct authoring edge and inspect the effective model for newly introduced assets.
            if rel.ends_with(".gesp") {
                match crate::world::prefab_graph::variant_base(text.as_bytes()) {
                    Ok(base) => {
                        let linked = base.is_some() || !scene.instances.is_empty();
                        if let Some(base) = &base {
                            uses.extend(resolved_edge(registry, base, &mut warnings));
                        }
                        if linked {
                            let source = GesRef { uid: 0, path: rel.clone() };
                            match crate::world::prefab_graph::index_at(registry, root, &source) {
                                Ok(resolved) => {
                                    uses.extend(node_dependencies(&resolved.template, &component_types, registry, &mut warnings, &mut component_errors));
                                    warnings.extend(resolved.template.warnings);
                                }
                                Err(e) => warnings.push(format!("{rel}: {e}")),
                            }
                        }
                    }
                    Err(e) => warnings.push(format!("{rel}: {e}")),
                }
            }
            // Небо (Б2): HDRI и sky-граф — без них сцена в билде теряет небо.
            for key in scene.sky_env_rel.iter().chain(scene.sky_graph_rel.iter()) {
                if let Some(asset) = asset_rel_from_key(key) {
                    uses.push(asset);
                }
            }
            // Постановочные последовательности (.geseq, Э9): сцена может
            // ссылаться на несколько файлов сразу — каждый в uses_of, дальше
            // сборка идёт по uses_of самих .geseq (звуки всех тейков).
            for r in &scene.sequences {
                if let Some(asset) = asset_rel_from_key(&r.path) {
                    uses.push(asset);
                }
            }
            // Объёмы световых проб APV (этап 2, мультивольюмы): .gepv —
            // ассет сцены; Б2 тянет его в замыкание (без запечённого GI
            // сцена в билде теряет пробный свет). Легаси-поля этапа 1
            // мигрируют в список при парсинге — индекс их видит и там.
            for key in scene.probe_volumes.iter().filter_map(|v| v.rel.as_deref()) {
                if let Some(asset) = asset_rel_from_key(key) {
                    uses.push(asset);
                }
            }
            // Запечённые кубмапы reflection-проб (этап В): .gecube — ассет
            // сцены; без него в билде запечённые пробы теряют отражения.
            for key in scene
                .reflection_probes
                .iter()
                .filter_map(|v| v.baked_rel.as_deref())
            {
                if let Some(asset) = asset_rel_from_key(key) {
                    uses.push(asset);
                }
            }
            // Пост-цепочка и стек compute-графов (SG15): тоже ссылки на .gsg.
            for key in scene.post_graphs.iter().chain(scene.compute_graphs.iter()) {
                if let Some(asset) = asset_rel_from_key(key) {
                    uses.push(asset);
                }
            }
            for asset in scene.advanced_post.lut_asset.iter().chain(
                scene
                    .post_volumes
                    .iter()
                    .filter_map(|v| v.profile.resources.lut_asset.as_ref()?.asset()),
            ) {
                let reg = registry;
                let rel = asset.path.strip_prefix("assets/").unwrap_or(&asset.path);
                let path = if asset.uid == 0 {
                    Some(rel)
                } else {
                    reg.path_of(asset.uid)
                        .or_else(|| reg.uid_of(rel).is_none().then_some(rel))
                };
                uses.extend(path.and_then(|p| crate::scene::cube_dependency(root, p)));
            }
            for entry in scene.cameras.iter().flat_map(|c| &c.post_stack).chain(
                scene
                    .post_volumes
                    .iter()
                    .flat_map(|v| &v.profile.resources.post_stack),
            ) {
                let graph = &entry.graph;
                let path = if graph.uid == 0 {
                    Some(graph.path.as_str())
                } else {
                    registry.path_of(graph.uid).or_else(|| {
                        let rel = graph.path.strip_prefix("assets/").unwrap_or(&graph.path);
                        registry.uid_of(rel).is_none().then_some(rel)
                    })
                };
                uses.extend(path.and_then(asset_rel_from_key));
                for value in entry.params.values() {
                    if let graphon_render::shader_graph::SgParamValue::Texture(t) = value {
                        uses.extend(asset_rel_from_key(&t.path));
                    }
                }
            }
            // UI documents and typed ViewModel schemas are runtime build
            // dependencies even when their paths have no registered UID.
            for path in &scene.ui_doc {
                if let Some(asset) = asset_rel_from_key(path) {
                    uses.push(asset);
                }
            }
            if scene.ui_doc.is_some()
                || scene.objects.iter().any(|o| o.canvas.is_some())
                || scene.groups.iter().any(|o| o.canvas.is_some())
                || scene.cameras.iter().any(|o| o.canvas.is_some())
            {
                let dictionary = format!("ui/loc/{}.yaml", scene.ui_lang);
                if root.join(&dictionary).is_file() {
                    uses.push(dictionary);
                }
            }
            for inst in &scene.instances {
                let Some(source) = resolved_edge(registry, &inst.source, &mut warnings) else {
                    warnings.push(format!("префаб экземпляра {} не задан (uid {})", inst.id, inst.source.uid));
                    continue;
                };
                uses.push(source.clone());
                if inst.patches.is_empty() {
                    continue;
                }
                let cached = templates.entry(source.clone()).or_insert_with(|| -> Result<_, String> {
                    let asset = GesRef { uid: 0, path: source.clone() };
                    let template = crate::world::prefab_graph::index_at(registry, root, &asset)?.template;
                    let baseline: std::collections::HashSet<_> = node_dependencies(&template, &component_types, registry, &mut Vec::new(), &mut Vec::new()).into_iter().collect();
                    Ok((template, baseline))
                });
                match cached {
                    Ok((template, baseline)) => {
                        let mut effective = template.clone();
                        let warning_count = effective.warnings.len();
                        match crate::world::prefab_graph::apply_checked_patches(&mut effective,&inst.patches,registry) {
                            Ok(()) => {
                                // Base dependencies remain on the template edge. Record
                                // only additional edges introduced by this particular instance.
                                uses.extend(node_dependencies(&effective, &component_types, registry, &mut warnings, &mut component_errors)
                                    .into_iter().filter(|asset| !baseline.contains(asset)));
                                warnings.extend(effective.warnings.drain(warning_count..));
                            }
                            Err(e) => warnings.push(format!("{source}, экземпляр {}: {e}", inst.id)),
                        }
                    }
                    Err(e) => warnings.push(format!("экземпляр {}: {e}", inst.id)),
                }
            }
            index.record_component_errors(&rel, component_errors);
            index.record_warnings(&rel, warnings);
            let cooked_dependencies: std::collections::HashSet<_> = uses.iter().cloned().collect();
            for asset in scene
                .cloud_thickness_map
                .iter()
                .chain(scene.advanced_post.dirt_mask.iter())
                .chain(
                    scene
                        .post_volumes
                        .iter()
                        .filter_map(|v| v.profile.resources.dirt_mask.as_ref()?.asset()),
                )
            {
                let reg = registry;
                let fallback = crate::scene::dirt_rel(&asset.path);
                let path = if asset.uid == 0 {
                    fallback.as_deref()
                } else {
                    reg.path_of(asset.uid)
                        .or_else(|| fallback.as_deref().filter(|p| !root.join(p).exists()))
                };
                if let Some(mask) = path.and_then(|p| crate::scene::dirt_dependency(root, p)) {
                    index
                        .raw_mask_sources
                        .entry(rel.clone())
                        .or_default()
                        .insert(mask.clone(), cooked_dependencies.contains(&mask));
                    uses.push(mask);
                }
            }
            uses.sort();
            uses.dedup();
            uses.retain(|a| a != &rel);
            index.uses_of.insert(rel.clone(), uses.clone());
            for asset in uses {
                let users = index.users_of.entry(asset).or_default();
                if !users.contains(&rel) {
                    users.push(rel.clone());
                }
            }
        }
        index
    }

    /// Build the diagnostic index with typed project dependencies.
    pub fn build_with_project(root: &Path, project: &ProjectSettings) -> Self {
        // Dependency preflight must not backfill metadata before confirmation.
        let registry = AssetRegistry::scan_read_only(root);
        let mut index = Self::build_using_registry(root, &registry);
        index.add_project_usage(project, &registry);
        index
    }

    /// Include project scenes, water material, surface sounds, input map and custom cursor.
    /// UID references resolve first; path-only resources use their authored rel.
    pub fn add_project_usage(&mut self, project: &ProjectSettings, registry: &AssetRegistry) {
        let mut uses: Vec<String> = Vec::new();
        let uid_references = project
            .start_scene
            .iter()
            .chain(&project.scenes)
            .chain(&project.water_material)
            .cloned()
            .chain(project.surface_audio_refs());
        for r in uid_references {
            // uid в приоритете, путь — фолбэк (семантика загрузчика).
            let Some(path) = crate::project::resolve_scene_path(&r, registry) else {
                continue;
            };
            let Some(rel) = asset_rel_from_key(&path) else {
                continue;
            };
            uses.push(rel);
        }
        // Input map and custom cursor are path-only runtime dependencies.
        for path in project
            .input_map
            .iter()
            .chain(std::iter::once(&project.cursor))
        {
            if let Some(rel) = asset_rel_from_key(path) {
                uses.push(rel);
            }
        }
        if uses.is_empty() {
            return;
        }
        self.build_id = next_build_id();
        let entry = self.uses_of.entry(PROJECT_USER.to_string()).or_default();
        entry.extend(uses);
        entry.sort();
        entry.dedup();
        let assets = entry.clone();
        for asset in assets {
            let users = self.users_of.entry(asset).or_default();
            if !users.iter().any(|u| u == PROJECT_USER) {
                users.push(PROJECT_USER.to_string());
            }
        }
    }

    fn record_component_errors(&mut self, owner: &str, mut errors: Vec<String>) {
        if errors.is_empty(){return;}
        errors.sort();errors.dedup();
        self.record_warnings(owner,errors.clone());
        self.component_errors.insert(owner.to_owned(),errors);
    }

    fn record_warnings(&mut self, owner: &str, warnings: Vec<String>) {
        if !warnings.is_empty() {
            let entries = self.diagnostics.entry(owner.to_owned()).or_default();
            entries.extend(warnings);
            entries.sort();
            entries.dedup();
        }
    }

    /// Кто использует ассет (пусто — никто или ассет не в индексе).
    pub fn users_of(&self, rel: &str) -> &[String] {
        self.users_of.get(rel).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Что использует сцена/префаб.
    pub fn uses_of(&self, rel: &str) -> &[String] {
        self.uses_of.get(rel).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// UID-backed references use the same path fallback and mesh suffix as scene loading.
fn resolved_edge(registry: &AssetRegistry, asset: &GesRef, warnings: &mut Vec<String>) -> Option<String> {
    asset_rel_from_key(&crate::scene::resolve_ref_into(registry, asset, warnings))
}

/// Index the effective node model, not arbitrary strings inside YAML patches.
/// Both ordinary authoring and patched instances go through this exact visitor.
fn node_dependencies(scene: &SceneData, component_types: &component_assets::ComponentTypes, registry: &AssetRegistry, warnings: &mut Vec<String>, errors: &mut Vec<String>) -> Vec<String> {
    let mut uses: Vec<_> = [
        scene.file_mesh_refs(), scene.texture_refs(), scene.shader_refs(),
        scene.material_refs(), scene.data_texture_refs(), scene.behavior_graph_refs(),
        scene.curve_refs(), scene.audio_buffer_refs(),
    ].into_iter().flatten().filter_map(asset_rel_from_key).collect();
    for d in &scene.decals {
        if let Some(r) = &d.material {
            uses.extend(resolved_edge(registry, r, warnings));
        }
    }
    for o in scene.objects.iter().chain(scene.scatter_fields.iter().map(|f| &f.owner)) {
        for r in [&o.animation_nla, &o.animation_machine, &o.skeleton].into_iter().flatten() {
            uses.extend(resolved_edge(registry, r, warnings));
        }
        let scatter_types = || o.scatter.iter().flat_map(|h| &h.types);
        uses.extend(scatter_types().filter_map(|t| t.noise_texture.as_deref()).filter_map(asset_rel_from_key));
        let materials = std::iter::once(&o.material)
            .chain(o.surfaces.iter().map(|s| &s.material))
            .chain(scatter_types().flat_map(|t| &t.variants).filter_map(|v| v.material.as_ref()));
        for value in materials.flat_map(|m| m.sg_params.values()) {
            if let graphon_render::shader_graph::SgParamValue::Texture(t) = value {
                uses.extend(asset_rel_from_key(&t.path));
            }
        }
        for name in o.gameplay.keys() {
            uses.extend(component_types.lookup(name, o.component_metadata.linked_schema(name), registry, errors));
        }
        for (name, profile) in o.component_metadata.profile_refs() {
            uses.extend(component_types.profile(name,o.component_metadata.linked_schema(name),registry,profile,errors));
        }
        for value in o.gameplay.values().flat_map(|fields| fields.values()) {
            value.visit_references(&mut |reference| {
                if let crate::scene::GameplayValue::Asset(asset) = reference {
                    uses.extend(resolved_edge(registry, asset, warnings));
                }
            });
        }
    }
    for c in scene.deformables.values() {
        for r in c.asset.iter().chain(&c.material_asset).chain(c.colliders.iter().map(|c| &c.sdf)) {
            uses.extend(resolved_edge(registry, r, warnings));
        }
    }
    for canvas in scene
        .objects
        .iter()
        .filter_map(|node| node.canvas.as_ref())
        .chain(scene.groups.iter().filter_map(|node| node.canvas.as_ref()))
        .chain(scene.cameras.iter().filter_map(|node| node.canvas.as_ref()))
    {
        for path in [&canvas.doc, &canvas.view_model] {
            if let Some(asset) = asset_rel_from_key(path) {
                uses.push(asset);
            }
        }
        for mount in &canvas.item_templates {
            if let Some(asset) = asset_rel_from_key(&mount.template) {
                uses.push(asset);
            }
        }
    }
    uses
}

/// Ключ библиотеки/ссылка → rel ассета: «file:meshes/x.glb#Имя» →
/// «meshes/x.glb», «assets/textures/t.png» → «textures/t.png».
/// Процедурные ключи и мусор — None.
fn asset_rel_from_key(key: &str) -> Option<String> {
    // Префикс file: может быть задвоен (ссылка «file:…» в path .ges) —
    // срезаем все повторы.
    let mut rest = key;
    while let Some(r) = rest.strip_prefix("file:") {
        rest = r;
    }
    let rel = rest.split('#').next().unwrap_or(rest);
    let rel = rel.strip_prefix("assets/").unwrap_or(rel);
    if rel.is_empty() || rel.starts_with("procedural:") {
        return None;
    }
    Some(rel.replace('\\', "/"))
}

/// Обход дерева: только .ges/.gesp (служебные папки — по точке в начале
/// имени, как в браузере).
fn walk_scenes(root: &Path, rel: &str, out: &mut Vec<String>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if !asset_scan_metadata(&dir).is_some_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(read) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in read.flatten() {
        let Some(meta) = asset_scan_metadata(&e.path()) else {
            continue;
        };
        let ft = meta.file_type();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if ft.is_dir() {
            walk_scenes(root, &child, out);
        } else if name.ends_with(".ges") || name.ends_with(".gesp") {
            out.push(child);
        }
    }
}

/// Обход дерева: только .gmat (43) — ссылки материала-ассета.
fn walk_material_assets(root: &Path, rel: &str, out: &mut Vec<String>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if !asset_scan_metadata(&dir).is_some_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(read) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in read.flatten() {
        let Some(meta) = asset_scan_metadata(&e.path()) else {
            continue;
        };
        let ft = meta.file_type();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if ft.is_dir() {
            walk_material_assets(root, &child, out);
        } else if name.ends_with(".gmat") {
            out.push(child);
        }
    }
}

/// Обход дерева: только .gdm (50b) — материалы декалей.
fn walk_decal_materials(root: &Path, rel: &str, out: &mut Vec<String>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if !asset_scan_metadata(&dir).is_some_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(read) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in read.flatten() {
        let Some(meta) = asset_scan_metadata(&e.path()) else {
            continue;
        };
        let ft = meta.file_type();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if ft.is_dir() {
            walk_decal_materials(root, &child, out);
        } else if name.ends_with(".gdm") {
            out.push(child);
        }
    }
}

/// Обход дерева: .gsg и .gsf — ссылки шейдер-графов и функций (Б2; волна
/// .gsf-4: вложенные вызовы .gsf→.gsf обязаны доехать до пака — раньше
/// обход собирал только .gsg, и тело вложенной функции в билд не попадало).
fn walk_shader_graphs(root: &Path, rel: &str, out: &mut Vec<String>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if !asset_scan_metadata(&dir).is_some_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(read) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in read.flatten() {
        let Some(meta) = asset_scan_metadata(&e.path()) else {
            continue;
        };
        let ft = meta.file_type();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if ft.is_dir() {
            walk_shader_graphs(root, &child, out);
        } else if name.ends_with(".gsg") || name.ends_with(".gsf") {
            out.push(child);
        }
    }
}

/// Обход дерева: только .geb — ссылки поведений (Б2).
fn walk_behavior_graphs(root: &Path, rel: &str, out: &mut Vec<String>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if !asset_scan_metadata(&dir).is_some_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(read) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in read.flatten() {
        let Some(meta) = asset_scan_metadata(&e.path()) else {
            continue;
        };
        let ft = meta.file_type();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if ft.is_dir() {
            walk_behavior_graphs(root, &child, out);
        } else if matches!(Path::new(&name).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(), Some("geb" | "gcs" | "gcp")) {
            out.push(child);
        }
    }
}

/// Collect reusable item templates so their nested assets enter the build graph.
fn walk_item_templates(root: &Path, rel: &str, out: &mut Vec<String>) {
    let dir = root.join(rel);
    if !asset_scan_metadata(&dir).is_some_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let Some(meta) = asset_scan_metadata(&entry.path()) else {
            continue;
        };
        let kind = meta.file_type();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if kind.is_dir() {
            walk_item_templates(root, &path, out);
        } else if path.ends_with(".guit") || path.ends_with(".gui") {
            out.push(path);
        }
    }
}

/// Обход дерева: только .geseq — звуки событий последовательности (Б2).
fn walk_sequences(root: &Path, rel: &str, out: &mut Vec<String>) {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    if !asset_scan_metadata(&dir).is_some_and(|meta| meta.is_dir()) {
        return;
    }
    let Ok(read) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in read.flatten() {
        let Some(meta) = asset_scan_metadata(&e.path()) else {
            continue;
        };
        let ft = meta.file_type();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if ft.is_dir() {
            walk_sequences(root, &child, out);
        } else if name.ends_with(".geseq") {
            out.push(child);
        }
    }
}

/// Запись направлений индекса для одного файла (общий хвост обходчиков).
fn register_uses(index: &mut RefsIndex, rel: &str, mut uses: Vec<String>) {
    uses.sort();
    uses.dedup();
    uses.retain(|a| a != rel);
    index.uses_of.insert(rel.to_string(), uses.clone());
    for asset in uses {
        let users = index.users_of.entry(asset).or_default();
        if !users.contains(&rel.to_string()) {
            users.push(rel.to_string());
        }
    }
}

/// Строки YAML, похожие на пути ассетов (Б2): префикс assets/ или известное
/// расширение; procedural:/пустые — мимо. Эвристика намеренно шире точных
/// ссылок нод: ложные срабатывания для сборщика безвредны (файла нет —
/// предупреждение), а новые типы нод (LoadScene и пр.) покрываются сразу.
fn asset_strings_from_yaml(text: &str) -> Vec<String> {
    const EXTS: [&str; 33] = [
        ".png", ".jpg", ".jpeg", ".tga", ".exr", ".hdr", ".wav", ".ogg", ".mp3", ".flac", ".glb",
        ".gltf", ".blend", ".gem", ".ges", ".gesp", ".gsg", ".gmat", ".gdm", ".geb", ".gcs", ".gcp", ".gsf",
        ".wgsl", ".gean", ".gskel", ".gesk", ".geseq", ".gui", ".guivm", ".guit", ".ktx2",
        ".ggrass",
    ];
    fn walk(v: &serde_yaml_ng::Value, out: &mut Vec<String>) {
        match v {
            serde_yaml_ng::Value::String(s) => out.push(s.clone()),
            serde_yaml_ng::Value::Sequence(s) => s.iter().for_each(|x| walk(x, out)),
            serde_yaml_ng::Value::Mapping(m) => {
                for (k, val) in m {
                    walk(k, out);
                    walk(val, out);
                }
            }
            _ => {}
        }
    }
    let mut raw = Vec::new();
    match serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text) {
        Ok(v) => walk(&v, &mut raw),
        Err(e) => {
            log::warn!("индекс ссылок: YAML не разбирается: {e}");
            return raw;
        }
    }
    let mut out: Vec<String> = Vec::new();
    for s in raw {
        let t = s.trim();
        if t.is_empty() || t.starts_with("procedural:") {
            continue;
        }
        let norm = t.replace('\\', "/");
        let hit = norm.starts_with("assets/")
            || EXTS.iter().any(|e| norm.to_ascii_lowercase().ends_with(e));
        if hit && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("graphon_refs_{}_{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Сцена с партикл-системой: текстура частиц обязана попасть в индекс
    /// (этап 17f — «Используется в» видит ссылки частиц).
    fn scene_yaml_particles(texture: &str) -> String {
        format!(
            "scene:
  version: 1
  name: t
settings:
  camera: {{ orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }}
  sun: {{ dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }}
  ambient: {{ sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }}
nodes:
  - id: 1
    name: fire
    kind: particles
    particles:
      capacity: 32
      texture: {{ path: \"{texture}\" }}
      flow_texture: {{ path: \"textures/flow.png\" }}
"
        )
    }

    fn scene_yaml(mesh_source: &str, texture: Option<&str>, instance: Option<&str>) -> String {
        let mut s = String::from(
            "scene:\n  version: 1\n  name: t\nsettings:\n  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }\n  sun: { dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }\n  ambient: { sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }\nnodes:\n",
        );
        s.push_str(&format!(
            "  - id: 1\n    name: a\n    kind: mesh\n    mesh:\n      source: {{ path: \"{mesh_source}\" }}\n"
        ));
        if let Some(tex) = texture {
            s.push_str(&format!(
                "  - id: 2\n    name: b\n    kind: mesh\n    mesh:\n      source: {{ path: \"procedural:cube\" }}\n      material: {{ albedo: [1,1,1], texture: {{ path: \"{tex}\" }} }}\n"
            ));
        }
        if let Some(prefab) = instance {
            s.push_str(&format!(
                "  - id: 3\n    name: c\n    kind: instance\n    instance:\n      source: {{ path: \"{prefab}\" }}\n"
            ));
        }
        s
    }

    /// Индекс: оба направления, нормализация ключей (file:#имя, assets/),
    /// самоссылки и процедурные — мимо.
    #[test]
    fn index_maps_both_directions() {
        let t = TempDir::new("both");
        std::fs::create_dir_all(t.0.join("scenes")).unwrap();
        std::fs::create_dir_all(t.0.join("prefabs")).unwrap();
        std::fs::write(
            t.0.join("scenes/main.ges"),
            scene_yaml(
                "meshes/crate.glb#Куб",
                Some("textures/grid.png"),
                Some("prefabs/house.gesp"),
            ),
        )
        .unwrap();
        std::fs::write(
            t.0.join("prefabs/house.gesp"),
            scene_yaml("procedural:cube", None, None),
        )
        .unwrap();

        let index = RefsIndex::build(&t.0);
        assert_eq!(
            index.users_of("meshes/crate.glb"),
            ["scenes/main.ges"],
            "меш: пользователь найден"
        );
        assert_eq!(
            index.users_of("textures/grid.png"),
            ["scenes/main.ges"],
            "текстура: префикс assets/ снят"
        );
        assert_eq!(
            index.users_of("prefabs/house.gesp"),
            ["scenes/main.ges"],
            "префаб-инстанс виден"
        );
        assert!(
            index.users_of("procedural:cube").is_empty(),
            "процедурные ключи не ассеты"
        );
        // uses_of: main использует три ассета, house — ни одного.
        assert_eq!(index.uses_of("scenes/main.ges").len(), 3);
        assert!(index.uses_of("prefabs/house.gesp").is_empty());
    }

    /// Scene canvases carry .guivm assets into player build closure.
    #[test]
    fn typed_canvas_schema_is_indexed_for_runtime_build() {
        let t = TempDir::new("canvas_view_model");
        std::fs::create_dir_all(t.0.join("scenes")).unwrap();
        let mut scene = crate::scene::SceneData::demo();
        scene.ui_doc = Some("ui/hud.gui".into());
        scene.ui_lang = "en".into();
        std::fs::create_dir_all(t.0.join("ui/loc")).unwrap();
        std::fs::write(t.0.join("ui/loc/en.yaml"), "title: Hello").unwrap();
        std::fs::write(
            t.0.join("ui/hud.gui"),
            "item_template: ui/templates/list.guit",
        )
        .unwrap();
        scene.objects[0]
            .gameplay
            .entry("Custom".into())
            .or_default()
            .insert(
                "items".into(),
                crate::scene::GameplayValue::List(vec![crate::scene::GameplayValue::Asset(
                    crate::scene::GesRef {
                        uid: 0,
                        path: "prefabs/key.gesp".into(),
                    },
                )]),
            );
        scene.objects[0].canvas = Some(crate::scene::SceneCanvas {
            doc: "ui/inventory.gui".into(),
            view_model: "ui/viewmodels/inventory.guivm".into(),
            item_templates: vec![graphon_ui::UiItemTemplateMount {
                collection: "items".into(),
                host: "inventory".into(),
                template: "ui/templates/inventory_slot.guit".into(),
                row_step: 38.0,
            }],
            ..Default::default()
        });
        std::fs::write(
            t.0.join("scenes/main.ges"),
            scene.to_ges_string(None).unwrap(),
        )
        .unwrap();
        let index = RefsIndex::build(&t.0);
        assert_eq!(
            index.users_of("ui/templates/list.guit"),
            &["ui/hud.gui".to_string()]
        );
        for dependency in [
            "prefabs/key.gesp",
            "ui/loc/en.yaml",
            "ui/hud.gui",
            "ui/inventory.gui",
            "ui/viewmodels/inventory.guivm",
            "ui/templates/inventory_slot.guit",
        ] {
            assert_eq!(
                index.users_of(dependency),
                &["scenes/main.ges".to_string()][..]
            );
        }
    }

    #[test]
    fn nested_item_template_asset_is_a_transitive_dependency() {
        let t = TempDir::new("item_template_refs");
        std::fs::create_dir_all(t.0.join("ui/templates")).unwrap();
        std::fs::write(t.0.join("ui/templates/slot.guit"),
            "name: slot\nelements:\n  - name: root\nnested:\n  - {parent: root, template: ui/templates/badge.guit}\n"
        ).unwrap();
        std::fs::write(
            t.0.join("ui/templates/badge.guit"),
            "name: badge\nelements:\n  - name: root\n",
        )
        .unwrap();
        let index = RefsIndex::build(&t.0);
        assert_eq!(
            index.uses_of("ui/templates/slot.guit"),
            &["ui/templates/badge.guit".to_string()][..]
        );
        assert_eq!(
            index.users_of("ui/templates/badge.guit"),
            &["ui/templates/slot.guit".to_string()][..]
        );
    }

    /// asset_rel_from_key: разбор всех форм ключей.
    #[test]
    fn key_normalization() {
        assert_eq!(
            asset_rel_from_key("file:meshes/x.glb#Имя"),
            Some("meshes/x.glb".into())
        );
        assert_eq!(
            asset_rel_from_key("file:meshes/x.glb"),
            Some("meshes/x.glb".into())
        );
        assert_eq!(
            asset_rel_from_key("assets/textures/t.png"),
            Some("textures/t.png".into())
        );
        assert_eq!(
            asset_rel_from_key("assets/sounds/s.wav"),
            Some("sounds/s.wav".into())
        );
        assert_eq!(asset_rel_from_key("procedural:plane"), None);
        assert_eq!(asset_rel_from_key(""), None);
    }

    /// Текстура партикл-системы видна в обоих направлениях индекса (17f).
    #[test]
    fn particles_texture_in_index() {
        let t = TempDir::new("particles_refs");
        std::fs::write(
            t.0.join("fire.ges"),
            scene_yaml_particles("textures/ember.png"),
        )
        .unwrap();
        let index = RefsIndex::build(&t.0);
        assert_eq!(
            index.users_of("textures/ember.png"),
            &["fire.ges".to_string()][..],
            "users_of видит текстуру частиц"
        );
        assert_eq!(
            index.users_of("textures/flow.png"),
            &["fire.ges".to_string()][..],
            "users_of видит flow map частиц"
        );
        assert_eq!(
            index.uses_of("fire.ges"),
            &[
                "textures/ember.png".to_string(),
                "textures/flow.png".to_string()
            ][..],
            "uses_of сцены включает цветную и flow-текстуры частиц"
        );
    }

    /// Шейдер-граф материала виден в обоих направлениях индекса (SG7e).
    #[test]
    fn shader_graph_in_index() {
        let t = TempDir::new("shader_refs");
        std::fs::write(
            t.0.join("main.ges"),
            concat!(
                "scene:\n  version: 1\n  name: t\nsettings:\n",
                "  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }\n",
                "  sun: { dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }\n",
                "  ambient: { sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }\n",
                "nodes:\n",
                "  - id: 1\n    name: a\n    kind: mesh\n    mesh:\n",
                "      source: { path: \"procedural:cube\" }\n",
                "      material: { albedo: [1,1,1], shader: { path: \"shader_graphs/holo.gsg\" } }\n",
            ),
        )
        .unwrap();
        let index = RefsIndex::build(&t.0);
        assert_eq!(
            index.users_of("shader_graphs/holo.gsg"),
            &["main.ges".to_string()][..],
            "users_of видит .gsg материала"
        );
        assert_eq!(
            index.uses_of("main.ges"),
            &["shader_graphs/holo.gsg".to_string()][..]
        );
    }

    /// Запечённый объём проб (.gepv, APV этап 2) виден в обоих направлениях
    /// индекса — удаление из контент-браузера предупреждает «Используется в».
    #[test]
    fn probe_volume_in_index() {
        let t = TempDir::new("probe_refs");
        std::fs::write(
            t.0.join("main.ges"),
            concat!(
                "scene:\n  version: 1\n  name: t\nsettings:\n",
                "  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }\n",
                "  sun: { dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }\n",
                "  ambient: { sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }\n",
                "  probe_volumes:\n",
                "    - name: Терраин\n",
                "      volume: { center: [0,1,0], size: [10,4,10], resolution: [8,4,8] }\n",
                "      rel: probes/terr.gepv\n",
                "nodes: []\n",
            ),
        )
        .unwrap();
        let index = RefsIndex::build(&t.0);
        assert_eq!(
            index.users_of("probes/terr.gepv"),
            &["main.ges".to_string()][..],
            "users_of видит .gepv объёма проб"
        );
        assert_eq!(
            index.uses_of("main.ges"),
            &["probes/terr.gepv".to_string()][..]
        );
    }

    /// Footsteps: звуки таблицы surfaces живут в project.gproj — индекс
    /// обязан видеть проект как пользователя, не теряя сцен-пользователей.
    /// uid резолвится через реестр, procedural:* — мимо.
    #[test]
    fn refs_index_project_surface_users() {
        use crate::project::{SurfaceClip, SurfaceDefinition, SurfaceSoundSet};

        let t = TempDir::new("project_surface");
        std::fs::create_dir_all(t.0.join("sounds")).unwrap();
        std::fs::create_dir_all(t.0.join("scenes")).unwrap();
        std::fs::write(t.0.join("sounds/gravel.wav"), b"wav").unwrap();
        std::fs::write(t.0.join("sounds/gravel.wav.meta"), "uid: 4242\n").unwrap();
        std::fs::write(
            t.0.join("scenes/main.ges"),
            concat!(
                "scene:\n  version: 1\n  name: t\nsettings:\n",
                "  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }\n",
                "  sun: { dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }\n",
                "  ambient: { sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }\n",
                "nodes:\n  - id: 1\n    name: steps\n    kind: audio\n    transform: {}\n",
                "    audio:\n      buffer: { path: \"assets/sounds/gravel.wav\" }\n      gain: 1.0\n",
                "      pitch: 1.0\n      looping: false\n      reference_distance: 1.0\n",
                "      max_distance: 30.0\n      send_reverb: 0.0\n      send_echo: 0.0\n      occlusion: 0.0\n",
            ),
        )
        .unwrap();

        let clip = |uid: u64, path: &str| SurfaceClip {
            source: crate::scene::GesRef {
                uid,
                path: path.into(),
            },
            weight: 1.0,
            gain: 1.0,
            pitch: 1.0,
            trim_start: 0.0,
            trim_end: 0.0,
        };
        let mut p = ProjectSettings::default();
        p.surfaces.push(SurfaceDefinition {
            name: "gravel".into(),
            walk: SurfaceSoundSet {
                // uid с устаревшим путём (резолв по реестру) + путь-фолбэк
                // на тот же файл (дедуп) + мусорный procedural-ключ.
                clips: vec![
                    clip(4242, "sounds/stale.wav"),
                    clip(0, "sounds/gravel.wav"),
                    clip(0, "procedural:tone"),
                ],
                ..Default::default()
            },
            ..Default::default()
        });

        let index = RefsIndex::build_with_project(&t.0, &p);
        // Сцена-пользователь не потерян, проект добавлен.
        assert_eq!(
            index.users_of("sounds/gravel.wav"),
            &["scenes/main.ges".to_string(), PROJECT_USER.to_string()][..],
            "users_of: сцена и проект"
        );
        assert_eq!(
            index.uses_of(PROJECT_USER),
            &["sounds/gravel.wav".to_string()][..],
            "uses_of проекта: только существующая ссылка"
        );
        assert!(
            index.users_of("sounds/stale.wav").is_empty(),
            "устаревший путь не должен давать отдельного пользователя"
        );
        assert!(
            index
                .uses_of(PROJECT_USER)
                .iter()
                .all(|r| !r.starts_with("procedural:")),
            "procedural:* не ассет"
        );
    }

    /// Постановочная последовательность (Б2): сцена → .geseq → звук
    /// события. Оба направления видны — сборка тянет .geseq по uses_of
    /// сцены, а его звуки — по uses_of самого .geseq.
    #[test]
    fn sequence_and_event_sounds_in_index() {
        let t = TempDir::new("sequence_refs");
        std::fs::create_dir_all(t.0.join("scenes")).unwrap();
        std::fs::create_dir_all(t.0.join("sequences")).unwrap();
        std::fs::create_dir_all(t.0.join("sounds")).unwrap();
        std::fs::write(
            t.0.join("sequences/intro.geseq"),
            concat!(
                "version: 1\nname: intro\nduration: 2\ntracks:\n",
                "  - kind: event\n    events:\n",
                "      - { t: 0.5, name: door, sound: { buffer: \"sounds/door.wav\" } }\n",
                "      - { t: 0.6, sound: { buffer: \"procedural:ping\" } }\n",
            ),
        )
        .unwrap();
        std::fs::write(t.0.join("sounds/door.wav"), b"wav").unwrap();
        std::fs::write(
            t.0.join("scenes/main.ges"),
            concat!(
                "scene:\n  version: 1\n  name: t\nsettings:\n",
                "  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }\n",
                "  sun: { dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }\n",
                "  ambient: { sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }\n",
                "  sequence: { uid: 0, path: \"sequences/intro.geseq\" }\n",
                "nodes: []\n",
            ),
        )
        .unwrap();

        let index = RefsIndex::build(&t.0);
        assert_eq!(
            index.users_of("sequences/intro.geseq"),
            &["scenes/main.ges".to_string()][..],
            "сцена → .geseq"
        );
        assert_eq!(
            index.uses_of("scenes/main.ges"),
            &["sequences/intro.geseq".to_string()][..],
            "uses_of сцены"
        );
        assert_eq!(
            index.users_of("sounds/door.wav"),
            &["sequences/intro.geseq".to_string()][..],
            ".geseq → звук события"
        );
        assert_eq!(
            index.uses_of("sequences/intro.geseq"),
            &["sounds/door.wav".to_string()][..],
            "procedural:* не ассет"
        );
    }

    /// Э9: сцена ссылается на несколько `.geseq`, звуки событий собраны
    /// из ВСЕХ тейков каждого файла.
    #[test]
    fn sequences_list_and_all_takes_in_index() {
        let t = TempDir::new("sequences_takes");
        std::fs::create_dir_all(t.0.join("scenes")).unwrap();
        std::fs::create_dir_all(t.0.join("sequences")).unwrap();
        std::fs::create_dir_all(t.0.join("sounds")).unwrap();
        std::fs::write(
            t.0.join("sequences/first.geseq"),
            concat!(
                "version: 2\nname: first\nduration: 2\ntracks: []\n",
                "takes:\n",
                "  - name: take2\n    duration: 3\n    tracks:\n",
                "      - kind: event\n        events:\n",
                "          - { t: 0.5, sound: { buffer: \"sounds/take2.wav\" } }\n",
            ),
        )
        .unwrap();
        std::fs::write(
            t.0.join("sequences/second.geseq"),
            concat!(
                "version: 1\nname: second\nduration: 1\ntracks:\n",
                "  - kind: event\n    events:\n",
                "      - { t: 0.5, sound: { buffer: \"sounds/second.wav\" } }\n",
            ),
        )
        .unwrap();
        std::fs::write(t.0.join("sounds/take2.wav"), b"wav").unwrap();
        std::fs::write(t.0.join("sounds/second.wav"), b"wav").unwrap();
        std::fs::write(
            t.0.join("scenes/main.ges"),
            concat!(
                "scene:\n  version: 1\n  name: t\nsettings:\n",
                "  camera: { orbit_radius: 9.0, height: 4.0, target: [0.0, 0.5, 0.0] }\n",
                "  sun: { dir: [0.5, 0.48, 0.7], color: [1,1,1], intensity: 1 }\n",
                "  ambient: { sky: [0.1,0.1,0.1], sky_gain: 0.1, ground: [0.1,0.1,0.1], ground_gain: 0.1 }\n",
                "  sequence: { uid: 0, path: \"sequences/first.geseq\" }\n",
                "  sequences:\n",
                "    - { uid: 0, path: \"sequences/first.geseq\" }\n",
                "    - { uid: 0, path: \"sequences/second.geseq\" }\n",
                "  active_sequence: 1\n",
                "nodes: []\n",
            ),
        )
        .unwrap();

        let index = RefsIndex::build(&t.0);
        assert_eq!(
            index.uses_of("scenes/main.ges"),
            &[
                "sequences/first.geseq".to_string(),
                "sequences/second.geseq".to_string()
            ][..],
            "сцена видит все .geseq списка"
        );
        assert_eq!(
            index.uses_of("sequences/first.geseq"),
            &["sounds/take2.wav".to_string()][..],
            "звук неактивного тейка тоже в замыкании"
        );
        assert_eq!(
            index.uses_of("sequences/second.geseq"),
            &["sounds/second.wav".to_string()][..]
        );
        assert_eq!(
            index.users_of("sounds/take2.wav"),
            &["sequences/first.geseq".to_string()][..]
        );
    }
}
