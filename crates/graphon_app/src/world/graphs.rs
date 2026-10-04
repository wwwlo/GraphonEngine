//! Шейдер/поведенческие/пост-графы: env-применение, загрузка и
//! хранение .gsg/.geb, страницы параметров, записи SG-кадра.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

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
            match self.load_shader_graph(key) {
                Ok(uid) => {
                    let kind = self.shader_graphs.get(&uid).map(|g| g.kind);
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
    pub(crate) fn apply_shader_graph_env(&mut self) {
        let Ok(path) = std::env::var("GRAPHON_SHADER_GRAPH") else {
            return;
        };
        if path.trim().is_empty() {
            return;
        }
        match self.load_shader_graph(&path) {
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
            match self.load_shader_graph(key) {
                Ok(uid) => {
                    let kind = self.shader_graphs.get(&uid).map(|g| g.kind);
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
        // страница и один дро-слот.
        let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
        for (uid, overrides) in reqs {
            if uid == 0 {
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
        match self.shader_graphs.get(&uid) {
            Some(g) => matches!(
                (g.kind, transparent),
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
