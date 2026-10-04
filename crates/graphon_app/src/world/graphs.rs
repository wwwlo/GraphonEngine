//! Шейдер/поведенческие/пост-графы: env-применение, загрузка и
//! хранение .gsg/.geb, страницы параметров, записи SG-кадра.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

/// Рукописный .wgsl-шейдер (SG16): полный файл по контракту класса
/// ([`graphon_render::validate_shader_code`]). Вариант компилируется из
/// текста — правка файла перекомпилирует шейдер, сцена не меняется.
#[derive(Clone, Debug)]
pub struct ShaderCodeAsset {
    pub kind: graphon_render::SgKind,
    /// Текст файла целиком (уходит в снапшот кадра).
    pub source: String,
    /// rel-ключ ассета («shader_graphs/x.wgsl») — сохранение сцены.
    pub rel: String,
}

impl World {
    /// Стек compute-графов из списка ключей (SG15): загрузка + фильтр по
    /// классу + кап длины. Непустой стек заменяет built-in GTAO.
    pub(crate) fn apply_compute_stack(&mut self, keys: &[String]) {
        use graphon_render::resources::MAX_SG_COMPUTE_STACK;
        self.compute_graph_uids.clear();
        self.compute_sg_params.clear();
        for key in keys {
            if self.compute_graph_uids.len() >= MAX_SG_COMPUTE_STACK {
                log::warn!("стек compute-графов: лимит {MAX_SG_COMPUTE_STACK}, «{key}» отброшен");
                break;
            }
            let loaded = if key.ends_with(".wgsl") {
                self.load_shader_code(key)
            } else {
                self.load_shader_graph(key)
            };
            match loaded {
                Ok(uid) => {
                    let kind = self.shader_kind_of(uid);
                    if kind == Some(graphon_render::SgKind::Compute) {
                        if !self.compute_graph_uids.contains(&uid) {
                            self.compute_graph_uids.push(uid);
                        }
                    } else {
                        log::warn!("compute-граф «{key}» — не compute ({kind:?}), пропущен");
                    }
                }
                Err(e) => log::warn!("compute-граф «{key}»: {e}"),
            }
        }
    }

    /// Смоук-хук стека (SG15): GRAPHON_COMPUTE_STACK=путь[,путь…] —
    /// замена built-in GTAO стеком compute-графов (скриншот-сравнения).
    pub(crate) fn apply_compute_graph_env(&mut self) {
        let Ok(list) = std::env::var("GRAPHON_COMPUTE_STACK") else {
            return;
        };
        let keys: Vec<String> = list
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect();
        let before = self.compute_graph_uids.len();
        self.apply_compute_stack(&keys);
        log::info!(
            "GRAPHON_COMPUTE_STACK: +{} compute-графов в стеке",
            self.compute_graph_uids.len() - before
        );
    }

    /// Смоук-хук пост-графов (SG4): GRAPHON_POST_GRAPH=путь[,путь…] —
    /// цепочка fullscreen-эффектов до тонмапа. GRAPHON_POST=0 гасит.
    pub(crate) fn apply_post_graph_env(&mut self) {
        if std::env::var("GRAPHON_POST").as_deref() == Ok("0") {
            return;
        }
        let Ok(list) = std::env::var("GRAPHON_POST_GRAPH") else {
            return;
        };
        let keys: Vec<String> = list
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect();
        let before = self.post_graph_uids.len();
        self.apply_post_chain(&keys);
        log::info!(
            "GRAPHON_POST_GRAPH: +{} пост-графов в цепочке",
            self.post_graph_uids.len() - before
        );
    }

    /// Смоук-хук шейдер-графов (SG2): GRAPHON_SHADER_GRAPH=путь.gsg —
    /// загрузить граф и назначить всем меш-инстансам (A/B-фототесты).
    /// SG16: путь .wgsl — то же с рукописным шейдером.
    pub(crate) fn apply_shader_graph_env(&mut self) {
        let Ok(path) = std::env::var("GRAPHON_SHADER_GRAPH") else {
            return;
        };
        if path.trim().is_empty() {
            return;
        }
        let loaded = if path.ends_with(".wgsl") {
            self.load_shader_code(&path)
        } else {
            self.load_shader_graph(&path)
        };
        match loaded {
            Ok(uid) => {
                for o in &mut self.instances {
                    o.instance.material.shader = uid;
                }
                log::info!(
                    "GRAPHON_SHADER_GRAPH: «{path}» назначен всем {} инстансам (uid {uid})",
                    self.instances.len()
                );
            }
            Err(e) => log::warn!("GRAPHON_SHADER_GRAPH: {e}"),
        }
    }

    /// Загрузка .gsg в мир (SG2): uid — из sidecar .meta (ensure_uid, единый
    /// с будущей ассетной интеграцией SG5). Повторная загрузка того же пути
    /// обновляет граф по тому же uid. Путь нормализуется в rel-ключ
    /// («shader_graphs/x.gsg») — карта `shader_graph_paths` (SG7c).
    pub fn load_shader_graph(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{MetaKind, ensure_uid};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text = std::fs::read_to_string(&resolved)
            .map_err(|e| format!("{path}: чтение: {e}"))?;
        let graph = graphon_render::ShaderGraph::from_gsg_str(&text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.shader_graphs.insert(uid, graph);
        self.shader_graph_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        Ok(uid)
    }

    /// Загрузка рукописного .wgsl (SG16): uid из sidecar .meta (тот же
    /// механизм, что у графа), текст валидируется договором shader_code —
    /// ошибка возвращается наружу (текст для модалки), старый ассет под
    /// тем же uid не затирается (хот-релоад битого файла не роняет материал).
    pub fn load_shader_code(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{MetaKind, ensure_uid};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderCode)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let source = std::fs::read_to_string(&resolved)
            .map_err(|e| format!("{path}: чтение: {e}"))?;
        let kind = graphon_render::validate_shader_code(&source)
            .map_err(|e| format!("{path}: {e}"))?;
        self.shader_codes.insert(
            uid,
            ShaderCodeAsset {
                kind,
                rel: graph_rel_key(path),
                source,
            },
        );
        self.touch();
        Ok(uid)
    }

    /// Класс шейдера по uid — граф или рукописный код (SG16); None — uid
    /// не загружен. Единая точка для классификации цепочек и материалов.
    pub fn shader_kind_of(&self, uid: u64) -> Option<graphon_render::SgKind> {
        self.shader_graphs
            .get(&uid)
            .map(|g| g.kind)
            .or_else(|| self.shader_codes.get(&uid).map(|c| c.kind))
    }

    /// uid загруженного рукописного шейдера по rel-пути (вотчер, SG16b).
    pub fn shader_code_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.shader_codes
            .iter()
            .find(|(_, c)| c.rel == key)
            .map(|(uid, _)| *uid)
    }

    /// rel-ключ шейдера по uid — граф или рукописный код (SG16); единая
    /// точка для сохранения материала и цепочек в сцену.
    pub fn shader_rel_of(&self, uid: u64) -> Option<String> {
        self.shader_graph_paths
            .get(&uid)
            .cloned()
            .or_else(|| self.shader_codes.get(&uid).map(|c| c.rel.clone()))
    }

    /// Обновить граф в мире из текста (undo/redo SG6: Command::ShaderGraph).
    /// Путь — rel ассета; .meta даёт стабильный uid.
    pub fn store_shader_graph(&mut self, path: &str, text: &str) -> Result<u64, String> {
        use crate::asset_ids::{MetaKind, ensure_uid};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let graph = graphon_render::ShaderGraph::from_gsg_str(text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.shader_graphs.insert(uid, graph);
        self.shader_graph_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        Ok(uid)
    }

    /// uid загруженного графа по rel-пути ассета (браузер/панель, SG7d).
    pub fn shader_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.shader_graph_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Пост-цепочка из списка ключей (SG7c): загрузка + фильтр по классу.
    /// Ключи — «assets/shader_graphs/x.gsg» (как у текстур сцены).
    pub(crate) fn apply_post_chain(&mut self, keys: &[String]) {
        self.post_graph_uids.clear();
        self.post_sg_params.clear();
        for key in keys {
            let loaded = if key.ends_with(".wgsl") {
                self.load_shader_code(key)
            } else {
                self.load_shader_graph(key)
            };
            match loaded {
                Ok(uid) => {
                    let kind = self.shader_kind_of(uid);
                    if kind == Some(graphon_render::SgKind::Post) {
                        if !self.post_graph_uids.contains(&uid) {
                            self.post_graph_uids.push(uid);
                        }
                    } else {
                        log::warn!("пост-граф «{key}» — не пост ({kind:?}), пропущен");
                    }
                }
                Err(e) => log::warn!("пост-граф «{key}»: {e}"),
            }
        }
    }

    /// Назначить шейдер-граф меш-инстансу по индексу (панель/Details, SG5).
    /// uid = 0 — снять граф (дефолтная поверхность).
    pub fn assign_shader_graph(&mut self, instance: usize, uid: u64) {
        if let Some(o) = self.instances.get_mut(instance) {
            o.instance.material.shader = uid;
            self.touch();
        }
    }

    /// Оверрайды параметров пост-графа (SG9): пустая карта = дефолты.
    pub fn set_post_sg_params(
        &mut self,
        uid: u64,
        params: BTreeMap<String, SgParamValue>,
    ) {
        self.post_sg_params.insert(uid, params);
        self.touch();
    }

    /// Оверрайды параметров граф-материала объекта (SG9) по индексу.
    pub fn set_instance_sg_params(
        &mut self,
        instance: usize,
        params: BTreeMap<String, SgParamValue>,
    ) {
        if let Some(o) = self.instances.get_mut(instance) {
            o.instance.sg_params = params;
            self.touch();
        }
    }
}

impl World {
    /// Запечённые графы кадра со страницами параметров (SG8/SG9): вход —
    /// (uid, оверрайды материала); одинаковые (uid, набор оверрайдов)
    /// схлопываются в одну запись. ConstantTexture → BakedTexture (SG7a,
    /// слой структурен); страница = дефолты графа ← оверрайды, текстурные
    /// пути → слои библиотеки (нет — белый слой 0, warn один раз).
    pub(crate) fn sg_frame_entries(
        &self,
        reqs: impl Iterator<Item = (u64, BTreeMap<String, SgParamValue>)>,
    ) -> Vec<graphon_render::SgFrameGraph> {
        let mut out: Vec<graphon_render::SgFrameGraph> = Vec::new();
        // (uid, хэш оверрайдов) → индекс записи: одинаковые значения — одна
        // страница и один дро-слот. Коды (SG16) дедуплицируются по uid:
        // оверрайдов у них нет — страница нулей.
        let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
        let mut seen_codes: std::collections::HashSet<u64> = std::collections::HashSet::new();
        for (uid, overrides) in reqs {
            if uid == 0 {
                continue;
            }
            if let Some(code) = self.shader_codes.get(&uid) {
                if seen_codes.insert(uid) {
                    out.push(graphon_render::SgFrameGraph {
                        uid,
                        graph: graphon_render::ShaderGraph::code_shell(code.kind),
                        params_key: 0,
                        params_page: [0.0; graphon_render::shader_graph::SG_PARAMS_PAGE_FLOATS],
                        statics: BTreeMap::new(),
                        code: Some(code.source.clone().into_boxed_str()),
                    });
                }
                continue;
            }
            let oh = sg_overrides_hash(&overrides);
            if !seen.insert((uid, oh)) {
                continue;
            }
            let Some(g) = self.shader_graphs.get(&uid) else {
                log::warn!("шейдер-граф uid {uid} не загружен — дефолтная поверхность");
                continue;
            };
            let baked = self.bake_graph(g);
            // Страница мержится один раз на набор оверрайдов (кэш World);
            // сбрасывается при перезагрузке графа (дефолты могли меняться).
            // Стат-подмножество — ключ варианта (SG11b), в страницу не входит.
            let statics = baked.resolve_statics(&overrides);
            let statics_key = graphon_render::ShaderGraph::static_hash_of(&statics);
            let dynamic: BTreeMap<String, SgParamValue> = overrides
                .iter()
                .filter(|(k, _)| {
                    baked
                        .params
                        .iter()
                        .any(|p| !p.is_static && &p.name == *k)
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let (params_page, missing, params_key) = {
                let mut cache = self.sg_param_cache.borrow_mut();
                if cache.len() > 512 {
                    cache.clear();
                }
                match cache.get(&(uid, oh)) {
                    Some((k, p, _)) => (*p, Vec::new(), *k),
                    None => {
                        let (page, missing, key) =
                            graphon_render::shader_graph::params_page(
                                &baked,
                                &mut |p| self.textures.id_of(p),
                                &dynamic,
                            );
                        cache.insert((uid, oh), (key, page, statics_key));
                        (page, missing, key)
                    }
                }
            };
            if !missing.is_empty() {
                let mut warned = self.warned_sg_textures.borrow_mut();
                for p in missing {
                    if warned.insert(p.clone()) {
                        log::warn!("шейдер-граф: текстура «{p}» не найдена — белый слой");
                    }
                }
            }
            out.push(graphon_render::SgFrameGraph {
                uid,
                graph: baked,
                params_key,
                params_page,
                statics,
                code: None,
            });
        }
        out
    }

    /// Запечённый клон графа (SG7a): ConstantTexture → BakedTexture{слой}
    /// по библиотеке текстур мира. Нет пути — слой 0 (белый) + warn один
    /// раз на путь (extract каждый кадр). Слой инлайнится в WGSL — входит
    /// в structure_key варианта (значения Param*-параметров — нет, они едут
    /// в uniform-странице).
    pub(crate) fn bake_graph(&self, g: &graphon_render::ShaderGraph) -> graphon_render::ShaderGraph {
        let mut baked = g.clone();
        let textures = self.textures.clone();
        let missing = graphon_render::shader_graph::bake_textures(
            &mut baked,
            &mut |p| textures.id_of(p),
        );
        if !missing.is_empty() {
            let mut warned = self.warned_sg_textures.borrow_mut();
            for p in missing {
                if warned.insert(p.clone()) {
                    log::warn!("шейдер-граф: текстура «{p}» не найдена — белый слой");
                }
            }
        }
        baked
    }

    /// Применим ли граф к инстансу: класс графа обязан совпадать с веткой
    /// рендера (Surface — непрозрачные, Glass — прозрачные) и быть загружен.
    pub(crate) fn graph_applies(&self, uid: u64, transparent: bool) -> bool {
        match self.shader_kind_of(uid) {
            Some(k) => matches!(
                (k, transparent),
                (graphon_render::SgKind::Surface, false) | (graphon_render::SgKind::Glass, true)
            ),
            None => false,
        }
    }
}

/// Хэш набора оверрайдов параметров (SG9): имя → значение (биты f32 /
/// путь). Ключ группировки страниц uniform — одинаковые наборы дают одну
/// страницу и один дро-слот.
pub(crate) fn sg_overrides_hash(m: &BTreeMap<String, SgParamValue>) -> u64 {
    use graphon_render::hash::fnv1a;
    let mut buf = Vec::with_capacity(m.len() * 24);
    for (k, v) in m {
        buf.extend_from_slice(k.as_bytes());
        buf.push(0);
        match v {
            SgParamValue::Scalar(x) => buf.extend_from_slice(&x.to_bits().to_le_bytes()),
            SgParamValue::Color(c) => {
                for f in c {
                    buf.extend_from_slice(&f.to_bits().to_le_bytes());
                }
            }
            SgParamValue::Texture(p) => buf.extend_from_slice(p.as_bytes()),
        }
    }
    fnv1a(&buf)
}

/// rel-ключ .gsg: срезает «assets/», повторные «file:», «./»; слэши —
/// прямые. Единая нормализация для карты путей мира и сохранения сцены.
pub(crate) fn graph_rel_key(path: &str) -> String {
    let mut p = path.trim().replace('\\', "/");
    while let Some(r) = p.strip_prefix("file:") {
        p = r.to_string();
    }
    let p = p.strip_prefix("assets/").unwrap_or(&p);
    p.trim_start_matches("./").to_string()
}

#[cfg(test)]
mod sg16_tests {
    use super::*;
    use crate::asset_ids::AssetRegistry;
    use crate::scene::SceneData;

    /// Временный .wgsl в собственном каталоге (абсолютный путь — без игр с
    /// CWD; ensure_uid пишет .meta рядом, мусор остаётся в temp).
    struct TempWgsl {
        root: std::path::PathBuf,
        path: String,
    }

    impl TempWgsl {
        fn new(tag: &str, body: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("graphon_sg16_{}_{}", tag, std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let path = root.join("shader.wgsl");
            std::fs::write(&path, body).unwrap();
            let path = path.to_string_lossy().replace('\\', "/");
            Self { root, path }
        }
    }

    impl Drop for TempWgsl {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn empty_world() -> World {
        World::from_scene_in(&SceneData::demo(), &AssetRegistry::empty())
    }

    /// Загрузка рукописного шейдера: uid, класс, rel. Битый файл — Err,
    /// ассет под прежним uid не затирается (хот-релоад не роняет материал).
    #[test]
    fn shader_code_loads_and_rejects_broken() {
        let t = TempWgsl::new("load", graphon_render::STARTER_SURFACE);
        let mut world = empty_world();
        let uid = world.load_shader_code(&t.path).expect("стартер валиден");
        let code = world.shader_codes.get(&uid).expect("ассет в мире");
        assert_eq!(code.kind, graphon_render::SgKind::Surface);
        assert_eq!(world.shader_code_uid_of(&t.path), Some(uid));
        assert_eq!(world.shader_kind_of(uid), Some(graphon_render::SgKind::Surface));
        assert_eq!(
            world.shader_rel_of(uid).as_deref(),
            Some(code.rel.as_str()),
            "rel-ключ един для сохранения сцены"
        );

        std::fs::write(&t.root.join("shader.wgsl"), "fn broken(").unwrap();
        let err = world.load_shader_code(&t.path).unwrap_err();
        assert!(!err.is_empty(), "ошибка с текстом договора");
        assert_eq!(world.shader_code_uid_of(&t.path), Some(uid), "uid сохранён");
        assert!(
            world.shader_codes[&uid].source.contains("vs_mesh"),
            "старый текст не затёрт"
        );
    }

    /// graph_applies по видам рукописных шейдеров: surface — непрозрачным,
    /// glass — прозрачным, post/compute — никому.
    #[test]
    fn graph_applies_matches_code_kinds() {
        let surface = TempWgsl::new("ap_s", graphon_render::STARTER_SURFACE);
        let glass = TempWgsl::new("ap_g", graphon_render::STARTER_GLASS);
        let post = TempWgsl::new("ap_p", graphon_render::STARTER_POST);
        let compute = TempWgsl::new("ap_c", graphon_render::STARTER_COMPUTE);
        let mut world = empty_world();
        let s = world.load_shader_code(&surface.path).unwrap();
        let g = world.load_shader_code(&glass.path).unwrap();
        let p = world.load_shader_code(&post.path).unwrap();
        let c = world.load_shader_code(&compute.path).unwrap();
        assert!(world.graph_applies(s, false));
        assert!(!world.graph_applies(s, true));
        assert!(world.graph_applies(g, true));
        assert!(!world.graph_applies(g, false));
        assert!(!world.graph_applies(p, false));
        assert!(!world.graph_applies(c, false));
    }

    /// Материал с uid рукописного шейдера (как после DnD): extract даёт
    /// raw-запись кадра, чужой класс инстанс не зануляет.
    /// NB: путь шейдера в .ges при загрузке сцены не резолвится (старое
    /// ограничение to_material, одинаковое для .gsg) — назначение через UI.
    #[test]
    fn scene_material_with_wgsl_resolves_and_extracts_raw() {
        let t = TempWgsl::new("snap", graphon_render::STARTER_SURFACE);
        let mut world = empty_world();
        let uid = world.load_shader_code(&t.path).unwrap();
        world.assign_shader_graph(0, uid);
        assert_eq!(world.instances[0].instance.material.shader, uid);
        assert!(world.graph_applies(uid, world.instances[0].instance.transparent));

        let entries = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));
        assert_eq!(entries.len(), 1, "одна raw-запись");
        assert!(entries[0].code.is_some(), "источник — текст файла");
        assert_eq!(entries[0].graph.kind, graphon_render::SgKind::Surface);
        assert_eq!(entries[0].params_key, 0, "параметров у raw нет");
    }

    /// Пост/compute-цепочки принимают .wgsl своего класса, чужой класс —
    /// мимо (как у графов).
    #[test]
    fn chains_accept_wgsl_of_matching_kind() {
        let post = TempWgsl::new("ch_p", graphon_render::STARTER_POST);
        let compute = TempWgsl::new("ch_c", graphon_render::STARTER_COMPUTE);
        let surface = TempWgsl::new("ch_s", graphon_render::STARTER_SURFACE);
        let mut world = empty_world();
        world.apply_post_chain(&[post.path.clone(), surface.path.clone()]);
        assert_eq!(world.post_graph_uids.len(), 1, "только пост-класс");
        assert_eq!(world.shader_code_uid_of(&post.path), Some(world.post_graph_uids[0]));

        world.apply_compute_stack(&[compute.path.clone(), surface.path.clone()]);
        assert_eq!(world.compute_graph_uids.len(), 1, "только compute-класс");
        assert_eq!(
            world.shader_code_uid_of(&compute.path),
            Some(world.compute_graph_uids[0])
        );
    }

    /// Реимпорт вотчера (SG16b): правка загруженного .wgsl обновляет ассет
    /// (рендер перекомпилирует по хэшу текста), битая правка сохраняет старый.
    #[test]
    fn watcher_reimport_updates_loaded_code() {
        let t = TempWgsl::new("watch", graphon_render::STARTER_SURFACE);
        let mut world = empty_world();
        let uid = world.load_shader_code(&t.path).unwrap();
        assert_eq!(world.shader_codes[&uid].kind, graphon_render::SgKind::Surface);

        std::fs::write(t.root.join("shader.wgsl"), graphon_render::STARTER_GLASS).unwrap();
        world
            .reimport_asset_in(&t.root, &t.path)
            .expect("реимпорт валидной правки");
        assert_eq!(
            world.shader_codes[&uid].kind,
            graphon_render::SgKind::Glass,
            "ассет перечитан под тем же uid"
        );

        std::fs::write(t.root.join("shader.wgsl"), "fn broken(").unwrap();
        assert!(world.reimport_asset_in(&t.root, &t.path).is_err(), "битая правка — Err");
        assert_eq!(
            world.shader_codes[&uid].kind,
            graphon_render::SgKind::Glass,
            "старый ассет не затёрт"
        );
    }
}
