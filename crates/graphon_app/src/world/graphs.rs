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

/// Граф-функция (SG19): ассет .gsf — тело для эмиссии `fn sg_fn_*`.
#[derive(Clone, Debug)]
pub struct ShaderFunctionAsset {
    /// rel-ключ («shader_graphs/functions/x.gsf»).
    pub rel: String,
    pub graph: graphon_render::ShaderGraph,
}

impl World {
    /// Имена слоёв библиотеки текстур — для пикеров SG-UI (индекс = слой).
    /// Имена текстур для пикеров/проверок UI (SG8/SG22): обе библиотеки —
    /// цветная sRGB и линейная data (44b); с 2026-10-26 карты нормалей/MR
    /// живут в data, и пикер параметров обязан их видеть (иначе «нет в
    /// библиотеке» на живом назначении). Дубли имён схлопываются.
    pub(crate) fn texture_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for lib in [&self.textures, &self.textures_data] {
            for l in 0..lib.len() as u32 {
                let name = lib.name_of(l).to_string();
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        out
    }

    /// Имена зарегистрированных equirect-окружений (SG26f) — пикер ноды
    /// «Окружение (equirect)». Реестр ленивый: до первого запекания пуст,
    /// пикер дублируется свободным вводом пути.
    pub(crate) fn env_names(&self) -> Vec<String> {
        self.sg_envs.borrow().names()
    }

    /// Слой библиотеки текстур для опционального пути ассета (44b):
    /// цветная или data-библиотека. Слота нет — слой 0 («нет текстуры»,
    /// белый); путь есть, а файла в библиотеке нет — слой «потерян»
    /// (маджента-шахматка, потеря видна в кадре).
    fn texture_layer(
        &self,
        path: Option<&crate::scene::GesRef>,
        lib: &graphon_render::textures::TextureLibrary,
    ) -> u32 {
        let Some(t) = path else {
            return 0;
        };
        lib.id_of(&crate::scene::asset_key(&self.assets, t))
            .unwrap_or(graphon_render::textures::MISSING_TEXTURE_LAYER)
    }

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
            // Инстанс compute-графа (SG17c-хвост): .gsm → корень + мердж
            // в оверрайды страницы (шаблонные compute-графы читают sg_params).
            if key.ends_with(".gsm") {
                match self
                    .load_material_instance(key)
                    .ok()
                    .and_then(|uid| self.resolve_material(uid))
                {
                    Some(resolved) if resolved.root_uid != 0 => {
                        let kind = self.shader_kind_of(resolved.root_uid);
                        if kind == Some(graphon_render::SgKind::Compute) {
                            if !self.compute_graph_uids.contains(&resolved.root_uid) {
                                self.compute_graph_uids.push(resolved.root_uid);
                                self.compute_sg_params
                                    .insert(resolved.root_uid, resolved.merged);
                            } else {
                                log::warn!("compute-инстанс «{key}»: корень уже в стеке");
                            }
                        } else {
                            log::warn!("compute-инстанс «{key}»: корень — {kind:?}, пропущен");
                        }
                    }
                    _ => log::warn!("compute-инстанс «{key}»: не резолвится"),
                }
                continue;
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

    /// Хук универсального пасса (SG21c): GRAPHON_SG_PASS=light — deferred
    /// light считает кодоген свободного графа (импорт shaders/light.wgsl
    /// целиком, с его функциями). Сценарное значение пока одно; произвольные
    /// .gsg придут с редакторской интеграцией (SG21e).
    pub(crate) fn apply_sg_pass_env(&mut self) {
        if std::env::var("GRAPHON_SG_PASS").as_deref() != Ok("light") {
            return;
        }
        let src = include_str!("../../../../shaders/light.wgsl");
        match graphon_render::shader_graph_universal::wgsl_to_free_graph(src, "light") {
            Ok((graph, fns)) => {
                log::info!(
                    "GRAPHON_SG_PASS: deferred light → свободный граф ({} нод, {} fn)",
                    graph.nodes.len(),
                    fns.len()
                );
                self.free_light = Some(graphon_render::snapshot::FreeGraphSnapshot { graph, fns });
            }
            Err(e) => log::error!("GRAPHON_SG_PASS: импорт light.wgsl не сошёлся: {e}"),
        }
    }

    /// Хук свободного compute-стека (SG21d): GRAPHON_SG_COMPUTE=flat —
    /// демо-граф «плоский AO»: собственный uniform-буфер (opts.level)
    /// + textureStore в chain_out (последний шаг стека пишет rt.ssao).
    pub(crate) fn apply_sg_compute_env(&mut self) {
        if std::env::var("GRAPHON_SG_COMPUTE").as_deref() != Ok("flat") {
            return;
        }
        self.load_flat_ao_compute();
    }

    /// Демо-граф «плоский AO» (SG21d): собственный uniform (opts.level) +
    /// textureStore в chain_out. Отдельный метод — смок включает его без env.
    pub fn load_flat_ao_compute(&mut self) {
        let src = r#"
#import "common.wgsl"

struct Flat { level: f32 }
@group(1) @binding(0) var<uniform> opts: Flat;
@group(1) @binding(1) var chain_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    textureStore(chain_out, vec2<i32>(gid.xy), vec4f(vec3f(opts.level), 1.0));
}
"#;
        match graphon_render::shader_graph_universal::wgsl_to_free_graph(src, "flat_ao") {
            Ok((mut graph, fns)) => {
                // Значение собственного uniform: AO = 0.5 (кадр темнее GTAO —
                // смок это ловит).
                for r in &mut graph.resources {
                    if r.name == "opts" {
                        r.values = vec![0.5];
                    }
                }
                log::info!("свободный compute: +«flat_ao» ({} нод)", graph.nodes.len());
                self.free_compute
                    .push(graphon_render::snapshot::FreeGraphSnapshot { graph, fns });
            }
            Err(e) => log::error!("flat_ao: импорт не сошёлся: {e}"),
        }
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

    /// Смоук-хук функций (SG19): GRAPHON_SHADER_FUNCTIONS=п1.gsf,п2.gsf —
    /// загрузка тел функций до графа-потребителя (смок/фототесты).
    pub(crate) fn apply_shader_functions_env(&mut self) {
        let Ok(list) = std::env::var("GRAPHON_SHADER_FUNCTIONS") else {
            return;
        };
        for path in list.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match self.load_shader_function(path) {
                Ok(uid) => log::info!("GRAPHON_SHADER_FUNCTIONS: {path} (uid {uid})"),
                Err(e) => log::warn!("GRAPHON_SHADER_FUNCTIONS: {path}: {e}"),
            }
        }
    }

    /// FNV-1a хэш layout'а кастомных параметров (42a): имена/типы/дефолты.
    /// surface=false — материальный набор.
    pub fn custom_params_hash(&self, surface: bool) -> u64 {
        let list = if surface {
            &self.custom_params.surface
        } else {
            &self.custom_params.material
        };
        let mut h = 0xcbf29ce484222325u64;
        for p in list {
            for b in p.name.bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            h ^= (p.kind == crate::world::ParamKind::F32) as u64;
            h = h.wrapping_mul(0x100000001b3);
            h ^= p.default.to_bits() as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^ (list.len() as u64).wrapping_mul(0x100000001b3)
    }

    /// Кастомные параметры кадра (42a/42b): layout + дефолты обоих наборов —
    /// рендер пишет из них блоки буферов и резолвит смещения нод
    /// «Параметры поверхности/материала».
    pub fn custom_params_frame(&self) -> graphon_render::snapshot::SgCustomParamsFrame {
        use graphon_render::shader_graph::{SgCustomKind, SgCustomParam, SgCustomParams};
        let convert = |list: &[crate::world::CustomParam]| {
            list.iter()
                .map(|p| SgCustomParam {
                    name: p.name.clone(),
                    kind: match p.kind {
                        crate::world::ParamKind::F32 => SgCustomKind::F32,
                        crate::world::ParamKind::I32 => SgCustomKind::I32,
                        crate::world::ParamKind::U32 => SgCustomKind::U32,
                    },
                })
                .collect::<Vec<SgCustomParam>>()
        };
        graphon_render::snapshot::SgCustomParamsFrame {
            layout: SgCustomParams {
                surface: convert(&self.custom_params.surface),
                material: convert(&self.custom_params.material),
                global: convert(&self.custom_params.global),
            },
            surface_defaults: self
                .custom_params
                .surface
                .iter()
                .map(|p| p.default)
                .collect(),
            material_defaults: self
                .custom_params
                .material
                .iter()
                .map(|p| p.default)
                .collect(),
            // Заполняется в extract (слияние с surface_params инстансов).
            surface_values: Vec::new(),
            // 42d: заполняется в extract (мерж цепочки .gsm + оверрайдов).
            material_values: Vec::new(),
            // 42e: глобальный набор — упакованные слова (v1: дефолт =
            // значение), едут в Frame.globals кадра.
            global_words: self
                .custom_params
                .global
                .iter()
                .map(|p| {
                    f32::from_bits(SgCustomParams::pack_custom_value(
                        match p.kind {
                            crate::world::ParamKind::F32 => SgCustomKind::F32,
                            crate::world::ParamKind::I32 => SgCustomKind::I32,
                            crate::world::ParamKind::U32 => SgCustomKind::U32,
                        },
                        p.default,
                    ))
                })
                .collect(),
        }
    }

    /// Загрузка .gsg в мир (SG2): uid — из sidecar .meta (ensure_uid, единый
    /// с будущей ассетной интеграцией SG5). Повторная загрузка того же пути
    /// обновляет граф по тому же uid. Путь нормализуется в rel-ключ
    /// («shader_graphs/x.gsg») — карта `shader_graph_paths` (SG7c).
    pub fn load_shader_graph(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text =
            std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
        let graph =
            graphon_render::ShaderGraph::from_gsg_str(&text).map_err(|e| format!("{path}: {e}"))?;
        // Сверка арности вызовов vs загруженные тела (волна .gsf-2):
        // устаревший снапшот даёт WARN до кодогена — иначе фейл naga
        // непонятен. Функции может ещё не быть (автозагрузка — отдельная
        // волна) — отсутствие молча, расхождение найденного тела — шум.
        for node in &graph.nodes {
            if let graphon_render::SgNodeKind::FunctionCall { name, uid, path: fp, args, rets } =
                &node.kind
            {
                let uid = if *uid != 0 && self.shader_functions.contains_key(uid) {
                    *uid
                } else {
                    self.shader_function_uid_of(fp)
                };
                let Some(f) = self.shader_functions.get(&uid) else {
                    continue;
                };
                let body_args = f
                    .graph
                    .nodes
                    .iter()
                    .filter(|n| {
                        matches!(
                            n.kind,
                            graphon_render::SgNodeKind::FunctionInput { .. }
                        )
                    })
                    .count();
                let body_rets: usize = f
                    .graph
                    .nodes
                    .iter()
                    .filter_map(|n| match &n.kind {
                        graphon_render::SgNodeKind::FunctionOutput { outputs } => {
                            Some(outputs.len())
                        }
                        _ => None,
                    })
                    .sum();
                // Имена выходов значимы только при мульти-выходе (struct-
                // доступ); одиночный return в WGSL имени не несёт — сверяем
                // арность (имена при ≥2 проверит кодоген вызова).
                if args.len() != body_args || rets.len() != body_rets {
                    log::warn!(
                        "шейдер-граф «{path}»: вызов «{name}» ({fp}) — сигнатура устарела: тело {body_args} входов / {body_rets} выходов, снапшот {} / {} — «Обновить сигнатуру» в редакторе",
                        args.len(),
                        rets.len()
                    );
                }
            }
        }
        // Текстуры нод ConstantTexture — долив в библиотеки мира: сцена
        // грузит только свои texture_refs (PBR-слоты), пути из графов в
        // них не попадают — после перезапуска слой был бы белым.
        for node in &graph.nodes {
            if let graphon_render::SgNodeKind::ConstantTexture { path: tex, .. } = &node.kind {
                if !tex.trim().is_empty() {
                    let data = crate::texture_import::is_data_map(tex);
                    self.ensure_texture_loaded(tex, data);
                }
            }
        }
        self.shader_graphs.insert(uid, graph);
        self.shader_graph_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.material_resolve_cache.borrow_mut().clear();
        self.touch();
        let g = self.shader_graphs[&uid].clone();
        self.autoload_fn_deps(&g, path);
        Ok(uid)
    }

    /// Догрузка .gsf-зависимостей вызовов (волна .gsf-4): граф ссылается
    /// на функции — отсутствующие тела грузятся из мира ассетов, и
    /// рекурсивно сами (вложенные цепочки .gsf→.gsf). Служит и плееру:
    /// тот же World + resolve_asset_path от корня data/ — env
    /// GRAPHON_SHADER_FUNCTIONS больше не обязателен. Ошибки — warn, не
    /// фейл загрузки (битый файл честно скажет FnMissing на кодогене).
    fn autoload_fn_deps(&mut self, graph: &graphon_render::ShaderGraph, origin: &str) {
        for node in &graph.nodes {
            let graphon_render::SgNodeKind::FunctionCall { uid, path, .. } = &node.kind else {
                continue;
            };
            if path.is_empty() || !path.ends_with(".gsf") {
                continue; // плейсхолдер «fn:имя» импортёра — не ассет
            }
            let have = (*uid != 0 && self.shader_functions.contains_key(uid))
                || self.shader_function_uid_of(path) != 0;
            if have {
                continue;
            }
            match self.load_shader_function(path) {
                Ok(_) => log::info!("автозагрузка функции {path} (для {origin})"),
                Err(e) => log::warn!("автозагрузка {path} (для {origin}): {e}"),
            }
        }
    }

    /// Загрузка рукописного .wgsl (SG16): uid из sidecar .meta (тот же
    /// механизм, что у графа), текст валидируется договором shader_code —
    /// ошибка возвращается наружу (текст для модалки), старый ассет под
    /// тем же uid не затирается (хот-релоад битого файла не роняет материал).
    pub fn load_shader_code(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderCode)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let source =
            std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
        let kind =
            graphon_render::validate_shader_code(&source).map_err(|e| format!("{path}: {e}"))?;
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

    /// Загрузка материала-инстанса .gsm (SG17b): uid из sidecar .meta;
    /// перезагрузка сбрасывает кэши резолва и страниц (мердж оверрайдов
    /// изменился). Ошибка возвращается наружу, старый ассет не затирается.
    pub fn load_material_instance(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::MaterialInstance)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: {e}"))?;
        let inst = crate::material_instance::MaterialInstance::from_gsm_str(&text)
            .map_err(|e| format!("{path}: {e}"))?;
        let unknown = self.unknown_instance_params(&inst);
        if !unknown.is_empty() {
            log::warn!(
                "материал-инстанс «{path}»: чужие параметры (не существуют у корневого графа, рантайм не читает): {}",
                unknown.join(", ")
            );
        }
        self.material_instances.insert(uid, inst);
        self.material_instance_paths
            .insert(uid, graph_rel_key(path));
        self.material_resolve_cache.borrow_mut().clear();
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        Ok(uid)
    }

    /// Загрузка материала-ассета .gmat (этап 43): uid из sidecar .meta;
    /// перезагрузка сбрасывает кэши резолва и страниц (материал изменился
    /// у всех пользователей). Шейдер ассета прогружается сразу (load_shader_any
    /// — граф/.gsm/.wgsl), текстура доливается в библиотеку, если ещё не
    /// загружена (сцена грузит только свои texture_refs). Ошибка возвращается
    /// наружу, старый ассет под тем же uid не затирается.
    /// Долив текстуры в библиотеку по ключу, если её там ещё нет (44b:
    /// data=true — линейный массив карт, иначе цветной sRGB). Вызывается
    /// загрузкой .gmat для своих слотов и текстурных параметров.
    fn ensure_texture_loaded(&mut self, key: &str, data: bool) {
        let loaded = if data {
            self.textures_data.id_of(key)
        } else {
            self.textures.id_of(key)
        };
        if loaded.is_some() {
            return;
        }
        match crate::texture_import::load_texture_for_library(key) {
            Ok((rgba, w, h, mips)) => {
                let len = if data {
                    self.textures_data.len()
                } else {
                    self.textures.len()
                };
                log::info!(
                    "текстура «{key}»: {w}×{h} → слой {}{}",
                    len,
                    if data { " (data)" } else { "" }
                );
                if data {
                    std::sync::Arc::make_mut(&mut self.textures_data).push_mips(
                        key.to_string(),
                        &rgba,
                        w,
                        h,
                        &mips,
                    );
                } else {
                    std::sync::Arc::make_mut(&mut self.textures).push_mips(
                        key.to_string(),
                        &rgba,
                        w,
                        h,
                        &mips,
                    );
                }
            }
            Err(e) => log::warn!("{e} — материал останется без текстуры"),
        }
    }

    pub fn load_material_asset(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::Material)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text =
            std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
        let mat = crate::graphon_material::GraphonMaterial::from_gmat_str(&text)
            .map_err(|e| format!("{path}: {e}"))?;
        // Шейдер материала: прогрузка до регистрации (extract резолвит
        // uid без повторных чтений); ошибка — материал без шейдера.
        // Ссылка идёт по uid через реестр — переименование .gsg в браузере
        // иначе ломало материал (протухший путь в .gmat + незагруженный
        // граф → розовый «потерянный шейдер» на свежей сессии).
        if let Some(gesref) = &mat.shader {
            if let Err(e) = self.load_shader_gesref(gesref) {
                log::warn!("материал «{path}»: шейдер «{}»: {e}", gesref.path);
            }
        }
        // Текстуры: долив в библиотеки по ключу (тот же формат, что у
        // texture_refs сцены; ключ резолвится реестром — uid/путь GesRef).
        // Роли слоёв (44b): альбедо/emissive — цветная sRGB, normal/MR —
        // линейная data-библиотека.
        for (tex, data) in [
            (mat.texture.as_ref(), false),
            (mat.texture_normal.as_ref(), true),
            (mat.texture_mr.as_ref(), true),
            (mat.texture_emissive.as_ref(), false),
        ]
        .into_iter()
        .filter(|(t, _)| t.is_some())
        {
            let tex = tex.unwrap();
            let key = crate::scene::asset_key(&self.assets, tex);
            self.ensure_texture_loaded(&key, data);
        }
        // Текстурные параметры графа (SG8): путь — уже ключ библиотеки
        // («assets/...»); долив в цветную библиотеку, иначе extract запечёт
        // слой 0 (белый) и параметр потеряет смысл.
        for value in mat.sg_params.values() {
            if let SgParamValue::Texture(t) = value {
                let data = crate::texture_import::is_data_map(&t.path);
                self.ensure_texture_loaded(&t.path, data);
            }
        }
        self.materials.insert(uid, mat);
        self.material_paths.insert(uid, graph_rel_key(path));
        self.material_resolve_cache.borrow_mut().clear();
        self.material_asset_cache.borrow_mut().clear();
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        Ok(uid)
    }

    /// uid загруженного .gmat по rel-пути (вотчер, браузер, инспектор).
    pub fn material_asset_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.material_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Загрузка материала декали (.gdm, 50b): .meta по надобности, разбор
    /// YAML, долив текстур в пулы (альбедо — цветной sRGB, normal/MR —
    /// линейный data). uid по rel-пути для обратного поиска.
    pub fn load_decal_material(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::DecalMaterial)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text =
            std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
        let mat = crate::graphon_material::DecalMaterial::from_gdm_str(&text)
            .map_err(|e| format!("{path}: {e}"))?;
        // Текстуры в пулы: слой 0 = «нет», реальные слои считает resolve.
        for (tex, data) in [
            (mat.albedo.as_ref(), false),
            (mat.normal.as_ref(), true),
            (mat.mr.as_ref(), true),
        ]
        .into_iter()
        .filter_map(|(t, d)| t.map(|t| (t, d)))
        {
            let key = crate::scene::asset_key(&self.assets, tex);
            self.ensure_texture_loaded(&key, data);
        }
        self.decal_materials.insert(uid, mat);
        self.decal_material_paths.insert(uid, graph_rel_key(path));
        // touch() намеренно не здесь: это лоадер (как load_shader_any),
        // а from_scene_in резолвит декали при загрузке — лишний bump
        // портил базу scene_version (version ≠ serial у свежего мира).
        // Правки материала декали бьют историю явным touch у вызывающих
        // (inspector, asset_ops).
        Ok(uid)
    }

    /// Резолв материала декали в снапшот (50b): слои пулов, tint/параметры,
    /// флаги каналов. Декальные color/alpha остаются множителями поверх
    /// материала; roughness/metal декали при материале не используются.
    /// Ошибка — пятно без материала (снапшот не тронут).
    pub fn resolve_decal_material(
        &mut self,
        snapshot: &mut crate::world::DecalSnapshot,
        gesref: &crate::scene::GesRef,
    ) -> Result<(), String> {
        use graphon_render::snapshot::decal_blend;
        let key = crate::scene::asset_key(&self.assets, gesref);
        let uid = self.load_decal_material(&key)?;
        let mat = self
            .decal_materials
            .get(&uid)
            .cloned()
            .ok_or_else(|| format!("{key}: ассет не прогрузился"))?;
        let layer_of = |world: &Self, tex: &Option<crate::scene::GesRef>, data: bool| {
            tex.as_ref()
                .map(|t| {
                    let k = crate::scene::asset_key(&world.assets, t);
                    if data {
                        world.textures_data.id_of(&k)
                    } else {
                        world.textures.id_of(&k)
                    }
                    .unwrap_or(0)
                })
                .unwrap_or(0)
        };
        snapshot.albedo_layer = layer_of(self, &mat.albedo, false);
        snapshot.normal_layer = layer_of(self, &mat.normal, true);
        snapshot.mr_layer = layer_of(self, &mat.mr, true);
        snapshot.color = glam::vec3(mat.tint[0], mat.tint[1], mat.tint[2]) * snapshot.color;
        snapshot.alpha *= mat.alpha;
        snapshot.roughness = mat.roughness;
        snapshot.metal = mat.metal;
        let mut flags = 0;
        if mat.blend_albedo {
            flags |= decal_blend::ALBEDO;
        }
        if mat.blend_normal {
            flags |= decal_blend::NORMAL;
        }
        if mat.blend_roughness {
            flags |= decal_blend::ROUGH;
        }
        if mat.blend_metal {
            flags |= decal_blend::METAL;
        }
        snapshot.blend = flags;
        Ok(())
    }

    /// Загрузка шейдера любого типа по расширению (41b, сборщик мира):
    /// .wgsl — рукописный код (SG16), .gsm — материал-инстанс (SG17),
    /// остальное — .gsg-граф. Тот же диспетчер, что у спавна префабов —
    /// теперь и .ges-сцены не теряют назначенные материалы.
    pub fn load_shader_any(&mut self, path: &str) -> Result<u64, String> {
        let uid = if path.ends_with(".wgsl") {
            self.load_shader_code(path)
        } else if path.ends_with(".gsm") {
            self.load_material_instance(path)
        } else {
            self.load_shader_graph(path)
        };
        // Шейдер мог появиться позже загрузки .gmat (у которого он тогда
        // не резолвнулся) — кэш резолва ассетов сбрасываем всегда.
        if uid.is_ok() {
            self.material_asset_cache.borrow_mut().clear();
        }
        uid
    }

    /// Прогрузка шейдера по ссылке GesRef (.gmat) с учётом переименований:
    /// ретаргет при переименовании чинит только .gsm-родителей, поэтому
    /// путь в .gmat протухает, а граф под своим uid не загружен — резолв
    /// получал None и рисовал розовый «потерянный шейдер». uid в .meta
    /// стабилен при переименовании/переносе в браузере (fs_rename двигает
    /// .meta вместе с файлом), поэтому сначала спрашиваем реестр assets
    /// о ТЕКУЩЕМ пути по uid; путь из ссылки — фолбэк (uid=0, старые сцены,
    /// переименование вне редактора, где .meta пересоздаётся с новым uid).
    pub fn load_shader_gesref(&mut self, g: &crate::scene::GesRef) -> Result<u64, String> {
        let loaded = |w: &Self, uid: u64| {
            uid != 0
                && (w.shader_graphs.contains_key(&uid)
                    || w.material_instances.contains_key(&uid)
                    || w.shader_codes.contains_key(&uid))
        };
        if loaded(self, g.uid) {
            return Ok(g.uid);
        }
        if g.uid != 0 {
            let cur = self.assets.path_of(g.uid).map(str::to_string);
            if let Some(cur) = cur {
                // Совпадение ключей — «не двигался», догрузит фолбэк ниже;
                // ошибку глотаем: уступаем старому пути (реестр мог указывать
                // на уже удалённый файл).
                if graph_rel_key(&cur) != graph_rel_key(&g.path) {
                    if let Ok(uid) = self.load_shader_any(&cur) {
                        return Ok(uid);
                    }
                }
            }
        }
        self.load_shader_any(&g.path)
    }

    /// Загрузка графа-функции .gsf (SG19): uid из sidecar .meta; повторная
    /// загрузка (вотчер) обновляет тело — вариант потребителя пересоберётся
    /// через structure_key (тела функций — часть ключа).
    pub fn load_shader_function(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderFunction)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text =
            std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
        let graph =
            graphon_render::ShaderGraph::from_gsg_str(&text).map_err(|e| format!("{path}: {e}"))?;
        if graph.kind != graphon_render::SgKind::Function {
            return Err(format!(
                "{path}: ждётся kind: function, найден {:?}",
                graph.kind
            ));
        }
        self.shader_functions.insert(
            uid,
            ShaderFunctionAsset {
                rel: graph_rel_key(path),
                graph,
            },
        );
        self.shader_function_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        // Вложенные цепочки (.gsf→.gsf): тело, которое мы только что
        // вставили, может само ссылаться на недостающие. Вставка ДО скана
        // рвёт циклы (повторный вход находит себя в реестре).
        let g = self.shader_functions[&uid].graph.clone();
        self.autoload_fn_deps(&g, path);
        Ok(uid)
    }

    /// uid функции по rel-пути (SG19): карта путей → реестр ассетов.
    pub fn shader_function_uid_of(&self, path: &str) -> u64 {
        let key = graph_rel_key(path);
        for (uid, p) in &self.shader_function_paths {
            if *p == key {
                return *uid;
            }
        }
        self.assets
            .uid_of(&graph_rel_key(path))
            .filter(|uid| self.shader_functions.contains_key(uid))
            .unwrap_or(0)
    }

    /// Список функций (SG19b): (имя графа, uid, rel) — палитра/детали.
    pub fn shader_function_list(&self) -> Vec<(String, u64, String)> {
        let mut out: Vec<(String, u64, String)> = self
            .shader_functions
            .iter()
            .map(|(uid, f)| (f.graph.name.clone(), *uid, f.rel.clone()))
            .collect();
        out.sort();
        out
    }

    /// Функции кадра (SG19): клоны .gsf для снапшота — резолвер кодогена.
    pub(crate) fn fn_frame_entries(&self) -> Vec<graphon_render::snapshot::SgFnGraph> {
        self.shader_functions
            .iter()
            .map(|(uid, f)| graphon_render::snapshot::SgFnGraph {
                uid: *uid,
                path: f.rel.clone(),
                graph: f.graph.clone(),
            })
            .collect()
    }

    /// Резолв цепочки .gsm (SG17b): подъём по parent до корневого графа,
    /// мердж оверрайдов «родитель заполняет только отсутствующее». None —
    /// uid не инстанс. Циклы и битые родители: warn + деградация к дефолтам
    /// (root_uid 0 → рендер дефолтной поверхности).
    pub fn resolve_material(&self, uid: u64) -> Option<crate::material_instance::ResolvedMaterial> {
        if let Some(hit) = self.material_resolve_cache.borrow().get(&uid) {
            return hit.clone();
        }
        let resolved = self.resolve_material_uncached(uid);
        self.material_resolve_cache
            .borrow_mut()
            .insert(uid, resolved.clone());
        resolved
    }

    fn resolve_material_uncached(
        &self,
        uid: u64,
    ) -> Option<crate::material_instance::ResolvedMaterial> {
        use crate::material_instance::ResolvedMaterial;
        if !self.material_instances.contains_key(&uid) {
            return None;
        }
        let mut merged = BTreeMap::new();
        let mut mat_merged = BTreeMap::new();
        let mut visited: Vec<u64> = vec![uid];
        let mut cur = uid;
        let root_uid = loop {
            let Some(inst) = self.material_instances.get(&cur) else {
                break cur;
            };
            // Ребёнок сильнее: поднимаемся вверх, родитель заполняет
            // только отсутствующие ключи.
            for (k, v) in &inst.params {
                merged.entry(k.clone()).or_insert_with(|| v.clone());
            }
            for (k, v) in &inst.material_params {
                mat_merged.entry(k.clone()).or_insert(*v);
            }
            let parent_uid = self.material_instance_parent_uid(inst);
            match parent_uid {
                Some(p) if visited.contains(&p) => {
                    log::warn!("материал-инстанс: цикл цепочки parent у uid {uid} — дефолты");
                    return Some(ResolvedMaterial {
                        root_uid: 0,
                        merged,
                        material_params: mat_merged,
                    });
                }
                Some(p) => {
                    visited.push(p);
                    cur = p;
                }
                None => {
                    log::warn!(
                        "материал-инстанс: родитель «{}» не резолвится (uid {uid}) — дефолты",
                        inst.parent.path
                    );
                    return Some(ResolvedMaterial {
                        root_uid: 0,
                        merged,
                        material_params: mat_merged,
                    });
                }
            }
        };
        Some(ResolvedMaterial {
            root_uid,
            merged,
            material_params: mat_merged,
        })
    }

    /// uid родителя .gsm: явный uid (если грузился) или путь через карты
    /// загруженных .gsm/.gsg, затем через реестр ассетов (uid ⇄ rel —
    /// переживает переименования и разные формы пути при загрузке).
    fn material_instance_parent_uid(
        &self,
        inst: &crate::material_instance::MaterialInstance,
    ) -> Option<u64> {
        if inst.parent.uid != 0 {
            // Явный uid: годится, если родитель действительно загружен
            // (.gsm или .gsg); иначе путь-фолбэк.
            if self.material_instances.contains_key(&inst.parent.uid)
                || self.shader_graphs.contains_key(&inst.parent.uid)
            {
                return Some(inst.parent.uid);
            }
        }
        let rel = graph_rel_key(&inst.parent.path);
        let by_gsm = self
            .material_instance_paths
            .iter()
            .find(|(_, p)| **p == rel)
            .map(|(u, _)| *u);
        by_gsm
            .or_else(|| self.shader_uid_of(&inst.parent.path))
            .or_else(|| {
                let uid = self.assets.uid_of(&rel)?;
                (self.shader_graphs.contains_key(&uid)
                    || self.material_instances.contains_key(&uid))
                .then_some(uid)
            })
    }

    /// Эффективный материал сущности (SG17b): если material.shader —
    /// инстанс, корневой граф + мердж цепочки, поверх — оверрайды сущности.
    /// Не инстанс — пара без изменений.
    pub fn effective_material(
        &self,
        shader_uid: u64,
        entity_params: &BTreeMap<String, SgParamValue>,
    ) -> (u64, BTreeMap<String, SgParamValue>) {
        match self.resolve_material(shader_uid) {
            Some(r) => {
                let mut merged = r.merged;
                for (k, v) in entity_params {
                    merged.insert(k.clone(), v.clone());
                }
                (r.root_uid, merged)
            }
            None => (shader_uid, entity_params.clone()),
        }
    }

    /// Эффективные значения материального набора кастомных параметров
    /// (42d): мерж цепочки .gsm (если material.shader — инстанс), поверх —
    /// оверрайд сущности/поверхности. Не инстанс — оверрайд без изменений.
    pub fn effective_material_params(
        &self,
        shader_uid: u64,
        entity_params: &BTreeMap<String, f32>,
    ) -> BTreeMap<String, f32> {
        match self.resolve_material(shader_uid) {
            Some(r) => {
                let mut merged = r.material_params;
                for (k, v) in entity_params {
                    merged.insert(k.clone(), *v);
                }
                merged
            }
            None => entity_params.clone(),
        }
    }

    /// Резолв материала-ассета (43): uid → снапшот поверхности. Шейдер
    /// резолвится по uid/пути (прогружен load_material_asset'ом), текстура —
    /// слой библиотеки, материальные значения — цепочка .gsm шейдера +
    /// custom_params ассета. Кэшируется до перезагрузки ассетов.
    pub(crate) fn resolve_material_asset(
        &self,
        uid: u64,
    ) -> Option<crate::world::ResolvedMaterialAsset> {
        if let Some(hit) = self.material_asset_cache.borrow().get(&uid) {
            return hit.clone();
        }
        let resolved = self.resolve_material_asset_uncached(uid);
        self.material_asset_cache
            .borrow_mut()
            .insert(uid, resolved.clone());
        resolved
    }

    fn resolve_material_asset_uncached(
        &self,
        uid: u64,
    ) -> Option<crate::world::ResolvedMaterialAsset> {
        use crate::world::ResolvedMaterialAsset;
        let mat = self.materials.get(&uid)?;
        // Шейдер ассета: явный uid (если действительно прогружен) или путь
        // через реестры — прецедент material_instance_parent_uid.
        let shader_uid = mat.shader.as_ref().and_then(|g| {
            if g.uid != 0
                && (self.shader_graphs.contains_key(&g.uid)
                    || self.material_instances.contains_key(&g.uid)
                    || self.shader_codes.contains_key(&g.uid))
            {
                return Some(g.uid);
            }
            self.shader_uid_of(&g.path)
                .or_else(|| self.material_instance_uid_of(&g.path))
                .or_else(|| self.shader_code_uid_of(&g.path))
        });
        // Шейдер назначен, но не резолвится (файл потерян/не собрался):
        // розовый дефолт вместо тихого PBR-факторов ассета — та же
        // конвенция, что у потерянного .gmat и потерянного шейдера объекта.
        let shader_lost = mat.shader.is_some() && shader_uid.is_none();
        // Материальные значения: цепочка .gsm шейдера сильнее дефолтов
        // layout'а, значения ассета — поверх цепочки.
        let mut material_params = BTreeMap::new();
        if let Some(s) = shader_uid {
            if let Some(r) = self.resolve_material(s) {
                for (k, v) in &r.material_params {
                    material_params.insert(k.clone(), *v);
                }
            }
        }
        for (k, v) in &mat.custom_params {
            material_params.insert(k.clone(), *v);
        }
        // Keywords: принудительный true для статических булевых параметров
        // корневого графа с совпавшими именами (аналог [Toggle] у Unity).
        // Инъекция прямо в sg_params резолва: extract мерджит эту карту как
        // обычные оверрайды, statics_key отличается автоматически — набор
        // keywords выбирает вариант пайплайнов без отдельной оси. Явное
        // значение в sg_params keyword перекрывает.
        let mut sg_params = mat.sg_params.clone();
        if !mat.keywords.is_empty() {
            let root_uid = shader_uid.and_then(|s| {
                if self.shader_graphs.contains_key(&s) {
                    Some(s)
                } else {
                    self.resolve_material(s)
                        .map(|r| r.root_uid)
                        .filter(|u| *u != 0)
                }
            });
            let mut matched = 0usize;
            if let Some(r) = root_uid {
                if let Some(g) = self.shader_graphs.get(&r) {
                    for p in &g.params {
                        if p.is_static
                            && mat.keywords.contains(&p.name)
                            && matches!(
                                p.default,
                                graphon_render::shader_graph::SgParamValue::Bool(_)
                            )
                        {
                            sg_params.insert(
                                p.name.clone(),
                                graphon_render::shader_graph::SgParamValue::Bool(true),
                            );
                            matched += 1;
                        }
                    }
                }
            }
            if matched != mat.keywords.len() {
                log::warn!(
                    "материал uid {uid}: {} keywords не совпали со стат-bool графа — игнорируются",
                    mat.keywords.len() - matched
                );
            }
        }
        let texture_layer = self.texture_layer(mat.texture.as_ref(), &self.textures);
        // Карты (44b): normal/MR — data-библиотека, emissive — цветная.
        let texture_normal_layer =
            self.texture_layer(mat.texture_normal.as_ref(), &self.textures_data);
        let texture_mr_layer = self.texture_layer(mat.texture_mr.as_ref(), &self.textures_data);
        let texture_emissive_layer =
            self.texture_layer(mat.texture_emissive.as_ref(), &self.textures);
        // Тесселяция: высота — data-библиотека (как normal/MR).
        let texture_height_layer =
            self.texture_layer(mat.texture_height.as_ref(), &self.textures_data);
        Some(ResolvedMaterialAsset {
            albedo: if shader_lost {
                graphon_render::snapshot::MaterialSnapshot::missing_asset().albedo
            } else {
                glam::Vec3::new(mat.albedo[0], mat.albedo[1], mat.albedo[2])
            },
            roughness: mat.roughness,
            metalness: mat.metalness,
            emissive: mat.emissive,
            checker: mat.checker,
            transmission: mat.transmission,
            sss_gain: mat.sss_gain,
            ior: mat.ior,
            texture_layer,
            texture_normal_layer,
            texture_mr_layer,
            texture_emissive_layer,
            texture_height_layer,
            tess: mat.tess,
            transparent: mat.transparent,
            alpha_cutoff: mat.alpha_cutoff,
            forward: mat.forward,
            alpha_hashed: mat.alpha_hashed,
            shader: shader_uid.unwrap_or(0),
            sg_params,
            material_params,
        })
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
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let graph =
            graphon_render::ShaderGraph::from_gsg_str(text).map_err(|e| format!("{path}: {e}"))?;
        self.shader_graphs.insert(uid, graph);
        self.shader_graph_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.material_resolve_cache.borrow_mut().clear();
        self.touch();
        let g = self.shader_graphs[&uid].clone();
        self.autoload_fn_deps(&g, path);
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

    /// uid загруженного .gsm по rel-пути (вотчер/браузер, SG17b).
    /// Чужие параметры инстанса (SG22j): оверрайды, которых нет у
    /// корневого графа цепочки — рантайм их не читает (layout uniform-
    /// страницы строится по параметрам корня). Пусто — валидно или корень
    /// не загружен (сравнивать нечем).
    pub fn unknown_instance_params(
        &self,
        inst: &crate::material_instance::MaterialInstance,
    ) -> Vec<String> {
        let Some(pu) = self.shader_uid_of(&inst.parent.path) else {
            return Vec::new();
        };
        let root = self
            .resolve_material(pu)
            .map(|r| if r.root_uid != 0 { r.root_uid } else { pu })
            .unwrap_or(pu);
        let Some(g) = self.shader_graphs.get(&root) else {
            return Vec::new();
        };
        inst.params
            .keys()
            .filter(|k| !g.params.iter().any(|p| &p.name == *k))
            .cloned()
            .collect()
    }

    pub fn material_instance_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.material_instance_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Обновить .gsm в мире из текста (undo/redo SG17c:
    /// Command::MaterialInstance) — по образцу store_shader_graph: диск
    /// пишет вызывающий, мир получает распарсенный ассет под тем же uid.
    pub fn store_material_instance(&mut self, path: &str, text: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::MaterialInstance)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let inst = crate::material_instance::MaterialInstance::from_gsm_str(text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.material_instances.insert(uid, inst);
        self.material_instance_paths
            .insert(uid, graph_rel_key(path));
        self.material_resolve_cache.borrow_mut().clear();
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        Ok(uid)
    }

    /// Обновить .gmat в мире из текста (undo/redo 43: Command::MaterialAsset)
    /// — по образцу store_material_instance: диск пишет вызывающий, мир
    /// получает распарсенный ассет под тем же uid.
    pub fn store_material_asset(&mut self, path: &str, text: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::Material)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let mat = crate::graphon_material::GraphonMaterial::from_gmat_str(text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.materials.insert(uid, mat);
        self.material_paths.insert(uid, graph_rel_key(path));
        self.material_resolve_cache.borrow_mut().clear();
        self.material_asset_cache.borrow_mut().clear();
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        Ok(uid)
    }

    /// Пост-цепочка из списка ключей (SG7c): загрузка + фильтр по классу.
    /// Ключи — «assets/shader_graphs/x.gsg» (как у текстур сцены).
    pub(crate) fn apply_post_chain(&mut self, keys: &[String]) {
        self.post_graph_uids.clear();
        self.post_sg_params.clear();
        for key in keys {
            // Инстанс пост-графа (SG17c-хвост): .gsm резолвится до корня,
            // мердж цепочки едет в оверрайды страницы. Два инстанса одного
            // корня в цепочке конфликтуют (карта по корню) — первый с
            // оверрайдами выигрывает, дубликат корня не пушится.
            if key.ends_with(".gsm") {
                match self
                    .load_material_instance(key)
                    .ok()
                    .and_then(|uid| self.resolve_material(uid))
                {
                    Some(resolved) if resolved.root_uid != 0 => {
                        let kind = self.shader_kind_of(resolved.root_uid);
                        if kind == Some(graphon_render::SgKind::Post) {
                            if !self.post_graph_uids.contains(&resolved.root_uid) {
                                self.post_graph_uids.push(resolved.root_uid);
                                self.post_sg_params
                                    .insert(resolved.root_uid, resolved.merged);
                            } else {
                                log::warn!("пост-инстанс «{key}»: корень уже в цепочке");
                            }
                        } else {
                            log::warn!("пост-инстанс «{key}»: корень — {kind:?}, пропущен");
                        }
                    }
                    _ => log::warn!("пост-инстанс «{key}»: не резолвится"),
                }
                continue;
            }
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
    pub fn set_post_sg_params(&mut self, uid: u64, params: BTreeMap<String, SgParamValue>) {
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
            // Стат-ключ инстанса — БЕЗ хэшей кастомных параметров: по нему
            // инстанс ищет вариант в рендере (регистрация тоже по чистому
            // стат-хэшу). Смена layout перестраивает варианты через хэш
            // варианта (layout_hash в ensure_surface_variants).
            let statics_key = graphon_render::ShaderGraph::static_hash_of(&statics);
            let dynamic: BTreeMap<String, SgParamValue> = overrides
                .iter()
                .filter(|(k, _)| baked.params.iter().any(|p| !p.is_static && &p.name == *k))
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
                        // Слой + data-флаг (44b + SG8): линейные карты
                        // (нормали/MR) живут в data-библиотеке, цветные — в
                        // sRGB; классификация та же, что у загрузки
                        // (is_data_map), иначе флаг и библиотека разъедутся.
                        let (page, missing, key) = graphon_render::shader_graph::params_page(
                            &baked,
                            &mut |p| {
                                let data = crate::texture_import::is_data_map(p);
                                let layer = if data {
                                    self.textures_data.id_of(p)
                                } else {
                                    self.textures.id_of(p)
                                }?;
                                Some((layer, data))
                            },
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
                        log::warn!("шейдер-граф: текстура «{p}» не найдена — маджента-шахматка");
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
    pub(crate) fn bake_graph(
        &self,
        g: &graphon_render::ShaderGraph,
    ) -> graphon_render::ShaderGraph {
        let mut baked = g.clone();
        let textures = self.textures.clone();
        let textures_data = self.textures_data.clone();
        // Окружение (SG26f): ленивый ensure в реестре мира (декод .exr/.hdr
        // при первом запекании; переполнение/ошибка — warn там же).
        let missing = graphon_render::shader_graph::bake_textures(
            &mut baked,
            &mut |p| textures.id_of(p),
            // SG46e: Normal-текстуры запекаются в DATA-библиотеку (линейный
            // массив карты нормалей).
            &mut |p| textures_data.id_of(p),
            &mut |p| self.sg_envs.borrow_mut().ensure(p),
        );
        if !missing.is_empty() {
            let mut warned = self.warned_sg_textures.borrow_mut();
            for p in missing {
                if warned.insert(p.clone()) {
                    log::warn!("шейдер-граф: текстура «{p}» не найдена — маджента-шахматка");
                }
            }
        }
        baked
    }

    /// Применим ли граф к инстансу: класс графа обязан совпадать с веткой
    /// рендера (Surface — непрозрачные, Glass — прозрачные) и быть загружен.
    pub(crate) fn graph_applies(&self, uid: u64, transparent: bool) -> bool {
        match self.shader_kind_of(uid) {
            // Свободный surface-граф (SG21e): контракт пинов + непрозрачный.
            Some(graphon_render::SgKind::Free) => {
                !transparent
                    && self
                        .shader_graphs
                        .get(&uid)
                        .is_some_and(graphon_render::shader_graph_universal::is_free_surface)
            }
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
            SgParamValue::Int(x) => buf.extend_from_slice(&x.0.to_le_bytes()),
            SgParamValue::Bool(b) => buf.push(*b as u8),
            SgParamValue::Vec2(c) => {
                for f in c {
                    buf.extend_from_slice(&f.to_bits().to_le_bytes());
                }
            }
            SgParamValue::Vec3(c) => {
                for f in c {
                    buf.extend_from_slice(&f.to_bits().to_le_bytes());
                }
            }
            SgParamValue::Color(c) => {
                for f in c {
                    buf.extend_from_slice(&f.to_bits().to_le_bytes());
                }
            }
            SgParamValue::Texture(t) => {
                buf.extend_from_slice(t.path.as_bytes());
                for f in t.tiling.iter().chain(t.offset.iter()) {
                    buf.extend_from_slice(&f.to_bits().to_le_bytes());
                }
            }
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

// ─── SG22d: свип оверрайдов параметров графа (Blackboard) ────────────────

/// Где в загруженном мире живут оверрайды одного параметра графа:
/// переименование/удаление параметра обязано переехать по всем местам,
/// иначе ключи молча перестают применяться (страница кадра фильтрует
/// оверрайды по именам params графа).
#[derive(Default, Debug)]
pub struct SgOverrideHits {
    /// Всего затронутых мест (включая рантайм-копию пост-стека).
    pub count: usize,
    /// rel-пути .gsm с ключом (цепочка корнем в этот граф).
    pub instances: Vec<String>,
    /// rel-пути .gmat с этим шейдером и ключом.
    pub materials: Vec<String>,
    /// Индексы объектов мира с ключом (материал объекта/поверхностей).
    pub objects: Vec<usize>,
    /// Рантайм-копия пост-оверрайда (post_sg_params[uid] — её пишет
    /// сохранение сцены, см. SceneData::from_world).
    pub post_runtime: bool,
}

impl World {
    /// Поиск оверрайдов параметра `name` у графа `uid` в загруженном мире.
    pub fn sg_param_override_hits(&self, uid: u64, name: &str) -> SgOverrideHits {
        let mut hits = SgOverrideHits::default();
        let Some(gkey) = self.shader_graph_paths.get(&uid).map(|r| graph_rel_key(r)) else {
            return hits;
        };
        let gkey = gkey.as_str();
        // .gsm-цепочки: оверрайды мержатся на корень.
        for (iuid, inst) in &self.material_instances {
            if inst.params.contains_key(name)
                && self
                    .resolve_material(*iuid)
                    .is_some_and(|r| r.root_uid == uid)
            {
                hits.count += 1;
                if let Some(rel) = self.material_instance_paths.get(iuid) {
                    hits.instances.push(rel.clone());
                }
            }
        }
        // .gmat: ключ в sg_params материала с этим шейдером.
        for (muid, mat) in &self.materials {
            if mat
                .shader
                .as_ref()
                .map(|g| graph_rel_key(&g.path))
                .as_deref()
                == Some(gkey)
                && mat.sg_params.contains_key(name)
            {
                hits.count += 1;
                if let Some(rel) = self.material_paths.get(muid) {
                    hits.materials.push(rel.clone());
                }
            }
        }
        // Объекты: материал объекта + оверрайды поверхностей (41b) поверх
        // того же графа. Сырой uid шейдера: .gsm резолвится до корня
        // цепочки, прямой .gsg — корень сам (семантика effective_material).
        for (i, wo) in self.instances.iter().enumerate() {
            let root = match self.resolve_material(wo.instance.material.shader) {
                Some(r) => r.root_uid,
                None => wo.instance.material.shader,
            };
            if root != uid {
                continue;
            }
            let hit = wo.instance.sg_params.contains_key(name)
                || wo
                    .instance
                    .surface_mats
                    .values()
                    .any(|sm| sm.sg_params.contains_key(name));
            if hit {
                hits.count += 1;
                hits.objects.push(i);
            }
        }
        if self
            .post_sg_params
            .get(&uid)
            .is_some_and(|m| m.contains_key(name))
        {
            hits.post_runtime = true;
            hits.count += 1;
        }
        hits
    }

    /// Переименовать ключ оверрайда во всех затронутых местах (SG22d):
    /// файлы .gsm/.gmat переписываются и перезагружаются, объекты и пост —
    /// в памяти мира (сцена сохранится обычным Ctrl+S). Возвращает число
    /// обновлённых мест. Undo правки .gsg свип не откатывает — он логируется.
    pub fn sg_param_rename_sweep(&mut self, uid: u64, old: &str, new: &str) -> usize {
        if old.is_empty() || new.is_empty() || old == new {
            return 0;
        }
        let hits = self.sg_param_override_hits(uid, old);
        if hits.count == 0 {
            return 0;
        }
        // .gsm: чтение → правка ключа → запись → перезагрузка мира.
        for rel in &hits.instances {
            let path = crate::gltf::resolve_asset_path(rel);
            let rewritten = std::fs::read_to_string(&path).ok().and_then(|text| {
                let mut inst =
                    crate::material_instance::MaterialInstance::from_gsm_str(&text).ok()?;
                let v = inst.params.remove(old)?;
                inst.params.insert(new.to_string(), v);
                inst.to_gsm_string().ok()
            });
            let Some(after) = rewritten else {
                log::warn!("свип: {rel} не переписан");
                continue;
            };
            if let Err(e) = std::fs::write(&path, &after) {
                log::warn!("свип: запись {rel}: {e}");
                continue;
            }
            if let Err(e) = self.load_material_instance(rel) {
                log::warn!("свип: перезагрузка {rel}: {e}");
            }
        }
        // .gmat — тот же цикл.
        for rel in &hits.materials {
            let path = crate::gltf::resolve_asset_path(rel);
            let rewritten = std::fs::read_to_string(&path).ok().and_then(|text| {
                let mut mat =
                    crate::graphon_material::GraphonMaterial::from_gmat_str(&text).ok()?;
                let v = mat.sg_params.remove(old)?;
                mat.sg_params.insert(new.to_string(), v);
                mat.to_gmat_string().ok()
            });
            let Some(after) = rewritten else {
                log::warn!("свип: {rel} не переписан");
                continue;
            };
            if let Err(e) = std::fs::write(&path, &after) {
                log::warn!("свип: запись {rel}: {e}");
                continue;
            }
            if let Err(e) = self.load_material_asset(rel) {
                log::warn!("свип: перезагрузка {rel}: {e}");
            }
        }
        // Объекты: материал + поверхности.
        for i in &hits.objects {
            let Some(wo) = self.instances.get_mut(*i) else {
                continue;
            };
            if let Some(v) = wo.instance.sg_params.remove(old) {
                wo.instance.sg_params.insert(new.to_string(), v);
            }
            for sm in wo.instance.surface_mats.values_mut() {
                if let Some(v) = sm.sg_params.remove(old) {
                    sm.sg_params.insert(new.to_string(), v);
                }
            }
        }
        if hits.post_runtime {
            if let Some(over) = self.post_sg_params.get_mut(&uid) {
                if let Some(v) = over.remove(old) {
                    over.insert(new.to_string(), v);
                }
            }
        }
        self.touch();
        log::info!(
            "переименование «{old}»→«{new}»: оверрайдов обновлено {} (.gsm {}, .gmat {}, объекты {}, пост {})",
            hits.count,
            hits.instances.len(),
            hits.materials.len(),
            hits.objects.len(),
            usize::from(hits.post_runtime)
        );
        hits.count
    }

    /// Удалить оверрайды параметра во всех затронутых местах (SG22d,
    /// удаление параметра в Blackboard). Возвращает число мест.
    pub fn sg_param_remove_sweep(&mut self, uid: u64, name: &str) -> usize {
        let hits = self.sg_param_override_hits(uid, name);
        if hits.count == 0 {
            return 0;
        }
        for rel in &hits.instances {
            let path = crate::gltf::resolve_asset_path(rel);
            let rewritten = std::fs::read_to_string(&path).ok().and_then(|text| {
                let mut inst =
                    crate::material_instance::MaterialInstance::from_gsm_str(&text).ok()?;
                inst.params.remove(name)?;
                inst.to_gsm_string().ok()
            });
            if let Some(after) = rewritten {
                if let Err(e) = std::fs::write(&path, &after) {
                    log::warn!("свип: запись {rel}: {e}");
                    continue;
                }
                if let Err(e) = self.load_material_instance(rel) {
                    log::warn!("свип: перезагрузка {rel}: {e}");
                }
            }
        }
        for rel in &hits.materials {
            let path = crate::gltf::resolve_asset_path(rel);
            let rewritten = std::fs::read_to_string(&path).ok().and_then(|text| {
                let mut mat =
                    crate::graphon_material::GraphonMaterial::from_gmat_str(&text).ok()?;
                mat.sg_params.remove(name)?;
                mat.to_gmat_string().ok()
            });
            if let Some(after) = rewritten {
                if let Err(e) = std::fs::write(&path, &after) {
                    log::warn!("свип: запись {rel}: {e}");
                    continue;
                }
                if let Err(e) = self.load_material_asset(rel) {
                    log::warn!("свип: перезагрузка {rel}: {e}");
                }
            }
        }
        for i in &hits.objects {
            let Some(wo) = self.instances.get_mut(*i) else {
                continue;
            };
            wo.instance.sg_params.remove(name);
            for sm in wo.instance.surface_mats.values_mut() {
                sm.sg_params.remove(name);
            }
        }
        if hits.post_runtime {
            if let Some(over) = self.post_sg_params.get_mut(&uid) {
                over.remove(name);
            }
        }
        self.touch();
        log::info!("удаление «{name}»: оверрайдов снято {}", hits.count);
        hits.count
    }
}

#[cfg(test)]
mod sg16_tests {
    use super::*;
    use crate::asset_ids::AssetRegistry;
    use crate::scene::SceneData;

    /// Временный каталог с .gsg-графом и набором .gsm (SG17b): корневой
    /// граф с одним скалярным параметром `tint` (дефолт 0.5) + узел
    /// albedo→output; .gsm пишутся вызывающим в тот же каталог.
    struct TempInst {
        root: std::path::PathBuf,
        gsg: String,
    }

    impl TempInst {
        fn new(tag: &str) -> Self {
            use graphon_render::shader_graph::{SgNodeKind, SgParam, SgParamValue};
            let root =
                std::env::temp_dir().join(format!("graphon_sg17_{}_{}", tag, std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let mut g = graphon_render::ShaderGraph::new_surface("корень");
            g.params.push(SgParam {
                name: "tint".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            });
            g.nodes.push(graphon_render::SgNode::new(
                2,
                [120.0, 40.0],
                SgNodeKind::ObjectAlbedo,
            ));
            g.edges.push(graphon_render::shader_graph::SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            });
            let gsg_path = root.join("root.gsg");
            std::fs::write(&gsg_path, g.to_gsg_string().unwrap()).unwrap();
            let gsg = gsg_path.to_string_lossy().replace('\\', "/");
            Self { root, gsg }
        }

        /// Записать .gsm в каталог (путь — строкой с «/»).
        fn write(&self, name: &str, inst: &crate::material_instance::MaterialInstance) -> String {
            let path = self.root.join(name);
            std::fs::write(&path, inst.to_gsm_string().unwrap()).unwrap();
            path.to_string_lossy().replace('\\', "/")
        }
    }

    impl Drop for TempInst {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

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
        assert_eq!(
            world.shader_kind_of(uid),
            Some(graphon_render::SgKind::Surface)
        );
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

    /// Переименование .gsg не ломает .gmat на свежей сессии: ссылка
    /// материала хранит uid, реестр ассетов знает актуальный путь —
    /// шейдер прогружается под прежним uid, резолв не падает в розовый
    /// «missing shader» (до фикса протухший путь в .gmat + незагруженный
    /// граф давали shader_lost).
    #[test]
    fn gmat_shader_survives_shader_rename() {
        let t = TempInst::new("gmat_rename"); // root.gsg + root.gsg.meta (uid)
        let mut world = empty_world();
        let uid = world.load_shader_graph(&t.gsg).expect("граф загружен");

        // .gmat со ссылкой на граф.
        let mut mat = crate::graphon_material::GraphonMaterial::new("мат");
        mat.albedo = [0.2, 0.4, 0.6];
        mat.shader = Some(GesRef {
            uid,
            path: t.gsg.clone(),
        });
        let gmat_path = t.root.join("m.gmat");
        std::fs::write(&gmat_path, mat.to_gmat_string().unwrap()).unwrap();
        let gmat_abs = gmat_path.to_string_lossy().replace('\\', "/");
        let mat_uid = world.load_material_asset(&gmat_abs).unwrap();

        // Переименование в браузере: файл + .meta едут вместе — uid тот же.
        let renamed = t.root.join("renamed.gsg");
        std::fs::rename(t.root.join("root.gsg"), &renamed).unwrap();
        std::fs::rename(
            t.root.join("root.gsg.meta"),
            t.root.join("renamed.gsg.meta"),
        )
        .unwrap();

        // «Свежая сессия»: граф выгружен из мира, реестр знает новый путь.
        world.shader_graphs.remove(&uid);
        world.shader_graph_paths.remove(&uid);
        world
            .assets
            .insert_test(uid, renamed.to_string_lossy().replace('\\', "/"));

        // Перезагрузка .gmat (вотчер/загрузка сцены): путь в .gmat протух,
        // но прогрузка шейдера идёт по uid из реестра.
        assert_eq!(
            world.load_material_asset(&gmat_abs).unwrap(),
            mat_uid,
            "uid .gmat стабилен"
        );
        assert!(
            world.shader_graphs.contains_key(&uid),
            "граф загружен под прежним uid"
        );
        let resolved = world
            .resolve_material_asset(mat_uid)
            .expect("материал резолвится");
        assert_eq!(
            resolved.albedo,
            glam::Vec3::new(0.2, 0.4, 0.6),
            "не розовый «missing shader»"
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

    /// Keywords (.gmat, аналог [Toggle]/multi_compile): имена статических
    /// булевых параметров графа форсятся в true на резолве; набор keywords
    /// даёт свой вариант пайплайнов (statics_key отличается без отдельной
    /// оси). Чужие имена (динамический параметр, отсутствующий статик)
    /// в sg_params резолва не попадают — страница не засоряется.
    #[test]
    fn gmat_keywords_force_static_bool_into_variant_axis() {
        use graphon_render::shader_graph::{SgNodeKind, SgParam, SgParamValue};
        let t = TempInst::new("kw_axis"); // песочница + root.gsg (перезапишем)
        let mut g = graphon_render::ShaderGraph::new_surface("kw");
        g.params.push(SgParam {
            name: "use_detail".into(),
            default: SgParamValue::Bool(false),
            is_static: true,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
        g.params.push(SgParam {
            name: "tint".into(),
            default: SgParamValue::Scalar(0.5),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
        g.nodes.push(graphon_render::SgNode::new(
            2,
            [120.0, 40.0],
            SgNodeKind::ObjectAlbedo,
        ));
        g.edges.push(graphon_render::shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        std::fs::write(t.root.join("root.gsg"), g.to_gsg_string().unwrap()).unwrap();

        let mut world = empty_world();
        let uid = world.load_shader_graph(&t.gsg).expect("граф загружен");
        let write_mat = |world: &mut World, stem: &str, keywords: &[&str]| {
            let mut m = crate::graphon_material::GraphonMaterial::new(stem);
            m.shader = Some(GesRef {
                uid,
                path: t.gsg.clone(),
            });
            for k in keywords {
                m.keywords.insert((*k).to_string());
            }
            let p = t.root.join(format!("{stem}.gmat"));
            std::fs::write(&p, m.to_gmat_string().unwrap()).unwrap();
            let abs = p.to_string_lossy().replace('\\', "/");
            world.load_material_asset(&abs).unwrap()
        };
        let plain_uid = write_mat(&mut world, "plain", &[]);
        let kw_uid = write_mat(&mut world, "kw", &["use_detail", "tint", "no_such_param"]);

        let r_plain = world
            .resolve_material_asset(plain_uid)
            .expect("plain резолвится");
        assert_eq!(
            r_plain.sg_params.get("use_detail"),
            None,
            "без keywords статик не трогаем"
        );
        let r_kw = world.resolve_material_asset(kw_uid).expect("kw резолвится");
        assert_eq!(
            r_kw.sg_params.get("use_detail"),
            Some(&SgParamValue::Bool(true)),
            "keyword форсит стат-bool в true"
        );
        assert!(
            !r_kw.sg_params.contains_key("tint") && !r_kw.sg_params.contains_key("no_such_param"),
            "чужие keywords в карту не попадают: страница и мерж не засоряются"
        );

        // Ось вариантов: одинаковый граф, разные keyword-наборы — разные
        // стат-ключи записей кадра (точка входа регистрации вариантов).
        let e_plain = world.sg_frame_entries(std::iter::once((uid, r_plain.sg_params)));
        let e_kw = world.sg_frame_entries(std::iter::once((uid, r_kw.sg_params)));
        assert_eq!(
            e_plain[0].statics.get("use_detail"),
            Some(&SgParamValue::Bool(false))
        );
        assert_eq!(
            e_kw[0].statics.get("use_detail"),
            Some(&SgParamValue::Bool(true))
        );
        let key_of = |e: &graphon_render::SgFrameGraph| {
            graphon_render::ShaderGraph::static_hash_of(&e.statics)
        };
        assert_ne!(
            key_of(&e_plain[0]),
            key_of(&e_kw[0]),
            "keywords разводят варианты пайплайнов"
        );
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
        assert_eq!(
            world.shader_code_uid_of(&post.path),
            Some(world.post_graph_uids[0])
        );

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
        assert_eq!(
            world.shader_codes[&uid].kind,
            graphon_render::SgKind::Surface
        );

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
        assert!(
            world.reimport_asset_in(&t.root, &t.path).is_err(),
            "битая правка — Err"
        );
        assert_eq!(
            world.shader_codes[&uid].kind,
            graphon_render::SgKind::Glass,
            "старый ассет не затёрт"
        );
    }

    // ── Материалы-инстансы .gsm (SG17b) ─────────────────────────────────

    use crate::material_instance::MaterialInstance;

    /// Цепочка .gsm: резолв до корневого графа, мердж «родитель заполняет
    /// отсутствующее», оверрайды сущности поверх цепочки.
    #[test]
    fn material_instance_chain_resolves_and_merges() {
        let t = TempInst::new("chain");
        let mut world = empty_world();
        let root = world.load_shader_graph(&t.gsg).expect("корневой .gsg");

        let mut mid = MaterialInstance::new("mid", 0, &t.gsg);
        mid.params.insert("tint".into(), SgParamValue::Scalar(0.8));
        mid.params.insert("rough".into(), SgParamValue::Scalar(0.2));
        mid.material_params.insert("mat_g".into(), 0.4);
        let mid_path = t.write("mid.gsm", &mid);

        let mut leaf = MaterialInstance::new("leaf", 0, &mid_path);
        leaf.params
            .insert("rough".into(), SgParamValue::Scalar(0.9));
        // 42d: материальные значения мержатся по той же цепочке.
        leaf.material_params.insert("mat_g".into(), 0.8);
        leaf.material_params.insert("heat".into(), -2.0);
        let leaf_path = t.write("leaf.gsm", &leaf);

        let mid_uid = world.load_material_instance(&mid_path).unwrap();
        let leaf_uid = world.load_material_instance(&leaf_path).unwrap();
        assert_ne!(mid_uid, root);
        assert_ne!(leaf_uid, mid_uid);

        // Резолв листа: корень — .gsg, мердж — mid поверх root, leaf поверх mid.
        let r = world.resolve_material(leaf_uid).expect("лист — инстанс");
        assert_eq!(r.root_uid, root);
        assert_eq!(
            r.merged.get("tint"),
            Some(&SgParamValue::Scalar(0.8)),
            "tint от mid (у root 0.5)"
        );
        assert_eq!(
            r.merged.get("rough"),
            Some(&SgParamValue::Scalar(0.9)),
            "rough от leaf"
        );

        // Оверрайды сущности поверх цепочки.
        let mut entity = BTreeMap::new();
        entity.insert("tint".into(), SgParamValue::Scalar(1.0));
        let (uid, eff) = world.effective_material(leaf_uid, &entity);
        assert_eq!(uid, root);
        assert_eq!(eff.get("tint"), Some(&SgParamValue::Scalar(1.0)));
        assert_eq!(eff.get("rough"), Some(&SgParamValue::Scalar(0.9)));

        // Значения материального набора (42d): цепочка в резолве, оверрайд
        // сущности сильнее; у не-инстанса — оверрайд без изменений.
        assert_eq!(
            r.material_params.get("mat_g"),
            Some(&0.8),
            "mat_g от leaf (у mid 0.4)"
        );
        assert_eq!(r.material_params.get("heat"), Some(&-2.0));
        let mut vals = BTreeMap::new();
        vals.insert("mat_g".into(), 1.2f32);
        let merged = world.effective_material_params(leaf_uid, &vals);
        assert_eq!(merged.get("mat_g"), Some(&1.2));
        assert_eq!(merged.get("heat"), Some(&-2.0), "хвост цепочки сохранён");
        assert!(world
            .effective_material_params(root, &BTreeMap::new())
            .is_empty());

        // Не-инстанс проходит без изменений.
        let (uid, eff) = world.effective_material(root, &BTreeMap::new());
        assert_eq!(uid, root);
        assert!(eff.is_empty());
    }

    /// SG17c-хвост: .gsm в пост-цепочке и compute-стеке резолвится до
    /// корня, мердж цепочки едет в оверрайды страницы; чужой класс корня
    /// пропускается.
    #[test]
    fn chains_accept_gsm_instances() {
        use graphon_render::shader_graph::{SgParam, SgParamValue};
        let mk_root = |root: &std::path::Path, name: &str, kind: graphon_render::SgKind| {
            let mut g = graphon_render::ShaderGraph::code_shell(kind);
            g.name = name.into();
            g.params.push(SgParam {
                name: "tint".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            });
            let p = root.join(format!("{name}.gsg"));
            std::fs::write(&p, g.to_gsg_string().unwrap()).unwrap();
            p.to_string_lossy().replace('\\', "/")
        };
        let root = std::env::temp_dir().join(format!(
            // Префикс уникален относительно тегов TempInst («chain» занят
            // тестом material_instances_chain_merge — параллельный прогон
            // ловил его remove_dir_all в Drop: os error 5/2 на свежих файлах).
            "graphon_sg17_chainacc_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let post = mk_root(&root, "post_root", graphon_render::SgKind::Post);
        let compute = mk_root(&root, "compute_root", graphon_render::SgKind::Compute);
        let surface = mk_root(&root, "surface_root", graphon_render::SgKind::Surface);
        let write_inst = |name: &str, parent: &str| {
            let inst = MaterialInstance::new(name, 0, parent);
            let p = root.join(format!("{name}.gsm"));
            std::fs::write(&p, inst.to_gsm_string().unwrap()).unwrap();
            let mut inst = inst;
            inst.params.insert("tint".into(), SgParamValue::Scalar(0.9));
            std::fs::write(&p, inst.to_gsm_string().unwrap()).unwrap();
            p.to_string_lossy().replace('\\', "/")
        };
        let post_inst = write_inst("post_inst", &post);
        let compute_inst = write_inst("compute_inst", &compute);
        let surface_inst = write_inst("surface_inst", &surface);

        let mut world = empty_world();
        let post_uid = world.load_shader_graph(&post).unwrap();
        let compute_uid = world.load_shader_graph(&compute).unwrap();

        world.apply_post_chain(&[post_inst.clone(), surface_inst.clone()]);
        assert_eq!(world.post_graph_uids, vec![post_uid], "инстанс → корень");
        assert_eq!(
            world
                .post_sg_params
                .get(&post_uid)
                .and_then(|m| m.get("tint")),
            Some(&SgParamValue::Scalar(0.9)),
            "мердж инстанса — в оверрайды страницы"
        );

        world.apply_compute_stack(&[compute_inst.clone(), surface_inst.clone()]);
        assert_eq!(world.compute_graph_uids, vec![compute_uid]);
        assert_eq!(
            world
                .compute_sg_params
                .get(&compute_uid)
                .and_then(|m| m.get("tint")),
            Some(&SgParamValue::Scalar(0.9))
        );

        // Чужой класс корня — пропуск: поверхностный .gsm не попадает никуда.
        world.apply_post_chain(&[surface_inst]);
        assert!(world.post_graph_uids.is_empty());
    }

    /// SG22d: свип оверрайдов при переименовании/удалении параметра —
    /// .gsm/.gmat переписываются на диске и перезагружаются, оверрайд
    /// объекта и пост-стека переезжают в памяти; несуществующее имя — 0.
    #[test]
    fn sg22_param_rename_sweep_moves_overrides() {
        let t = TempInst::new("sweep"); // .gsg с параметром «tint»
        let mut world = empty_world();
        let root = world.load_shader_graph(&t.gsg).expect("корневой .gsg");

        // .gsm с оверрайдом tint.
        let mut inst = MaterialInstance::new("leaf", 0, &t.gsg);
        inst.params.insert("tint".into(), SgParamValue::Scalar(0.8));
        let inst_path = t.write("leaf.gsm", &inst);
        let inst_uid = world.load_material_instance(&inst_path).unwrap();

        // .gmat с этим шейдером и оверрайдом tint.
        let mut mat = crate::graphon_material::GraphonMaterial::new("мат");
        mat.shader = Some(GesRef {
            uid: root,
            path: t.gsg.clone(),
        });
        mat.sg_params
            .insert("tint".into(), SgParamValue::Scalar(0.3));
        let gmat_path = t.root.join("m.gmat").to_string_lossy().replace('\\', "/");
        std::fs::write(&gmat_path, mat.to_gmat_string().unwrap()).unwrap();
        let mat_uid = world.load_material_asset(&gmat_path).unwrap();

        // Объект (материал графа + оверрайд) и пост-оверрайд.
        world.assign_shader_graph(0, root);
        world.set_instance_sg_params(
            0,
            [("tint".to_string(), SgParamValue::Scalar(0.9))]
                .into_iter()
                .collect(),
        );
        world.post_sg_params.insert(
            root,
            [("tint".to_string(), SgParamValue::Scalar(0.1))]
                .into_iter()
                .collect(),
        );

        // Хитсы: .gsm + .gmat + объект + пост.
        let hits = world.sg_param_override_hits(root, "tint");
        assert_eq!(hits.count, 4, "{hits:?}");
        assert_eq!(hits.instances, vec![inst_path.clone()]);
        assert_eq!(hits.materials, vec![gmat_path.clone()]);
        assert_eq!(hits.objects, vec![0]);
        assert!(hits.post_runtime);

        // Несуществующее имя — ноль везде.
        assert_eq!(world.sg_param_override_hits(root, "нет").count, 0);
        assert_eq!(world.sg_param_rename_sweep(root, "нет", "x"), 0);

        // Свип переименования: все четыре места переехали.
        assert_eq!(world.sg_param_rename_sweep(root, "tint", "оттенок"), 4);
        let r = world.resolve_material(inst_uid).expect("инстанс жив");
        assert_eq!(r.merged.get("оттенок"), Some(&SgParamValue::Scalar(0.8)));
        assert!(r.merged.get("tint").is_none(), "старый ключ ушёл из мерджа");
        let m = world.materials.get(&mat_uid).unwrap();
        assert!(m.sg_params.contains_key("оттенок"));
        let on_disk = std::fs::read_to_string(crate::gltf::resolve_asset_path(&gmat_path)).unwrap();
        assert!(on_disk.contains("оттенок"), ".gmat переписан на диске");
        assert_eq!(
            world.instances[0].instance.sg_params.get("оттенок"),
            Some(&SgParamValue::Scalar(0.9))
        );
        assert_eq!(
            world.post_sg_params[&root].get("оттенок"),
            Some(&SgParamValue::Scalar(0.1))
        );
        assert_eq!(world.sg_param_override_hits(root, "tint").count, 0);
        assert_eq!(world.sg_param_override_hits(root, "оттенок").count, 4);

        // Свип удаления: оверрайды сняты во всех местах.
        assert_eq!(world.sg_param_remove_sweep(root, "оттенок"), 4);
        assert_eq!(world.sg_param_override_hits(root, "оттенок").count, 0);
        assert!(world
            .resolve_material(inst_uid)
            .unwrap()
            .merged
            .get("оттенок")
            .is_none());
        assert!(world.instances[0]
            .instance
            .sg_params
            .get("оттенок")
            .is_none());
        assert!(world.post_sg_params[&root].get("оттенок").is_none());
    }

    /// Цикл цепочки и битый родитель: деградация к дефолтам (root 0),
    /// не паника и не вечный цикл.
    #[test]
    fn material_instance_cycle_and_missing_parent_degrade() {
        let t = TempInst::new("cycle");
        let mut world = empty_world();

        let a = MaterialInstance::new("a", 0, "b.gsm");
        let b = MaterialInstance::new("b", 0, "a.gsm");
        let a_path = t.write("a.gsm", &a);
        let b_path = t.write("b.gsm", &b);
        let au = world.load_material_instance(&a_path).unwrap();
        world.load_material_instance(&b_path).unwrap();
        let r = world.resolve_material(au).expect("a — инстанс");
        assert_eq!(r.root_uid, 0, "цикл — дефолтная поверхность");

        let orphan = MaterialInstance::new("x", 0, "нет_такого.gsg");
        let op = t.write("orphan.gsm", &orphan);
        let ou = world.load_material_instance(&op).unwrap();
        let r = world.resolve_material(ou).expect("orphan — инстанс");
        assert_eq!(r.root_uid, 0, "битый родитель — дефолтная поверхность");
    }

    /// Extract end-to-end: материал-инстанс на сущности — в снапшот едет
    /// корневой граф, ключ страницы — от мерджа цепочки + оверрайдов.
    #[test]
    fn material_instance_flows_to_extract() {
        let t = TempInst::new("extr");
        let mut world = empty_world();
        let root = world.load_shader_graph(&t.gsg).unwrap();
        let mut inst = MaterialInstance::new("инстанс", 0, &t.gsg);
        inst.params.insert("tint".into(), SgParamValue::Scalar(0.9));
        let ip = t.write("inst.gsm", &inst);
        let iu = world.load_material_instance(&ip).unwrap();

        world.instances[0].instance.material.shader = iu;
        // Оверрайд сущности — различает страницы при равной цепочке.
        world.instances[0]
            .instance
            .sg_params
            .insert("tint".into(), SgParamValue::Scalar(0.3));
        // Поверхностный слот (41b): оверрайд поверхности главенствует —
        // назначение едет ему (тем же значением).
        let sm = world.instances[0]
            .instance
            .surface_mats
            .get_mut(&0)
            .expect("поверхность материализована при загрузке сцены");
        sm.material.shader = iu;
        sm.sg_params
            .insert("tint".into(), SgParamValue::Scalar(0.3));

        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        let m = &snap.instances[0].material;
        assert_eq!(m.shader, root, "в снапшоте — корневой граф");
        assert_ne!(m.sg_params_key, 0, "страница мерджа назначена");

        // Записи кадра: одна surface-запись с корневым uid.
        let entries = &snap.surface_graphs;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].uid, root, "uid корня в кадре");
    }

    /// Реимпорт вотчера: правка .gsm на диске обновляет мердж под тем же
    /// uid (кэш резолва сброшен).
    #[test]
    fn watcher_reimport_updates_material_instance() {
        let t = TempInst::new("watch_gsm");
        let mut world = empty_world();
        let mut inst = MaterialInstance::new("i", 0, &t.gsg);
        inst.params.insert("tint".into(), SgParamValue::Scalar(0.1));
        let ip = t.write("i.gsm", &inst);
        let uid = world.load_material_instance(&ip).unwrap();
        assert_eq!(
            world.resolve_material(uid).unwrap().merged.get("tint"),
            Some(&SgParamValue::Scalar(0.1))
        );

        inst.params.insert("tint".into(), SgParamValue::Scalar(0.6));
        std::fs::write(t.root.join("i.gsm"), inst.to_gsm_string().unwrap()).unwrap();
        world
            .reimport_asset_in(&t.root, &ip)
            .expect("реимпорт .gsm");
        assert_eq!(
            world.resolve_material(uid).unwrap().merged.get("tint"),
            Some(&SgParamValue::Scalar(0.6)),
            "мердж перечитан, uid тот же"
        );
        assert_eq!(world.material_instance_uid_of(&ip), Some(uid));
    }

    /// 42a/42b: layout «Мира» едет в кадр — имена/типы/порядок слов и
    /// дефолты ОБОИХ наборов; хэш layout различает наборы (ключ варианта,
    /// смена = пересборка).
    #[test]
    fn custom_params_surface_frame_and_hash() {
        use crate::world::{CustomParam, ParamKind};
        use graphon_render::shader_graph::SgCustomKind;
        let mut world = World::new();
        world.custom_params.surface = vec![
            CustomParam {
                name: "wipe".into(),
                kind: ParamKind::F32,
                default: 0.75,
            },
            CustomParam {
                name: "count".into(),
                kind: ParamKind::I32,
                default: -3.0,
            },
        ];
        world.custom_params.material = vec![CustomParam {
            name: "mat_g".into(),
            kind: ParamKind::F32,
            default: 0.6,
        }];
        let frame = world.custom_params_frame();
        assert_eq!(frame.layout.surface.len(), 2);
        assert_eq!(frame.layout.material.len(), 1);
        assert_eq!(frame.layout.material[0].name, "mat_g");
        assert_eq!(frame.surface_defaults, vec![0.75, -3.0]);
        assert_eq!(frame.material_defaults, vec![0.6]);
        // Слова: built-in vec4, wipe — слово 4, count — слово 5; материальный
        // набор нумеруется с того же built-in vec4 своего буфера.
        assert_eq!(
            frame.layout.word_of("wipe", true),
            Some((4, SgCustomKind::F32))
        );
        assert_eq!(
            frame.layout.word_of("count", true),
            Some((5, SgCustomKind::I32))
        );
        assert_eq!(
            frame.layout.word_of("mat_g", false),
            Some((4, SgCustomKind::F32))
        );
        assert_eq!(
            frame.layout.word_of("wipe", false),
            None,
            "наборы независимы"
        );
        // Блоки: surface 6 слов → 32 Б, material 5 слов → тоже 32 Б (кратность).
        assert_eq!(frame.layout.block_rows_of(true), 2);
        assert_eq!(frame.layout.block_bytes_of(true), 32);
        assert_eq!(frame.block_bytes_of(false), 32);
        // Хэш различает наборы; пустой layout стабилен.
        let with_wipe = world.custom_params_hash(true);
        let with_mat = world.custom_params_hash(false);
        world.custom_params.surface.remove(0);
        assert_ne!(world.custom_params_hash(true), with_wipe);
        assert_eq!(
            world.custom_params_hash(false),
            with_mat,
            "наборы независимы"
        );
        let empty = World::new();
        assert_eq!(
            empty.custom_params_hash(true),
            empty.custom_params_hash(true)
        );
        assert_eq!(
            empty.custom_params_hash(false),
            empty.custom_params_hash(false)
        );
    }

    /// 42c: extract мержит дефолты layout'а с оверрайдами surface_params
    /// инстансов в плоский массив слов (выровнен по снапшотам).
    #[test]
    fn extract_merges_surface_param_overrides() {
        use crate::world::{CustomParam, ParamKind, WorldObject};
        use graphon_render::mesh::MeshId;
        let mut world = World::new();
        world.instances.clear();
        world.custom_params.surface = vec![CustomParam {
            name: "wipe".into(),
            kind: ParamKind::F32,
            default: 0.75,
        }];
        type ParamMap = std::collections::BTreeMap<u32, std::collections::BTreeMap<String, f32>>;
        let mk_object = |id: u64, params: ParamMap| WorldObject {
            grass: None,
            scatter: None,
            id,
            name: "объект".into(),
            parent: None,
            tags: Vec::new(),
            layer: 0,
            local: glam::Mat4::IDENTITY,
            instance: crate::world::MeshInstance {
                lod_override: None,
                mesh: MeshId::CUBE,
                transform: glam::Mat4::IDENTITY,
                prev_transform: glam::Mat4::IDENTITY,
                material: Default::default(),
                transparent: false,
                cast_shadows: true,
                sg_params: Default::default(),
                material_params: Default::default(),
                material_asset: 0,
                surface_mats: Default::default(),
                surface_params: params,
                morph_weights: Vec::new(),
            },
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            enabled: true,

            canvas: None,
        };
        // Первый — с оверрайдом, второй — на дефолте.
        let mut overrides = std::collections::BTreeMap::new();
        let mut wipe = std::collections::BTreeMap::new();
        wipe.insert("wipe".to_string(), 0.9f32);
        overrides.insert(0, wipe);
        world
            .instances
            .push(mk_object(crate::scene::new_scene_id(), overrides));
        world
            .instances
            .push(mk_object(crate::scene::new_scene_id(), Default::default()));
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        // Два снапшота × один параметр; первый — оверрайд, второй — дефолт.
        assert_eq!(snap.custom_params.surface_values.len(), 2);
        assert_eq!(snap.custom_params.surface_values[0], 0.9f32.to_bits());
        assert_eq!(snap.custom_params.surface_values[1], 0.75f32.to_bits());
        // Секционные оверрайды: поверхность 1 берёт своё значение.
        let mut second_overrides = std::collections::BTreeMap::new();
        second_overrides.insert(0, [("wipe".to_string(), 0.1f32)].into_iter().collect());
        second_overrides.insert(1, [("wipe".to_string(), 0.3f32)].into_iter().collect());
        world.instances[1].instance.surface_mats.insert(
            1,
            crate::world::SurfaceMat {
                material: Default::default(),
                sg_params: Default::default(),
                material_asset: 0,
                material_params: Default::default(),
                transparent: false,
            },
        );
        world.instances[1].instance.surface_params = second_overrides;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        // У меша одна поверхность — секционности нет; проверяем суррогат
        // surface_mats[1]: снапшот по-прежнему section 0, значения — его.
        assert_eq!(snap.custom_params.surface_values[1], 0.1f32.to_bits());
    }

    /// 42d: extract мержит значения материального набора — приоритет
    /// дефолты layout'а < цепочка .gsm < оверрайд объекта; секция с
    /// оверрайдом SurfaceMat берёт значения своего материала.
    #[test]
    fn extract_merges_material_param_values() {
        use crate::world::{CustomParam, ParamKind, WorldObject};
        use graphon_render::mesh::MeshId;
        let t = TempInst::new("matval");
        let mut world = empty_world();
        world.instances.clear();
        world.custom_params.material = vec![CustomParam {
            name: "mat_g".into(),
            kind: ParamKind::F32,
            default: 0.6,
        }];
        // Инстанс с материальным значением в цепочке.
        let mut inst = MaterialInstance::new("инстанс", 0, &t.gsg);
        inst.material_params.insert("mat_g".into(), 0.4);
        let ip = t.write("inst.gsm", &inst);
        let iu = world.load_material_instance(&ip).unwrap();

        let mk_object =
            |id: u64,
             mesh: MeshId,
             shader: u64,
             mat_params: std::collections::BTreeMap<String, f32>| WorldObject {
                grass: None,
                scatter: None,
                id,
                name: "объект".into(),
                parent: None,
                tags: Vec::new(),
                layer: 0,
                local: glam::Mat4::IDENTITY,
                instance: crate::world::MeshInstance {
                    lod_override: None,
                    mesh,
                    transform: glam::Mat4::IDENTITY,
                    prev_transform: glam::Mat4::IDENTITY,
                    material: graphon_render::snapshot::MaterialSnapshot {
                        shader,
                        ..Default::default()
                    },
                    transparent: false,
                    cast_shadows: true,
                    sg_params: Default::default(),
                    material_params: mat_params,
                    material_asset: 0,
                    surface_mats: Default::default(),
                    surface_params: Default::default(),
                    morph_weights: Vec::new(),
                },
                physics: None,
                ragdoll: false,
                behavior_graph: Vec::new(),
                script_params: Default::default(),
                enabled: true,

                canvas: None,
            };
        // Двухсекционный меш: секция 1 несёт оверрайд SurfaceMat.
        let cpu = graphon_render::mesh::CpuMesh {
            vertices: (0..8)
                .map(|i| {
                    graphon_render::mesh::with_color(
                        [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                        graphon_render::mesh::VERTEX_COLOR_WHITE,
                    )
                })
                .collect(),
            indices: (0..12).collect(),
        };
        let surfaces = vec![
            graphon_render::mesh::MeshSurface {
                name: "a".into(),
                first_index: 0,
                index_count: 6,
            },
            graphon_render::mesh::MeshSurface {
                name: "b".into(),
                first_index: 6,
                index_count: 6,
            },
        ];
        let two = std::sync::Arc::make_mut(&mut world.meshes).push_full(
            "тест-материальные".into(),
            graphon_render::mesh::LoadedMesh {
                cpu,
                skin: None,
                morphs: None,
                bvh: None,
                surfaces,
                lods: Vec::new(),
                cols: Vec::new(),
            },
        );
        // 1: цепочка .gsm без оверрайда → 0.4; 2: оверрайд объекта → 0.9;
        // 3: без инстанса → дефолт 0.6; секция 1 — SurfaceMat 0.2.
        let mut ovr = std::collections::BTreeMap::new();
        ovr.insert("mat_g".to_string(), 0.9f32);
        let mut sm_params = std::collections::BTreeMap::new();
        sm_params.insert("mat_g".to_string(), 0.2f32);
        world.instances.push(mk_object(
            crate::scene::new_scene_id(),
            MeshId::CUBE,
            iu,
            Default::default(),
        ));
        world.instances.push(mk_object(
            crate::scene::new_scene_id(),
            MeshId::CUBE,
            iu,
            ovr,
        ));
        let mut third = mk_object(crate::scene::new_scene_id(), two, 0, Default::default());
        third.instance.surface_mats.insert(
            1,
            crate::world::SurfaceMat {
                material: graphon_render::snapshot::MaterialSnapshot {
                    shader: iu,
                    ..Default::default()
                },
                sg_params: Default::default(),
                material_asset: 0,
                material_params: sm_params,
                transparent: false,
            },
        );
        world.instances.push(third);

        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        // Снапшоты: 1 + 1 + 2 секции = 4, по words_per_param на каждый.
        assert_eq!(snap.custom_params.material_values.len(), 4);
        assert_eq!(
            snap.custom_params.material_values[0],
            0.4f32.to_bits(),
            "цепочка .gsm"
        );
        assert_eq!(
            snap.custom_params.material_values[1],
            0.9f32.to_bits(),
            "оверрайд объекта сильнее цепочки"
        );
        assert_eq!(
            snap.custom_params.material_values[2],
            0.6f32.to_bits(),
            "без инстанса и оверрайда — дефолт layout'а"
        );
        assert_eq!(
            snap.custom_params.material_values[3],
            0.2f32.to_bits(),
            "секция с оверрайдом SurfaceMat берёт значения своего материала"
        );
    }

    /// 43: материал-ассет определяет снапшот — PBR/шейдер/значения из
    /// .gmat (цепочка .gsm шейдера < custom_params ассета < оверрайды
    /// объекта); без ассета — inline-материал.
    #[test]
    fn extract_material_asset_overrides_inline() {
        use crate::world::WorldObject;
        use graphon_render::mesh::MeshId;
        use graphon_render::shader_graph::SgParamValue;
        let t = TempInst::new("gmat");
        let mut world = empty_world();
        world.instances.clear();
        let root = world.load_shader_graph(&t.gsg).unwrap();
        // Инстанс с материальным значением — шейдер ассета.
        let mut inst = MaterialInstance::new("инстанс", 0, &t.gsg);
        inst.material_params.insert("mat_g".into(), 0.4);
        let ip = t.write("inst.gsm", &inst);
        let _iu = world.load_material_instance(&ip).unwrap();
        // .gmat: шейдер — .gsm-инстанс, PBR, значения ассета поверх цепочки.
        let mut mat = crate::graphon_material::GraphonMaterial::new("тест");
        mat.shader = Some(crate::scene::GesRef {
            uid: 0,
            path: ip.clone(),
        });
        mat.albedo = [0.2, 0.4, 0.8];
        mat.roughness = 0.25;
        mat.custom_params.insert("mat_g".into(), 0.7);
        let gmat_path = t.root.join("тест.gmat");
        std::fs::write(&gmat_path, mat.to_gmat_string().unwrap()).unwrap();
        let gmat_rel = gmat_path.to_string_lossy().replace('\\', "/");
        let muid = world.load_material_asset(&gmat_rel).unwrap();
        world.custom_params.material = vec![CustomParam {
            name: "mat_g".into(),
            kind: ParamKind::F32,
            default: 0.6,
        }];

        let mk =
            |id: u64,
             asset: u64,
             albedo: glam::Vec3,
             sg: std::collections::BTreeMap<String, SgParamValue>,
             mat_params: std::collections::BTreeMap<String, f32>| WorldObject {
                grass: None,
                scatter: None,
                id,
                name: "объект".into(),
                parent: None,
                tags: Vec::new(),
                layer: 0,
                local: glam::Mat4::IDENTITY,
                instance: crate::world::MeshInstance {
                    lod_override: None,
                    mesh: MeshId::CUBE,
                    transform: glam::Mat4::IDENTITY,
                    prev_transform: glam::Mat4::IDENTITY,
                    material: graphon_render::snapshot::MaterialSnapshot {
                        albedo,
                        ..Default::default()
                    },
                    transparent: false,
                    cast_shadows: true,
                    sg_params: sg,
                    material_params: mat_params,
                    material_asset: asset,
                    surface_mats: Default::default(),
                    surface_params: Default::default(),
                    morph_weights: Vec::new(),
                },
                physics: None,
                ragdoll: false,
                behavior_graph: Vec::new(),
                script_params: Default::default(),
                enabled: true,

                canvas: None,
            };
        // 1: ассет; 2: ассет + оверрайды объекта; 3: inline без ассета.
        let mut obj_sg = std::collections::BTreeMap::new();
        obj_sg.insert("tint".to_string(), SgParamValue::Scalar(3.0));
        let mut obj_mp = std::collections::BTreeMap::new();
        obj_mp.insert("mat_g".to_string(), 0.9f32);
        world.instances.push(mk(
            crate::scene::new_scene_id(),
            muid,
            glam::Vec3::new(1.0, 0.0, 0.0),
            Default::default(),
            Default::default(),
        ));
        world.instances.push(mk(
            crate::scene::new_scene_id(),
            muid,
            glam::Vec3::new(1.0, 0.0, 0.0),
            obj_sg,
            obj_mp,
        ));
        world.instances.push(mk(
            crate::scene::new_scene_id(),
            0,
            glam::Vec3::new(0.5, 0.5, 0.5),
            Default::default(),
            Default::default(),
        ));
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        // Объект 1: PBR/шейдер из ассета (шейдер ассета — .gsm → корень).
        let m0 = &snap.instances[0].material;
        assert_eq!(m0.shader, root, "цепочка .gsm шейдера ассета резолвится");
        assert_eq!(m0.albedo, glam::Vec3::new(0.2, 0.4, 0.8), "PBR из ассета");
        assert!(
            (m0.roughness - 0.25).abs() < 1e-6,
            "шероховатость из ассета"
        );
        // Значения: ассет (0.7) сильнее цепочки .gsm (0.4).
        assert_eq!(snap.custom_params.material_values[0], 0.7f32.to_bits());
        // Объект 2: оверрайды объекта поверх ассета — другая страница.
        let m1 = &snap.instances[1].material;
        assert_eq!(m1.shader, root);
        assert_ne!(
            m1.sg_params_key, m0.sg_params_key,
            "оверрайд объекта различает страницу"
        );
        assert_eq!(snap.custom_params.material_values[1], 0.9f32.to_bits());
        // Объект 3: inline-материал без ассета.
        let m2 = &snap.instances[2].material;
        assert_eq!(m2.shader, 0);
        assert_eq!(m2.albedo, glam::Vec3::new(0.5, 0.5, 0.5));
        assert_eq!(snap.custom_params.material_values[2], 0.6f32.to_bits());
    }

    /// Потерянный .gmat (uid ссылки ≠ 0, в реестре ассета нет): снапшот —
    /// маджента (missing_asset), а не тихий откат на inline-факторы;
    /// честный inline (uid = 0) не затронут. Сентинел загрузки
    /// (MISSING_MATERIAL_UID) проходит тем же путём: uid не резолвится.
    #[test]
    fn extract_lost_material_asset_renders_magenta() {
        use crate::world::{SurfaceMat, WorldObject, MISSING_MATERIAL_UID};
        use graphon_render::mesh::MeshId;
        let mut world = empty_world();
        world.instances.clear();
        let inline_gray = glam::Vec3::splat(0.3);
        let mk = |id: u64, asset: u64| WorldObject {
            grass: None,
            scatter: None,
            id,
            name: "объект".into(),
            parent: None,
            tags: Vec::new(),
            layer: 0,
            local: glam::Mat4::IDENTITY,
            instance: crate::world::MeshInstance {
                lod_override: None,
                mesh: MeshId::CUBE,
                transform: glam::Mat4::IDENTITY,
                prev_transform: glam::Mat4::IDENTITY,
                material: graphon_render::snapshot::MaterialSnapshot {
                    albedo: inline_gray,
                    ..Default::default()
                },
                transparent: false,
                cast_shadows: true,
                sg_params: Default::default(),
                material_params: Default::default(),
                material_asset: asset,
                surface_mats: Default::default(),
                surface_params: Default::default(),
                morph_weights: Vec::new(),
            },
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            enabled: true,

            canvas: None,
        };
        // 1: потерянный uid; 2: сентинел загрузки; 3: потерянный uid
        // поверхности; 4: честный inline (uid = 0).
        world.instances.push(mk(crate::scene::new_scene_id(), 777));
        world
            .instances
            .push(mk(crate::scene::new_scene_id(), MISSING_MATERIAL_UID));
        let mut surface_lost = mk(crate::scene::new_scene_id(), 0);
        surface_lost.instance.surface_mats.insert(
            0,
            SurfaceMat {
                material: graphon_render::snapshot::MaterialSnapshot {
                    albedo: inline_gray,
                    ..Default::default()
                },
                sg_params: Default::default(),
                material_asset: 888,
                material_params: Default::default(),
                transparent: false,
            },
        );
        world.instances.push(surface_lost);
        world.instances.push(mk(crate::scene::new_scene_id(), 0));
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        let magenta = glam::Vec3::new(1.0, 0.0, 1.0);
        assert_eq!(
            snap.instances[0].material.albedo, magenta,
            "потерянный uid — маджента, не inline"
        );
        assert_eq!(
            snap.instances[1].material.albedo, magenta,
            "сентинел загрузки — та же маджента"
        );
        assert_eq!(
            snap.instances[2].material.albedo, magenta,
            "потерянный ассет поверхности — маджента"
        );
        assert_eq!(
            snap.instances[3].material.albedo, inline_gray,
            "uid 0 — inline-факторы как прежде"
        );
    }

    /// Потерянный шейдер (назначен, но не резолвится): снапшот — дефолтный
    /// PBR с розовым альбедо (missing_asset), а не тихий PBR-факторы;
    /// сентинел загрузки (MISSING_SHADER_UID) и несобранный uid проходят
    /// один путь. Шейдер uid 0 (не назначен) не розовеет.
    #[test]
    fn extract_lost_shader_renders_magenta() {
        use crate::world::{WorldObject, MISSING_SHADER_UID};
        use graphon_render::mesh::MeshId;
        let mut world = empty_world();
        world.instances.clear();
        let inline_gray = glam::Vec3::splat(0.3);
        let mk = |id: u64, shader: u64| WorldObject {
            grass: None,
            scatter: None,
            id,
            name: "объект".into(),
            parent: None,
            tags: Vec::new(),
            layer: 0,
            local: glam::Mat4::IDENTITY,
            instance: crate::world::MeshInstance {
                lod_override: None,
                mesh: MeshId::CUBE,
                transform: glam::Mat4::IDENTITY,
                prev_transform: glam::Mat4::IDENTITY,
                material: graphon_render::snapshot::MaterialSnapshot {
                    albedo: inline_gray,
                    shader,
                    ..Default::default()
                },
                transparent: false,
                cast_shadows: true,
                sg_params: Default::default(),
                material_params: Default::default(),
                material_asset: 0,
                surface_mats: Default::default(),
                surface_params: Default::default(),
                morph_weights: Vec::new(),
            },
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            enabled: true,

            canvas: None,
        };
        // 1: сентинел загрузки; 2: несобранный/незагруженный uid;
        // 3: шейдер не назначен (0) — inline как прежде.
        world
            .instances
            .push(mk(crate::scene::new_scene_id(), MISSING_SHADER_UID));
        world.instances.push(mk(crate::scene::new_scene_id(), 777));
        world.instances.push(mk(crate::scene::new_scene_id(), 0));
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        let magenta = glam::Vec3::new(1.0, 0.0, 1.0);
        assert_eq!(
            snap.instances[0].material.albedo, magenta,
            "сентинел шейдера — розовый дефолт"
        );
        assert_eq!(snap.instances[0].material.shader, 0, "дефолтный PBR-путь");
        assert!(!snap.instances[0].material.checker);
        assert_eq!(
            snap.instances[1].material.albedo, magenta,
            "незагруженный uid — тот же розовый дефолт"
        );
        assert_eq!(
            snap.instances[2].material.albedo, inline_gray,
            "шейдера нет (0) — inline-факторы, не розовый"
        );
    }

    /// .gmat с нерезолвимым шейдером (файл .gsg потерян): резолв даёт
    /// розовый альбедо (дефолтный PBR), не PBR-факторы ассета.
    #[test]
    fn material_asset_with_lost_shader_resolves_pink() {
        let t = TempInst::new("gmat_pink");
        let mut world = empty_world();
        // Ассет без шейдера — обычные факторы.
        let plain = crate::graphon_material::GraphonMaterial::new("обычный");
        let plain_path = t.root.join("обычный.gmat");
        std::fs::write(&plain_path, plain.to_gmat_string().unwrap()).unwrap();
        let plain_uid = world
            .load_material_asset(&plain_path.to_string_lossy().replace('\\', "/"))
            .unwrap();
        // Ассет с шейдером, которого нет в библиотеке.
        let mut lost = crate::graphon_material::GraphonMaterial::new("розовый");
        lost.albedo = [0.2, 0.4, 0.8];
        lost.shader = Some(crate::scene::GesRef {
            uid: 0,
            path: "assets/shader_graphs/ge_no_such.gsg".into(),
        });
        let lost_path = t.root.join("розовый.gmat");
        std::fs::write(&lost_path, lost.to_gmat_string().unwrap()).unwrap();
        let lost_uid = world
            .load_material_asset(&lost_path.to_string_lossy().replace('\\', "/"))
            .unwrap();
        let magenta = glam::Vec3::new(1.0, 0.0, 1.0);
        let plain_res = world.resolve_material_asset(plain_uid).unwrap();
        assert_eq!(
            plain_res.albedo,
            glam::Vec3::ONE,
            "без шейдера — факторы ассета"
        );
        let lost_res = world.resolve_material_asset(lost_uid).unwrap();
        assert_eq!(lost_res.albedo, magenta, "шейдер потерян — розовый дефолт");
        assert_eq!(lost_res.shader, 0, "PBR-путь");
    }

    /// 44b: слоты текстур материала-ассета резолвятся по ролям — альбедо и
    /// emissive в цветной библиотеке, normal/MR в линейной data-библиотеке;
    /// снапшот переносит все четыре слоя.
    #[test]
    fn material_asset_texture_slots_resolve_by_role() {
        let mut world = empty_world();
        // Ключи как у сцены («assets/…»); слои наливаем руками — роли
        // проверяет резолв, файловая прогрузка — load_material_asset.
        let albedo = std::sync::Arc::make_mut(&mut world.textures).push(
            "assets/textures/a.png".into(),
            &[255, 0, 0, 255],
            1,
            1,
        );
        let emissive = std::sync::Arc::make_mut(&mut world.textures).push(
            "assets/textures/e.png".into(),
            &[255, 255, 0, 255],
            1,
            1,
        );
        let normal = std::sync::Arc::make_mut(&mut world.textures_data).push(
            "assets/textures/n.png".into(),
            &[128, 128, 255, 255],
            1,
            1,
        );
        let mr = std::sync::Arc::make_mut(&mut world.textures_data).push(
            "assets/textures/m.png".into(),
            &[0, 200, 255, 255],
            1,
            1,
        );
        let mut mat = crate::graphon_material::GraphonMaterial::new("роли");
        let ref_of = |p: &str| crate::scene::GesRef {
            uid: 0,
            path: p.into(),
        };
        mat.texture = Some(ref_of("textures/a.png"));
        mat.texture_normal = Some(ref_of("textures/n.png"));
        mat.texture_mr = Some(ref_of("textures/m.png"));
        mat.texture_emissive = Some(ref_of("textures/e.png"));
        let uid = 0xAC;
        world.materials.insert(uid, mat);
        let r = world.resolve_material_asset(uid).expect("резолв");
        assert_eq!(r.texture_layer, albedo, "альбедо — цветная библиотека");
        assert_eq!(r.texture_emissive_layer, emissive, "emissive — цветная");
        assert_eq!(r.texture_normal_layer, normal, "нормали — data");
        assert_eq!(r.texture_mr_layer, mr, "MR — data");
        let s = r.snapshot();
        assert_eq!((s.texture, s.texture_emissive), (albedo, emissive));
        assert_eq!((s.texture_normal, s.texture_mr), (normal, mr));
    }
}
