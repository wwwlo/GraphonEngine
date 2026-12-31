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
    /// FNV-1a исходника; считается один раз при загрузке/горячей замене.
    pub identity_hash: u64,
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
    /// Invalidates working copies on .gmat reload or in-place authoring under the same UID.
    pub(crate) fn material_registry_revision(&self) -> u64 {
        self.material_revision
    }

    /// Имена слоёв библиотеки текстур — для пикеров SG-UI (индекс = слой).
    /// Имена текстур для пикеров/проверок UI (SG8/SG22): обе библиотеки —
    /// цветная sRGB и линейная data (44b); с 2026-10-26 карты нормалей/MR
    /// живут в data, и пикер параметров обязан их видеть (иначе «нет в
    /// библиотеке» на живом назначении). Дубли имён схлопываются.
    pub(crate) fn texture_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for lib in [&self.textures, &self.textures_data] {
            for name in lib.graph_only_names() {
                if !out.iter().any(|key| key == name) {
                    out.push(name.into());
                }
            }
            for l in 0..lib.len() as u32 {
                let name = lib.name_of(l).to_string();
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        out
    }

    pub(crate) fn texture_registered(&self, key: &str) -> bool {
        self.textures.graph_asset(key).is_some() || self.textures_data.graph_asset(key).is_some()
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
        let Ok(value) = std::env::var("GRAPHON_SG_COMPUTE") else {
            return;
        };
        if value == "flat" {
            self.load_flat_ao_compute();
            return;
        }
        if !value.ends_with(".gsg") {
            return;
        }
        match self.load_free_compute_asset(&value) {
            Ok(pass) => self.free_compute.push(pass),
            Err(e) => log::error!("free compute graph {value}: {e}"),
        }
    }

    /// Load an authored Free Compute graph, including declared library images and function assets.
    pub fn load_free_compute_asset(
        &mut self,
        path: &str,
    ) -> Result<graphon_render::snapshot::FreeGraphSnapshot, String> {
        let uid = self.load_shader_graph(path)?;
        let graph = self.shader_graphs[&uid].clone();
        if graph.kind != graphon_render::SgKind::Free || graph.entry_workgroup[0] == 0 {
            return Err("expected a Free Graph with a compute entry".into());
        }
        let fns = self
            .shader_functions
            .values()
            .map(|f| f.graph.clone())
            .collect();
        Ok(graphon_render::snapshot::FreeGraphSnapshot { graph, fns })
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
            // 42d: заполняется в extract (значения .gmat + оверрайдов).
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
        let resolved = crate::gltf::resolve_asset_path(path);
        self.load_shader_graph_file(path, &resolved)
    }

    /// Keep a stable logical asset key when the actual file comes from a mount.
    pub(super) fn load_shader_graph_file(
        &mut self,
        path: &str,
        resolved: &std::path::Path,
    ) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let uid = ensure_uid(resolved, MetaKind::ShaderGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text = std::fs::read_to_string(resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
        let graph =
            graphon_render::ShaderGraph::from_gsg_str(&text).map_err(|e| format!("{path}: {e}"))?;
        // Сверка арности вызовов vs загруженные тела (волна .gsf-2):
        // устаревший снапшот даёт WARN до кодогена — иначе фейл naga
        // непонятен. Функции может ещё не быть (автозагрузка — отдельная
        // волна) — отсутствие молча, расхождение найденного тела — шум.
        for node in &graph.nodes {
            if let graphon_render::SgNodeKind::FunctionCall {
                name,
                uid,
                path: fp,
                args,
                rets,
            } = &node.kind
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
                    .filter(|n| matches!(n.kind, graphon_render::SgNodeKind::FunctionInput { .. }))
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
        for node in graph
            .nodes
            .iter()
            .chain(graph.subgraphs.iter().flat_map(|group| &group.nodes))
        {
            // Match bake_textures exactly. File metadata describes encoding,
            // while the node chooses the logical descriptor table.
            use graphon_render::shader_graph::{SgNodeKind, SgTexType};
            let (path, data) = match &node.kind {
                SgNodeKind::ConstantTexture { path, ty, .. } => (path, *ty == SgTexType::Normal),
                SgNodeKind::TriplanarTexture { path, .. } => (path, false),
                SgNodeKind::TextureAsset2D { path, role }
                | SgNodeKind::TextureArrayAsset { path, role } => {
                    let is_array = matches!(&node.kind, SgNodeKind::TextureArrayAsset { .. });
                    let data = *role == graphon_render::shader_graph::SgTextureObj::MaterialData;
                    if !path.trim().is_empty() {
                        if let Err(error) =
                            self.load_material_texture_kind(path, data, Some(is_array))
                        {
                            log::warn!("шейдер-граф «{path}»: {error}");
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            if !path.trim().is_empty() {
                self.ensure_texture_loaded(path, data);
            }
        }
        // Texture-дефолты exposed params тоже обязаны пережить свежий запуск.
        for value in &graph.params {
            if let SgParamValue::Texture(t) = &value.default {
                if !t.path.trim().is_empty() {
                    let data = crate::texture_import::is_data_map(&t.path);
                    self.ensure_texture_loaded(&t.path, data);
                }
            }
        }
        // File-backed Free Graph bindings have their own content. Load the named files on reopen;
        // render attachments (target:UID:name) are resolved for the current frame instead.
        for r in &graph.resources {
            let assignment = graphon_render::graph_texture::GraphImageBinding::key(&r.texture);
            if r.class != graphon_render::shader_graph::SgResourceClass::SampledTexture
                || assignment.starts_with("target:")
            {
                continue;
            }
            for key in assignment
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Err(e) = self.load_named_free_texture(key) {
                    if key.to_ascii_lowercase().ends_with(".ktx2")
                        || graphon_render::graph_texture::GraphImageBinding::from_resource(r)
                            .is_some_and(|b| b.needs_typed_asset())
                    {
                        return Err(format!("{}: {key}: {e}", r.name));
                    }
                    // Keep the graph editable. A missing assignment fails at view resolution.
                    log::warn!("{}: {key}: {e}", r.name);
                }
            }
        }
        self.camera_post_unavailable.remove(&uid);
        self.shader_graphs.insert(uid, graph);
        self.shader_graph_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.invalidate_sg_identity_cache();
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
    pub(crate) fn autoload_fn_deps(&mut self, graph: &graphon_render::ShaderGraph, origin: &str) {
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
        self.camera_post_unavailable.remove(&uid);
        self.shader_codes.insert(
            uid,
            ShaderCodeAsset {
                kind,
                identity_hash: graphon_render::hash::fnv1a(source.as_bytes()),
                rel: graph_rel_key(path),
                source,
            },
        );
        self.touch();
        Ok(uid)
    }

    /// Загрузка материала-ассета .gmat (этап 43): uid из sidecar .meta;
    /// перезагрузка сбрасывает кэши резолва и страниц (материал изменился
    /// у всех пользователей). Шейдер ассета прогружается сразу (load_shader_any
    /// — граф/.wgsl), текстура доливается в библиотеку, если ещё не
    /// загружена (сцена грузит только свои texture_refs). Ошибка возвращается
    /// наружу, старый ассет под тем же uid не затирается.
    /// Долив текстуры в библиотеку по ключу, если её там ещё нет (44b:
    /// data=true — линейный массив карт, иначе цветной sRGB). Вызывается
    /// загрузкой .gmat для своих слотов и текстурных параметров.
    fn ensure_texture_loaded(&mut self, key: &str, data: bool) {
        if let Err(e) = self.load_named_material_texture(key, data) {
            log::warn!("{e} — материал останется без текстуры");
        }
    }

    pub(crate) fn load_named_material_texture(
        &mut self,
        key: &str,
        data: bool,
    ) -> Result<(), String> {
        self.load_material_texture_kind(key, data, None)
    }

    pub(crate) fn load_named_material_texture_2d(
        &mut self,
        key: &str,
        data: bool,
    ) -> Result<(), String> {
        self.load_material_texture_kind(key, data, Some(false))
    }

    pub(crate) fn load_named_material_texture_2d_array(
        &mut self,
        key: &str,
        data: bool,
    ) -> Result<(), String> {
        self.load_material_texture_kind(key, data, Some(true))
    }

    fn load_material_texture_kind(
        &mut self,
        key: &str,
        data: bool,
        array_shape: Option<bool>,
    ) -> Result<(), String> {
        let library = if data {
            &self.textures_data
        } else {
            &self.textures
        };
        let check = |asset: &graphon_render::textures::TextureAsset| {
            if let Some(is_array) = array_shape {
                if !asset.matches_material_texture_shape(is_array) {
                    let required = if is_array {
                        "Texture2DArray (R8/R16 UNORM KTX2)"
                    } else {
                        "Texture2D"
                    };
                    return Err(format!("{key}: ожидается {required} формата материала"));
                }
            }
            Ok(())
        };
        if let Some(id) = library.id_of(key) {
            return check(library.asset(id as usize));
        }
        let existing = [&self.textures, &self.textures_data]
            .into_iter()
            .find_map(|lib| {
                lib.graph_asset(key)
                    .filter(|(a, _)| a.graph_texture.is_some() || a.scalar.is_some())
                    .map(|(a, _)| a.clone())
            });
        let asset = existing
            .map(Ok)
            .unwrap_or_else(|| crate::texture_import::load_material_asset(key))?;
        check(&asset)?;
        let library = if data {
            &mut self.textures_data
        } else {
            &mut self.textures
        };
        let idx = std::sync::Arc::make_mut(library).push_asset(asset);
        self.invalidate_sg_texture_bindings();
        log::info!(
            "текстура «{key}» → слой {idx}{}",
            if data { " (data)" } else { "" }
        );
        Ok(())
    }

    pub(crate) fn load_named_free_texture(&mut self, key: &str) -> Result<(), String> {
        if self.texture_registered(key) {
            return Ok(());
        }
        let data =
            key.to_ascii_lowercase().ends_with(".ktx2") || crate::texture_import::is_data_map(key);
        let asset = crate::texture_import::load_material_asset(key)?;
        let lib = if data {
            &mut self.textures_data
        } else {
            &mut self.textures
        };
        std::sync::Arc::make_mut(lib).set_graph_asset(asset);
        Ok(())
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
        // Многопроходный материал: все pass-шейдеры и текстурные параметры
        // проходов прогреваются до extract (uid резолвится без чтения).
        for pass in &mat.passes {
            if let Some(gesref) = &pass.shader {
                if let Err(e) = self.load_shader_gesref(gesref) {
                    log::warn!(
                        "материал «{path}»: проход «{}» шейдер «{}»: {e}",
                        pass.name,
                        gesref.path
                    );
                }
            }
            for value in pass.params.values() {
                if let SgParamValue::Texture(t) = value {
                    let data = crate::texture_import::is_data_map(&t.path);
                    self.ensure_texture_loaded(&t.path, data);
                }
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
        self.material_asset_cache.borrow_mut().clear();
        self.sg_param_cache.borrow_mut().clear();
        self.material_revision = self.material_revision.wrapping_add(1).max(1);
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
        if let Some(shader) = &mat.shader {
            let key = crate::scene::asset_key(&self.assets, shader);
            let graph_uid = self.shader_uid_of(&key).or_else(|| {
                self.load_shader_graph(&key)
                    .map_err(|e| log::warn!("Decal graph {key}: {e}"))
                    .ok()
            });
            if graph_uid
                .is_some_and(|id| self.shader_kind_of(id) != Some(graphon_render::SgKind::Decal))
            {
                log::warn!("Decal material {path}: graph {key} must have Decal domain");
            }
        }
        for value in mat.sg_params.values() {
            if let SgParamValue::Texture(t) = value {
                if !t.path.trim().is_empty() {
                    let data = crate::texture_import::is_data_map(&t.path);
                    self.ensure_texture_loaded(&t.path, data);
                }
            }
        }
        if self.decal_materials.get(&uid) != Some(&mat) {
            self.sg_param_cache.borrow_mut().clear();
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
        snapshot.shader = mat
            .shader
            .as_ref()
            .and_then(|shader| {
                let key = crate::scene::asset_key(&self.assets, shader);
                self.shader_uid_of(&key)
            })
            .filter(|&uid| self.shader_kind_of(uid) == Some(graphon_render::SgKind::Decal))
            .unwrap_or(0);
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
    /// .wgsl — рукописный код (SG16), остальное — .gsg-граф. Тот же
    /// диспетчер, что у спавна префабов — теперь и .ges-сцены не теряют
    /// назначенные материалы.
    pub fn load_shader_any(&mut self, path: &str) -> Result<u64, String> {
        let uid = if path.ends_with(".wgsl") {
            self.load_shader_code(path)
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
    /// путь в .gmat может протухнуть при переименовании вне редактора, а
    /// граф под своим uid — не загружен: резолв получал None и рисовал
    /// розовый «потерянный шейдер». uid в .meta стабилен при
    /// переименовании/переносе в браузере (fs_rename двигает .meta вместе
    /// с файлом), поэтому сначала спрашиваем реестр assets о ТЕКУЩЕМ пути
    /// по uid; путь из ссылки — фолбэк (uid=0, старые сцены, переименование
    /// вне редактора, где .meta пересоздаётся с новым uid).
    pub fn load_shader_gesref(&mut self, g: &crate::scene::GesRef) -> Result<u64, String> {
        let loaded = |w: &Self, uid: u64| {
            uid != 0 && (w.shader_graphs.contains_key(&uid) || w.shader_codes.contains_key(&uid))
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
        let resolved = crate::gltf::resolve_asset_path(path);
        let text =
            std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
        self.store_shader_function(path, &text)
    }

    /// Обновить функцию в мире из текста (undo/redo панели): файл не пишется,
    /// uid остаётся стабильным через sidecar .meta.
    pub fn store_shader_function(&mut self, path: &str, text: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderFunction)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let graph =
            graphon_render::ShaderGraph::from_gsg_str(text).map_err(|e| format!("{path}: {e}"))?;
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
        self.invalidate_sg_identity_cache();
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

    /// Резолв материала-ассета (43): uid → снапшот поверхности. Шейдер
    /// резолвится по uid/пути (прогружен load_material_asset'ом), текстура —
    /// слой библиотеки, материальные значения — custom_params ассета.
    /// Кэшируется до перезагрузки ассетов.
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
        // через реестры.
        let shader_uid = mat.shader.as_ref().and_then(|g| {
            if g.uid != 0
                && (self.shader_graphs.contains_key(&g.uid)
                    || self.shader_codes.contains_key(&g.uid))
            {
                return Some(g.uid);
            }
            self.shader_uid_of(&g.path)
                .or_else(|| self.shader_code_uid_of(&g.path))
        });
        // Шейдер назначен, но не резолвится (файл потерян/не собрался):
        // розовый дефолт вместо тихого PBR-факторов ассета — та же
        // конвенция, что у потерянного .gmat и потерянного шейдера объекта.
        let shader_lost = mat.shader.is_some() && shader_uid.is_none();
        // Материальные значения: значения ассета поверх дефолтов layout'а.
        let material_params = mat.custom_params.clone();
        // Keywords: принудительный true для статических булевых параметров
        // корневого графа с совпавшими именами (аналог [Toggle] у Unity).
        // Инъекция прямо в sg_params резолва: extract мерджит эту карту как
        // обычные оверрайды, statics_key отличается автоматически — набор
        // keywords выбирает вариант пайплайнов без отдельной оси. Явное
        // значение в sg_params keyword перекрывает.
        let mut sg_params = mat.sg_params.clone();
        if !mat.keywords.is_empty() {
            let root_uid = shader_uid.filter(|s| self.shader_graphs.contains_key(s));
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
            uid,
            base_pass: mat.base_pass,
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
            glass_depth: mat.glass_depth,
            cull: mat.cull,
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
            fade_distance: mat.fade_distance,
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

    /// Never reuse a replacement graph at a stale path if the authored UID is known.
    pub fn resolve_camera_post_uid(&self, graph: &crate::scene::GesRef) -> Option<u64> {
        let uid = if graph.uid != 0 {
            graph.uid
        } else {
            self.shader_uid_of(&graph.path)
                .or_else(|| self.shader_code_uid_of(&graph.path))?
        };
        (!self.camera_post_unavailable.contains(&uid)
            && self.shader_kind_of(uid) == Some(graphon_render::SgKind::Post))
        .then_some(uid)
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
        self.camera_post_unavailable.remove(&uid);
        self.shader_graphs.insert(uid, graph);
        self.shader_graph_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.invalidate_sg_identity_cache();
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

    /// Обновить .gmat в мире из текста (undo/redo 43: Command::MaterialAsset)
    /// — диск пишет вызывающий, мир получает распарсенный ассет под тем же uid.
    pub fn store_material_asset(&mut self, path: &str, text: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::Material)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let mat = crate::graphon_material::GraphonMaterial::from_gmat_str(text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.materials.insert(uid, mat);
        self.material_paths.insert(uid, graph_rel_key(path));
        self.material_asset_cache.borrow_mut().clear();
        self.sg_param_cache.borrow_mut().clear();
        self.material_revision = self.material_revision.wrapping_add(1).max(1);
        self.touch();
        Ok(uid)
    }

    /// Reconcile camera-only references after a filesystem event; never called per frame.
    pub(crate) fn refresh_camera_post_assets(&mut self) {
        let stacks: Vec<_> = self
            .cameras
            .iter()
            .filter(|c| !c.post_stack.is_empty())
            .map(|c| c.post_stack.clone())
            .chain(
                self.post_volumes
                    .iter()
                    .filter(|v| !v.profile.resources.post_stack.is_empty())
                    .map(|v| v.profile.resources.post_stack.clone()),
            )
            .collect();
        for entries in stacks {
            for entry in entries
                .iter()
                .take(graphon_render::resources::MAX_POST_STACK_ENTRIES)
            {
                let g = &entry.graph;
                let rel = self.assets.path_of(g.uid).unwrap_or(&g.path);
                let file = crate::gltf::resolve_asset_path(rel);
                let actual = file
                    .is_file()
                    .then(|| {
                        crate::asset_ids::global_uid_of(&file)
                            .or_else(|| crate::asset_ids::read_meta(&file).map(|meta| meta.uid))
                    })
                    .flatten();
                let cached = (g.uid != 0).then_some(g.uid).or_else(|| {
                    self.shader_uid_of(&g.path)
                        .or_else(|| self.shader_code_uid_of(&g.path))
                });
                if let Some(uid) = cached {
                    if actual != Some(uid) {
                        self.camera_post_unavailable.insert(uid);
                    }
                }
            }
            self.preload_camera_post_stack(&entries);
        }
    }

    /// Preload authored slots only on load/edit/structural changes, never during extract.
    /// A named reference must match its on-disk identity; a reused filename is not a match.
    pub(crate) fn preload_camera_post_stack(&mut self, entries: &[crate::scene::CameraPostEntry]) {
        for entry in entries
            .iter()
            .take(graphon_render::resources::MAX_POST_STACK_ENTRIES)
        {
            let g = &entry.graph;
            if self.resolve_camera_post_uid(g).is_none() {
                let key = self.assets.path_of(g.uid).unwrap_or(&g.path).to_owned();
                let file = crate::gltf::resolve_asset_path(&key);
                if !file.is_file() {
                    continue;
                }
                if g.uid != 0 {
                    let actual = crate::asset_ids::global_uid_of(&file)
                        .or_else(|| crate::asset_ids::read_meta(&file).map(|meta| meta.uid));
                    if actual != Some(g.uid) {
                        continue;
                    }
                }
                let loaded = if key.ends_with(".wgsl") {
                    self.load_shader_code(&key)
                } else if key.ends_with(".gsg") {
                    self.load_shader_graph(&key)
                } else {
                    continue;
                };
                if let Err(e) = loaded {
                    log::warn!("Пост-эффект камеры «{key}»: {e}");
                    continue;
                }
                if self.resolve_camera_post_uid(g).is_none() {
                    continue;
                }
            }
            for value in entry.params.values() {
                if let SgParamValue::Texture(t) = value {
                    if !t.path.trim().is_empty() {
                        let data = crate::texture_import::is_data_map(&t.path);
                        self.ensure_texture_loaded(&t.path, data);
                    }
                }
            }
        }
    }

    /// Пост-цепочка из списка ключей (SG7c): загрузка + фильтр по классу.
    /// Ключи — «assets/shader_graphs/x.gsg» (как у текстур сцены).
    pub(crate) fn apply_post_chain(&mut self, keys: &[String]) {
        let limit = graphon_render::resources::MAX_POST_STACK_ENTRIES;
        if keys.len() > limit {
            log::warn!(
                "scene has {} post slots; only the first {limit} loaded assignments run",
                keys.len()
            );
        }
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
    /// Concatenate scopes before stage routing. A slot is a pass, not a draw bucket:
    /// running the same shader twice must still produce two draws and two pages.
    pub(super) fn post_frame_entries(
        &self,
        camera: Option<&CameraNode>,
    ) -> Vec<graphon_render::SgFrameGraph> {
        use graphon_render::resources::MAX_POST_STACK_ENTRIES;
        let global = self
            .post_graph_uids
            .iter()
            .take(MAX_POST_STACK_ENTRIES)
            .copied()
            .filter(|&uid| self.shader_kind_of(uid) == Some(graphon_render::SgKind::Post))
            .map(|uid| {
                (
                    uid,
                    self.post_sg_params.get(&uid).cloned().unwrap_or_default(),
                )
            });
        let local = camera
            .into_iter()
            .flat_map(|c| c.post_stack.iter().take(MAX_POST_STACK_ENTRIES))
            .filter_map(|entry| self.post_slot_material(entry));
        self.collect_frame_graphs(global.chain(local), false)
    }

    pub(super) fn post_slot_material(
        &self,
        entry: &crate::scene::CameraPostEntry,
    ) -> Option<(u64, BTreeMap<String, SgParamValue>)> {
        let uid = self.resolve_camera_post_uid(&entry.graph)?;
        let mut params = entry.params.clone();
        if !params.is_empty() {
            if let Some(graph) = self.shader_graphs.get(&uid) {
                // A hot-reloaded declaration may have changed type. Use its new
                // default without destroying the authored value for a later revert.
                for p in &graph.params {
                    if params
                        .get(&p.name)
                        .is_some_and(|v| v.ty() != p.default.ty())
                    {
                        params.remove(&p.name);
                    }
                }
            }
        }
        Some((uid, params))
    }

    /// Запечённые графы кадра со страницами параметров (SG8/SG9): вход —
    /// (uid, оверрайды материала); одинаковые (uid, набор оверрайдов)
    /// схлопываются в одну запись. ConstantTexture → BakedTexture (SG7a,
    /// слой структурен); страница = дефолты графа ← оверрайды, текстурные
    /// пути → слои библиотеки (нет — белый слой 0, warn один раз).
    pub(crate) fn sg_frame_entries(
        &self,
        reqs: impl Iterator<Item = (u64, BTreeMap<String, SgParamValue>)>,
    ) -> Vec<graphon_render::SgFrameGraph> {
        self.collect_frame_graphs(reqs, true)
    }

    pub(super) fn collect_frame_graphs(
        &self,
        reqs: impl Iterator<Item = (u64, BTreeMap<String, SgParamValue>)>,
        unique_materials: bool,
    ) -> Vec<graphon_render::SgFrameGraph> {
        let mut out: Vec<graphon_render::SgFrameGraph> = Vec::new();
        // (uid, хэш оверрайдов) → индекс записи: одинаковые значения — одна
        // страница и один дро-слот. Коды (SG16) дедуплицируются по uid:
        // оверрайдов у них нет — страница нулей.
        let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
        let mut seen_codes: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let fns = std::cell::OnceCell::new();
        for (uid, overrides) in reqs {
            if uid == 0 {
                continue;
            }
            if let Some(code) = self.shader_codes.get(&uid) {
                if !unique_materials || seen_codes.insert(uid) {
                    out.push(graphon_render::SgFrameGraph {
                        uid,
                        graph: graphon_render::ShaderGraph::code_shell(code.kind),
                        params_key: 0,
                        params_page: [0.0; graphon_render::shader_graph::SG_PARAMS_PAGE_FLOATS],
                        params_storage_rows: None,
                        statics: BTreeMap::new(),
                        identity_hash: code.identity_hash,
                        code: Some(code.source.clone().into_boxed_str()),
                    });
                }
                continue;
            }
            let oh = sg_overrides_hash(&overrides);
            if unique_materials && !seen.insert((uid, oh)) {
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
                .filter(|(k, _)| {
                    baked.params.iter().any(|p| {
                        !p.is_static
                            && (p.name == **k
                                || p.count.is_some_and(|n| {
                                    (0..n).any(|i| **k == format!("{}[{i}]", p.name))
                                }))
                    })
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let (params_page, missing, params_key, params_storage_rows) = {
                let mut cache = self.sg_param_cache.borrow_mut();
                if cache.len() > 512 {
                    cache.clear();
                }
                match cache.get(&(uid, oh)) {
                    Some((k, p, _, rows)) => (*p, Vec::new(), *k, rows.clone()),
                    None => {
                        // Слой + data-флаг (44b + SG8): линейные карты
                        // (нормали/MR) живут в data-библиотеке, цветные — в
                        // sRGB; классификация та же, что у загрузки
                        // (is_data_map), иначе флаг и библиотека разъедутся.
                        let mut resolve = |p: &str| {
                            let data = crate::texture_import::is_data_map(p);
                            let layer = if data {
                                self.textures_data.id_of(p)
                            } else {
                                self.textures.id_of(p)
                            }?;
                            Some((layer, data))
                        };
                        let mut identity = |id, data, is_array| {
                            let lib = if data {
                                &self.textures_data
                            } else {
                                &self.textures
                            };
                            lib.material_shape_generation(id, is_array)
                        };
                        // Preserve the legacy page while converting only
                        // oversized Surface/Glass graph layouts to storage.
                        let dynamic_rows = baked
                            .params
                            .iter()
                            .filter(|p| !p.is_static)
                            .map(|p| usize::from(p.count.unwrap_or(1)))
                            .sum::<usize>();
                        let storage_layout = if dynamic_rows
                            > graphon_render::shader_graph::MAX_SG_PARAMS
                            && matches!(
                                baked.kind,
                                graphon_render::SgKind::Surface | graphon_render::SgKind::Glass
                            ) {
                            match graphon_render::shader_graph::SgParameterLayout::compile(&baked) {
                                Ok(layout) => Some(layout),
                                Err(error) => {
                                    log::error!(
                                        "Shader Graph {uid} GPU parameter layout invalid: {error}"
                                    );
                                    continue;
                                }
                            }
                        } else {
                            None
                        };
                        let (page, missing, key, storage_rows) =
                            if let Some(layout) = storage_layout {
                                let (rows, missing, key) = match layout
                                    .pack_values_with_texture_identities(
                                        &baked,
                                        &dynamic,
                                        &mut resolve,
                                        &mut identity,
                                    ) {
                                    Ok(packed) => packed,
                                    Err(error) => {
                                        log::error!(
                                            "Shader Graph {uid} GPU parameter packing: {error}"
                                        );
                                        continue;
                                    }
                                };
                                // The RT interpreter and other legacy consumers still read
                                // SG8. Preserve its pre-merge truncated page verbatim even
                                // while carrying the complete opt-in storage block.
                                let (page, _, _) =
                                graphon_render::shader_graph::params_page_with_texture_identities(
                                    &baked,
                                    &mut resolve,
                                    &dynamic,
                                    &mut identity,
                                );
                                (page, missing, key, Some(std::sync::Arc::from(rows)))
                            } else {
                                let (page, missing, key) =
                                graphon_render::shader_graph::params_page_with_texture_identities(
                                    &baked,
                                    &mut resolve,
                                    &dynamic,
                                    &mut identity,
                                );
                                (page, missing, key, None)
                            };
                        cache.insert((uid, oh), (key, page, statics_key, storage_rows.clone()));
                        (page, missing, key, storage_rows)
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
                identity_hash: self.sg_identity_hash(uid, statics_key, &baked, &statics, &fns),
                graph: baked,
                params_key,
                params_page,
                params_storage_rows,
                statics,
                code: None,
            });
        }
        out
    }

    /// Identity-хэш варианта вычисляется на app-стороне только при смене
    /// структуры. Рендер сравнивает готовое число с хэшем живого пайплайна.
    fn sg_identity_hash(
        &self,
        uid: u64,
        statics_key: u64,
        baked: &graphon_render::ShaderGraph,
        statics: &BTreeMap<String, SgParamValue>,
        fns: &std::cell::OnceCell<Vec<graphon_render::snapshot::SgFnGraph>>,
    ) -> u64 {
        let key = (
            uid,
            statics_key,
            self.sg_graph_revision,
            self.textures.len(),
            self.textures_data.len(),
            self.sg_envs.borrow().layers.len(),
        );
        if let Some(hash) = self.sg_identity_cache.borrow().get(&key) {
            return *hash;
        }
        let fns = fns.get_or_init(|| self.fn_frame_entries());
        let hash = graphon_render::hash::fnv1a(
            baked
                .structure_key_with(statics, &graphon_render::snapshot::FrameFnSource(fns))
                .as_bytes(),
        );
        let mut cache = self.sg_identity_cache.borrow_mut();
        // При переполнении сохраняем уже горячие записи: полный clear заставлял
        // большие сцены пересчитывать почти весь кадр на каждом extract.
        if cache.len() < 512 {
            cache.insert(key, hash);
        }
        hash
    }

    pub(crate) fn invalidate_sg_texture_bindings(&mut self) {
        self.sg_param_cache.borrow_mut().clear();
        self.invalidate_sg_identity_cache();
    }

    /// Preview and frame extraction share the same logical asset dimension and generation checks.
    pub(crate) fn bake_texture_asset_nodes(
        &self,
        graph: &mut graphon_render::ShaderGraph,
    ) -> Vec<String> {
        use graphon_render::shader_graph::SgTextureObj::*;
        graphon_render::shader_graph::bake_texture_refs_checked(
            graph,
            &mut |path, role, is_array| {
                let library = match role {
                    MaterialColor => &self.textures,
                    MaterialData => &self.textures_data,
                };
                let id = library.id_of(path)?;
                let generation = library.material_shape_generation(id, is_array)?;
                Some((id, Some(generation)))
            },
        )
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
        let mut missing = graphon_render::shader_graph::bake_textures(
            &mut baked,
            &mut |p| textures.id_of(p),
            // SG46e: Normal-текстуры запекаются в DATA-библиотеку (линейный
            // массив карты нормалей).
            &mut |p| textures_data.id_of(p),
            &mut |p| self.sg_envs.borrow_mut().ensure(p),
        );
        missing.extend(self.bake_texture_asset_nodes(&mut baked));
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

/// Scalar arrays store individual overrides as name[index].
fn decal_param_matches(key: &str, name: &str) -> bool {
    key == name
        || key
            .strip_prefix(name)
            .and_then(|s| s.strip_prefix('['))
            .and_then(|s| s.strip_suffix(']'))
            .is_some_and(|s| s.parse::<usize>().is_ok())
}

/// Где в загруженном мире живут оверрайды одного параметра графа:
/// переименование/удаление параметра обязано переехать по всем местам,
/// иначе ключи молча перестают применяться (страница кадра фильтрует
/// оверрайды по именам params графа).
#[derive(Default, Debug)]
pub struct SgOverrideHits {
    /// Всего затронутых мест (включая рантайм-копию пост-стека).
    pub count: usize,
    /// rel-пути .gmat с этим шейдером и ключом.
    pub materials: Vec<String>,
    /// Loaded .gdm assets using this parameter.
    pub decal_materials: Vec<String>,
    /// Индексы объектов мира с ключом (материал объекта/поверхностей).
    pub objects: Vec<usize>,
    /// Рантайм-копия пост-оверрайда (post_sg_params[uid] — её пишет
    /// сохранение сцены, см. SceneData::from_world).
    pub post_runtime: bool,
    /// (camera index, authored slot) for this synchronous edit transaction.
    pub camera_post_slots: Vec<(usize, usize)>,
    pub volume_post_slots: Vec<(usize, usize)>,
}

impl World {
    /// Поиск оверрайдов параметра `name` у графа `uid` в загруженном мире.
    pub fn sg_param_override_hits(&self, uid: u64, name: &str) -> SgOverrideHits {
        let mut hits = SgOverrideHits::default();
        let Some(gkey) = self.shader_graph_paths.get(&uid).map(|r| graph_rel_key(r)) else {
            return hits;
        };
        let gkey = gkey.as_str();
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
        for (muid, mat) in &self.decal_materials {
            if mat.shader.as_ref().is_some_and(|r| {
                self.shader_uid_of(&crate::scene::asset_key(&self.assets, r)) == Some(uid)
            }) && mat.sg_params.keys().any(|k| decal_param_matches(k, name))
            {
                if let Some(rel) = self.decal_material_paths.get(muid) {
                    hits.decal_materials.push(rel.clone());
                    hits.count += 1;
                }
            }
        }
        // Объекты: материал объекта + оверрайды поверхностей (41b) поверх
        // того же графа.
        for (i, wo) in self.instances.iter().enumerate() {
            if wo.instance.material.shader != uid {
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
        for (camera, node) in self.cameras.iter().enumerate() {
            for (slot, entry) in node.post_stack.iter().enumerate() {
                if self.resolve_camera_post_uid(&entry.graph) == Some(uid)
                    && entry
                        .params
                        .keys()
                        .any(|key| decal_param_matches(key, name))
                {
                    hits.camera_post_slots.push((camera, slot));
                    hits.count += 1;
                }
            }
        }
        for (volume, node) in self.post_volumes.iter().enumerate() {
            for (slot, entry) in node.profile.resources.post_stack.iter().enumerate() {
                if self.resolve_camera_post_uid(&entry.graph) == Some(uid)
                    && entry
                        .params
                        .keys()
                        .any(|key| decal_param_matches(key, name))
                {
                    hits.volume_post_slots.push((volume, slot));
                    hits.count += 1;
                }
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
    /// файлы .gmat переписываются и перезагружаются, объекты и пост —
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
        // .gmat: чтение → правка ключа → запись → перезагрузка мира.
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
        for rel in &hits.decal_materials {
            self.rewrite_decal_param(rel, old, Some(new));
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
        for &(camera, slot) in &hits.camera_post_slots {
            let params = &mut self.cameras[camera].post_stack[slot].params;
            let keys: Vec<_> = params
                .keys()
                .filter(|k| decal_param_matches(k, old))
                .cloned()
                .collect();
            for key in keys {
                if let Some(value) = params.remove(&key) {
                    params.insert(format!("{new}{}", &key[old.len()..]), value);
                }
            }
        }
        for &(volume, slot) in &hits.volume_post_slots {
            let params = &mut self.post_volumes[volume].profile.resources.post_stack[slot].params;
            let keys: Vec<_> = params
                .keys()
                .filter(|k| decal_param_matches(k, old))
                .cloned()
                .collect();
            for key in keys {
                if let Some(value) = params.remove(&key) {
                    params.insert(format!("{new}{}", &key[old.len()..]), value);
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
            "переименование «{old}»→«{new}»: оверрайдов обновлено {} (.gmat {}, объекты {}, пост {})",
            hits.count,
            hits.materials.len(),
            hits.objects.len(),
            usize::from(hits.post_runtime)
        );
        hits.count
    }

    fn rewrite_decal_param(&mut self, rel: &str, old: &str, new: Option<&str>) {
        let path = crate::gltf::resolve_asset_path(rel);
        let rewritten = std::fs::read_to_string(&path).ok().and_then(|text| {
            let mut mat = crate::graphon_material::DecalMaterial::from_gdm_str(&text).ok()?;
            let keys: Vec<_> = mat
                .sg_params
                .keys()
                .filter(|k| decal_param_matches(k, old))
                .cloned()
                .collect();
            for key in keys {
                let value = mat.sg_params.remove(&key)?;
                if let Some(new) = new {
                    mat.sg_params
                        .insert(format!("{new}{}", &key[old.len()..]), value);
                }
            }
            mat.to_gdm_string().ok()
        });
        let Some(text) = rewritten else {
            log::warn!("свип: {rel} не переписан");
            return;
        };
        if let Err(e) = std::fs::write(&path, text) {
            log::warn!("свип: запись {rel}: {e}");
            return;
        }
        if let Err(e) = self.load_decal_material(rel) {
            log::warn!("свип: перезагрузка {rel}: {e}");
        }
    }

    /// Удалить оверрайды параметра во всех затронутых местах (SG22d,
    /// удаление параметра в Blackboard). Возвращает число мест.
    pub fn sg_param_remove_sweep(&mut self, uid: u64, name: &str) -> usize {
        let hits = self.sg_param_override_hits(uid, name);
        if hits.count == 0 {
            return 0;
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
        for rel in &hits.decal_materials {
            self.rewrite_decal_param(rel, name, None);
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
        for &(camera, slot) in &hits.camera_post_slots {
            self.cameras[camera].post_stack[slot]
                .params
                .retain(|k, _| !decal_param_matches(k, name));
        }
        for &(volume, slot) in &hits.volume_post_slots {
            self.post_volumes[volume].profile.resources.post_stack[slot]
                .params
                .retain(|k, _| !decal_param_matches(k, name));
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

    /// Временный каталог с .gsg-графом: граф с одним скалярным параметром
    /// `tint` (дефолт 0.5) + узел albedo→output.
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
    }

    impl Drop for TempInst {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn camera_post_stack_load_additive_missing_repair_and_reused_path() {
        use crate::scene::{CameraPostEntry, GesRef, SceneData};
        let tmp = TempInst::new("camera_post_missing_repair");
        let graph = graphon_render::ShaderGraph::code_shell(graphon_render::SgKind::Post);
        std::fs::write(&tmp.gsg, graph.to_gsg_string().unwrap()).unwrap();
        let file = std::path::Path::new(&tmp.gsg);
        let uid =
            crate::asset_ids::ensure_uid(file, crate::asset_ids::MetaKind::ShaderGraph).unwrap();
        let lut = tmp.root.join("late.png");
        let texture = lut.to_string_lossy().replace('\\', "/");
        let map = BTreeMap::from([
            ("gain".into(), SgParamValue::Scalar(2.0)),
            (
                "lookup".into(),
                SgParamValue::Texture(graphon_render::shader_graph::SgTexture {
                    path: texture.clone(),
                    ..Default::default()
                }),
            ),
        ]);
        let entry = CameraPostEntry {
            graph: GesRef {
                uid,
                path: tmp.gsg.clone(),
            },
            params: map,
        };
        let mut scene = SceneData::empty();
        let mut cam = crate::scene::tests::scene_with_camera().cameras.remove(0);
        cam.post_stack = vec![entry.clone()];
        scene.cameras.push(cam);
        let mut world = empty_world();
        let ids = world.adopt_scene_additive(World::from_scene(&scene));
        assert_eq!(ids, [scene.cameras[0].id]);
        assert_eq!(world.resolve_camera_post_uid(&entry.graph), Some(uid));
        assert_eq!(world.cameras[0].post_stack, vec![entry.clone()]);
        assert!(
            world.post_graph_uids.is_empty(),
            "camera asset did not enter the global chain"
        );
        assert!(world.textures.id_of(&texture).is_none());
        std::fs::write(&lut, include_bytes!("../../../../assets/textures/grid.png")).unwrap();
        world.reimport_asset_in(&tmp.root, &texture).unwrap();
        assert!(
            world.textures.id_of(&texture).is_some(),
            "late standalone texture event"
        );
        // Invalid source must not replace the last known global asset; camera must stop drawing it.
        std::fs::write(file, "bad: [").unwrap();
        assert!(world.reimport_asset_in(&tmp.root, &tmp.gsg).is_err());
        assert_eq!(world.resolve_camera_post_uid(&entry.graph), None);
        let good = graph.to_gsg_string().unwrap();
        std::fs::write(file, &good).unwrap();
        world.reimport_asset_in(&tmp.root, &tmp.gsg).unwrap();
        assert_eq!(world.resolve_camera_post_uid(&entry.graph), Some(uid));
        std::fs::remove_file(file).unwrap();
        world.refresh_camera_post_assets();
        assert_eq!(world.resolve_camera_post_uid(&entry.graph), None);
        std::fs::write(file, &good).unwrap();
        world.refresh_camera_post_assets();
        assert_eq!(world.resolve_camera_post_uid(&entry.graph), Some(uid));
        std::fs::remove_file(crate::asset_ids::meta_path_of(file)).unwrap();
        let other =
            crate::asset_ids::ensure_uid(file, crate::asset_ids::MetaKind::ShaderGraph).unwrap();
        assert_ne!(other, uid);
        world.refresh_camera_post_assets();
        assert_eq!(
            world.resolve_camera_post_uid(&entry.graph),
            None,
            "foreign UID at old path"
        );
        assert_eq!(SceneData::from_world(&world).cameras[0].post_stack, [entry]);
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

    #[test]
    fn sg_identity_cache_reuses_and_invalidates_structure() {
        let t = TempInst::new("identity_cache");
        let mut world = empty_world();
        let uid = world.load_shader_graph(&t.gsg).unwrap();
        let first = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));
        let cache_len = world.sg_identity_cache.borrow().len();
        let second = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));
        assert_eq!(first[0].identity_hash, second[0].identity_hash);
        assert_eq!(world.sg_identity_cache.borrow().len(), cache_len);

        let fns = world.fn_frame_entries();
        let expected = graphon_render::hash::fnv1a(
            first[0]
                .graph
                .structure_key_with(
                    &first[0].statics,
                    &graphon_render::snapshot::FrameFnSource(&fns),
                )
                .as_bytes(),
        );
        assert_eq!(first[0].identity_hash, expected);

        let mut dynamic = BTreeMap::new();
        dynamic.insert(
            "tint".to_string(),
            graphon_render::shader_graph::SgParamValue::Scalar(0.9),
        );
        let changed_values = world.sg_frame_entries(std::iter::once((uid, dynamic)));
        assert_eq!(first[0].identity_hash, changed_values[0].identity_hash);
        assert_ne!(first[0].params_key, changed_values[0].params_key);

        let mut edited = world.shader_graphs[&uid].clone();
        edited.nodes.push(graphon_render::SgNode::new(
            99,
            [0.0, 0.0],
            graphon_render::SgNodeKind::ConstantScalar { value: 2.0 },
        ));
        world
            .store_shader_graph(&t.gsg, &edited.to_gsg_string().unwrap())
            .unwrap();
        let after_edit = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));
        assert_ne!(first[0].identity_hash, after_edit[0].identity_hash);
    }

    #[test]
    fn sg_frame_entries_keep_all_oversized_gpu_parameter_rows() {
        use graphon_render::shader_graph::{SgParam, SgParamValue};
        let t = TempInst::new("sg_gpu_parameter_rows");
        let mut world = empty_world();
        let uid = world.load_shader_graph(&t.gsg).unwrap();
        for count in [16usize, 17, 64, 127, 128, 129, 256] {
            let graph = world.shader_graphs.get_mut(&uid).unwrap();
            graph.params = (0..count)
                .map(|index| SgParam {
                    name: format!("parameter_{index:03}"),
                    default: SgParamValue::Scalar(index as f32 / 10.0),
                    is_static: false,
                    exposed: true,
                    options: None,
                    range: None,
                    desc: None,
                    sampler: None,
                    count: None,
                    array_defaults: Vec::new(),
                })
                .collect();
            world.sg_param_cache.borrow_mut().clear();
            world.sg_identity_cache.borrow_mut().clear();
            let first = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));
            assert_eq!(first.len(), 1);
            let (page, _, _) = graphon_render::shader_graph::params_page_with_texture_identities(
                &first[0].graph,
                &mut |_| None,
                &BTreeMap::new(),
                &mut |_, _, _| None,
            );
            assert_eq!(
                first[0].params_page, page,
                "RT and raster share the SG8 page"
            );
            let second = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));
            assert_eq!(first[0].params_key, second[0].params_key);

            let overrides = BTreeMap::from([(
                format!("parameter_{:03}", count - 1),
                SgParamValue::Scalar(123.25),
            )]);
            let changed = world.sg_frame_entries(std::iter::once((uid, overrides)));
            let last = count - 1;
            if count <= 128 {
                assert!(first[0].params_storage_rows.is_none());
                assert!(changed[0].params_storage_rows.is_none());
                assert_eq!(first[0].params_page[last * 4], last as f32 / 10.0);
                assert_eq!(changed[0].params_page[last * 4], 123.25);
            } else {
                let block = first[0].params_storage_rows.as_ref().unwrap();
                assert_eq!(block.len(), count);
                assert_eq!(block[last][0], last as f32 / 10.0);
                assert!(std::sync::Arc::ptr_eq(
                    block,
                    second[0].params_storage_rows.as_ref().unwrap()
                ));
                let changed_block = changed[0].params_storage_rows.as_ref().unwrap();
                assert_eq!(changed_block.len(), count);
                assert_eq!(changed_block[last][0], 123.25);
                assert_eq!(
                    changed[0].params_page, page,
                    "row beyond SG8 must not alter SG8"
                );
            }
            assert_ne!(changed[0].params_key, first[0].params_key);
        }
    }

    #[test]
    fn sg_storage_snapshot_keeps_typed_texture_identity_across_reimport() {
        use graphon_render::shader_graph::{SgNode, SgNodeKind, SgTexture, MAX_SG_PARAMS};
        let tmp = TempInst::new("sg_storage_texture_generation");
        let mut world = empty_world();
        let uid = world.load_shader_graph(&tmp.gsg).unwrap();
        let path = "rocks_color.png";
        let id = std::sync::Arc::make_mut(&mut world.textures).push(
            path.into(),
            &[255, 0, 0, 255],
            1,
            1,
        );
        let scalar = world.shader_graphs[&uid].params[0].clone();
        let texture = graphon_render::shader_graph::SgParam {
            name: "texture_at_limit".into(),
            default: SgParamValue::Texture(SgTexture {
                path: path.into(),
                tiling: [2.0, 3.0],
                offset: [0.25, 0.5],
            }),
            ..scalar.clone()
        };
        world
            .shader_graphs
            .get_mut(&uid)
            .unwrap()
            .nodes
            .push(SgNode::new(
                3,
                [0.0, 0.0],
                SgNodeKind::TextureAssetParameter {
                    name: texture.name.clone(),
                    legacy_clamp: None,
                },
            ));
        for size in [MAX_SG_PARAMS, MAX_SG_PARAMS + 1] {
            let graph = world.shader_graphs.get_mut(&uid).unwrap();
            let texture_slot = MAX_SG_PARAMS - 1;
            graph.params = (0..texture_slot)
                .map(|i| graphon_render::shader_graph::SgParam {
                    name: format!("p{i:03}"),
                    ..scalar.clone()
                })
                .collect();
            graph.params.push(texture.clone());
            if size > MAX_SG_PARAMS {
                graph.params.push(graphon_render::shader_graph::SgParam {
                    name: "z_after_texture".into(),
                    ..scalar.clone()
                });
            }
            world.invalidate_sg_texture_bindings();
            let descriptor = |world: &World| {
                let frame = world
                    .sg_frame_entries(std::iter::once((uid, BTreeMap::new())))
                    .pop()
                    .unwrap();
                let at = texture_slot * 4;
                let uv_at =
                    (graphon_render::shader_graph::SG_TEX_TRANSFORM_BASE + texture_slot) * 4;
                let row: [f32; 4] = frame.params_page[at..at + 4].try_into().unwrap();
                let uv: [f32; 4] = frame.params_page[uv_at..uv_at + 4].try_into().unwrap();
                if size > MAX_SG_PARAMS {
                    let rows = frame.params_storage_rows.as_ref().unwrap();
                    assert_eq!(
                        row.map(f32::to_bits),
                        rows[texture_slot].map(f32::to_bits),
                        "SG8 and storage must carry the same descriptor identity"
                    );
                    assert_eq!(uv, rows[texture_slot + 1]);
                } else {
                    assert!(frame.params_storage_rows.is_none());
                }
                assert_eq!(row[0], id as f32);
                assert_eq!(row[1], 0.25, "typed color 2D resource");
                assert_eq!(uv, [2.0, 3.0, 0.25, 0.5]);
                let generation = u64::from(row[2].to_bits()) | (u64::from(row[3].to_bits()) << 32);
                assert_eq!(
                    Some(generation),
                    world.textures.material_shape_generation(id, false)
                );
                (frame.params_key, generation)
            };
            let (old_key, old_generation) = descriptor(&world);
            // Exercise the actual editor reimport path, not a manual cache reset.
            image::RgbaImage::from_pixel(2, 2, image::Rgba([0, size as u8, 255, 255]))
                .save(tmp.root.join(path))
                .unwrap();
            world.reimport_asset_in(&tmp.root, path).unwrap();
            let (new_key, new_generation) = descriptor(&world);
            assert_ne!(old_generation, new_generation);
            assert_ne!(
                old_key, new_key,
                "reused logical id must not retain an old binding"
            );
        }
    }

    #[test]
    fn sg_identity_cache_overflow_keeps_hot_entries() {
        let t = TempInst::new("identity_full");
        let mut world = empty_world();
        let uid = world.load_shader_graph(&t.gsg).unwrap();
        let env_len = world.sg_envs.borrow().layers.len();
        let key = |static_key| {
            (
                uid,
                static_key,
                world.sg_graph_revision,
                world.textures.len(),
                world.textures_data.len(),
                env_len,
            )
        };
        world.sg_identity_cache.borrow_mut().insert(key(0), 123);
        for static_key in 1..512 {
            world
                .sg_identity_cache
                .borrow_mut()
                .insert(key(static_key), static_key);
        }
        let baked = world.bake_graph(&world.shader_graphs[&uid]);
        let statics = BTreeMap::new();
        world.sg_identity_hash(uid, 999, &baked, &statics, &std::cell::OnceCell::new());
        assert_eq!(world.sg_identity_cache.borrow().len(), 512);
        assert_eq!(world.sg_identity_cache.borrow().get(&key(0)), Some(&123));
        assert!(!world.sg_identity_cache.borrow().contains_key(&key(999)));
    }

    #[test]
    fn sg_identity_cache_tracks_function_body() {
        use graphon_render::shader_graph::{SgFnPin, SgNodeKind};
        let t = TempInst::new("identity_fn");
        let mut world = empty_world();
        let fn_path = t.root.join("tint.gsf").to_string_lossy().replace('\\', "/");
        let mut function = graphon_render::ShaderGraph::new_function("tint");
        function.nodes.push(graphon_render::SgNode::new(
            2,
            [0.0, 0.0],
            SgNodeKind::ConstantColor { value: [1.0; 3] },
        ));
        std::fs::write(&fn_path, function.to_gsg_string().unwrap()).unwrap();
        let fn_uid = world
            .store_shader_function(&fn_path, &function.to_gsg_string().unwrap())
            .unwrap();

        let mut caller = graphon_render::ShaderGraph::new_surface("caller");
        caller.nodes.push(graphon_render::SgNode::new(
            2,
            [0.0, 0.0],
            SgNodeKind::FunctionCall {
                name: "tint".into(),
                uid: fn_uid,
                path: fn_path.clone(),
                args: Vec::new(),
                rets: vec![SgFnPin {
                    name: "out".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ));
        caller.edges.push(graphon_render::shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        let uid = world
            .store_shader_graph(&t.gsg, &caller.to_gsg_string().unwrap())
            .unwrap();
        let before = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));

        function.nodes[1].kind = SgNodeKind::ConstantColor { value: [0.5; 3] };
        world
            .store_shader_function(&fn_path, &function.to_gsg_string().unwrap())
            .unwrap();
        let after = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));
        assert_ne!(before[0].identity_hash, after[0].identity_hash);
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
        assert_eq!(
            entries[0].identity_hash,
            graphon_render::hash::fnv1a(graphon_render::STARTER_SURFACE.as_bytes())
        );
        std::fs::write(
            &t.path,
            format!("{}\n// identity reload\n", graphon_render::STARTER_SURFACE),
        )
        .unwrap();
        world.load_shader_code(&t.path).unwrap();
        let reloaded = world.sg_frame_entries(std::iter::once((uid, BTreeMap::new())));
        assert_ne!(entries[0].identity_hash, reloaded[0].identity_hash);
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

    #[test]
    fn grass_ga_surface_reopen_and_hot_reload_retain_one_complete_pair() {
        use crate::grass_ga::{cook, reference_mips, to_bytes, GrassFormat};
        use graphon_render::textures::GrassMode;
        let dir =
            std::env::temp_dir().join(format!("graphon_grass_ga_surface_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let texture = dir.join("color.ggrass");
        let file = dir.join("speedtree.gsg");
        let key = texture.to_string_lossy().replace('\\', "/");
        let graph = include_str!("../../../../assets/Grass/SpeedTree_GA12.gsg");
        assert_eq!(graph.matches("assets/Grass/GrassGA12.ggrass").count(), 2);
        let graph = graph.replace("assets/Grass/GrassGA12.ggrass", &key);
        std::fs::write(&file, graph).unwrap();
        let rgba: Vec<_> = (0..16).flat_map(|i| [32, 11 * i, 17, 255]).collect();
        let m = reference_mips(&rgba, 4, 4, 0.25).unwrap();
        let save = |f| {
            std::fs::write(&texture, to_bytes(&cook("color", f, &m).unwrap()).unwrap()).unwrap()
        };
        save(GrassFormat::GrassGA12);
        let mut world = empty_world();
        world.load_shader_graph(file.to_str().unwrap()).unwrap();
        let id = world
            .textures
            .id_of(&key)
            .expect("graph loaded native color");
        let (mode, secondary) = world.textures.grass_binding(id as usize).unwrap();
        assert_eq!(mode, GrassMode::Ga12);
        assert!(world.textures_data.id_of(&key).is_none());
        let old = world.textures.generation(secondary as usize);
        std::fs::write(&texture, b"broken").unwrap();
        assert!(world
            .reimport_texture(&dir, "color.ggrass", &texture)
            .is_err());
        assert_eq!(world.textures.generation(secondary as usize), old);
        save(GrassFormat::GrassGA24);
        world
            .reimport_texture(&dir, "color.ggrass", &texture)
            .unwrap();
        assert_eq!(world.textures.id_of(&key), Some(id));
        assert_eq!(
            world.textures.grass_binding(id as usize),
            Some((GrassMode::Ga24, secondary))
        );
        assert_ne!(world.textures.generation(secondary as usize), old);
        assert!(world.textures_data.id_of(&key).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn free_graph_typed_volume_asset_reopens_without_manual_library_seed() {
        let dir = std::env::temp_dir().join(format!("graphon_free_volume_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let texture = dir.join("volume.ktx2");
        let file = dir.join("volume.gsg");
        let key = texture.to_string_lossy().replace('\\', "/");
        std::fs::write(
            &texture,
            include_bytes!("../../../../assets/textures/free_graph_volume.ktx2"),
        )
        .unwrap();
        let graph = include_str!("../../../../assets/shader_graphs/examples/free_graph_volume.gsg")
            .replace("textures/free_graph_volume.ktx2", &key);
        std::fs::write(&file, graph).unwrap();
        let mut world = empty_world();
        let pass = world
            .load_free_compute_asset(file.to_str().unwrap())
            .unwrap();
        assert_eq!(pass.graph.resources[0].texture, key);
        assert!(
            world.textures_data.id_of(&key).is_none(),
            "no legacy material layer for graph-only volume"
        );
        let (source, gen) = world
            .textures_data
            .graph_asset(&key)
            .expect("real named KTX2 provider");
        let asset = source.graph_texture.as_ref().unwrap();
        assert_eq!(asset.size.depth_or_array_layers, 2);
        assert_eq!(&asset.levels[0][..16], &[32; 16]);
        assert_eq!(&asset.levels[0][16..], &[224; 16]);
        let mut bytes = std::fs::read(&texture).unwrap();
        *bytes.last_mut().unwrap() = 201;
        std::fs::write(&texture, bytes).unwrap();
        world
            .reimport_texture(&dir, "volume.ktx2", &texture)
            .unwrap();
        let (updated, gen2) = world.textures_data.graph_asset(&key).unwrap();
        assert_ne!(gen, gen2, "reload invalidates graph bind group");
        assert_eq!(
            updated.graph_texture.as_ref().unwrap().levels[0].last(),
            Some(&201)
        );
        assert!(world.textures_data.id_of(&key).is_none());
        std::fs::remove_dir_all(dir).unwrap();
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

        // The explicit root permits absolute paths within it, while the
        // persistent index and the live watcher accept relative keys only.
        assert!(world.asset_db.entry_of_rel(&t.path).is_none());
        assert!(world.asset_db.entry_of_rel("shader.wgsl").is_some());
        assert!(world.reimport_asset_from_watcher(&t.root, &t.path).is_err());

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

    /// SG22d: свип оверрайдов при переименовании/удалении параметра —
    /// .gsm/.gmat переписываются на диске и перезагружаются, оверрайд
    /// объекта и пост-стека переезжают в памяти; несуществующее имя — 0.
    #[test]
    fn sg22_param_rename_sweep_moves_overrides() {
        let t = TempInst::new("sweep"); // .gsg с параметром «tint»
        let mut world = empty_world();
        let root = world.load_shader_graph(&t.gsg).expect("корневой .gsg");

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

        // Хитсы: .gmat + объект + пост.
        let hits = world.sg_param_override_hits(root, "tint");
        assert_eq!(hits.count, 3, "{hits:?}");
        assert_eq!(hits.materials, vec![gmat_path.clone()]);
        assert_eq!(hits.objects, vec![0]);
        assert!(hits.post_runtime);

        // Несуществующее имя — ноль везде.
        assert_eq!(world.sg_param_override_hits(root, "нет").count, 0);
        assert_eq!(world.sg_param_rename_sweep(root, "нет", "x"), 0);

        // Свип переименования: все три места переехали.
        assert_eq!(world.sg_param_rename_sweep(root, "tint", "оттенок"), 3);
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
        assert_eq!(world.sg_param_override_hits(root, "оттенок").count, 3);

        // Свип удаления: оверрайды сняты во всех местах.
        assert_eq!(world.sg_param_remove_sweep(root, "оттенок"), 3);
        assert_eq!(world.sg_param_override_hits(root, "оттенок").count, 0);
        assert!(world.instances[0]
            .instance
            .sg_params
            .get("оттенок")
            .is_none());
        assert!(world.post_sg_params[&root].get("оттенок").is_none());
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
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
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
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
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
    /// дефолты layout'а < .gmat < оверрайд объекта; секция с оверрайдом
    /// SurfaceMat берёт значения своего материала.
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
        // .gmat с шейдером графа и материальным значением mat_g = 0.4.
        let root = world.load_shader_graph(&t.gsg).unwrap();
        let mut mat = crate::graphon_material::GraphonMaterial::new("мат");
        mat.shader = Some(crate::scene::GesRef {
            uid: root,
            path: t.gsg.clone(),
        });
        mat.custom_params.insert("mat_g".into(), 0.4);
        let gmat_path = t.root.join("m.gmat").to_string_lossy().replace('\\', "/");
        std::fs::write(&gmat_path, mat.to_gmat_string().unwrap()).unwrap();
        let mu = world.load_material_asset(&gmat_path).unwrap();

        let mk_object =
            |id: u64,
             mesh: MeshId,
             asset: u64,
             mat_params: std::collections::BTreeMap<String, f32>| WorldObject {
                component_metadata: Default::default(),
                gameplay: Default::default(),
                nav_source: false,
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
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
                    material: graphon_render::snapshot::MaterialSnapshot::default(),
                    transparent: false,
                    cast_shadows: true,
                    sg_params: Default::default(),
                    material_params: mat_params,
                    material_asset: asset,
                    surface_mats: Default::default(),
                    surface_params: Default::default(),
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
        // 1: значение .gmat без оверрайда → 0.4; 2: оверрайд объекта → 0.9;
        // 3: без ассета → дефолт 0.6; секция 1 — SurfaceMat 0.2.
        let mut ovr = std::collections::BTreeMap::new();
        ovr.insert("mat_g".to_string(), 0.9f32);
        let mut sm_params = std::collections::BTreeMap::new();
        sm_params.insert("mat_g".to_string(), 0.2f32);
        world.instances.push(mk_object(
            crate::scene::new_scene_id(),
            MeshId::CUBE,
            mu,
            Default::default(),
        ));
        world.instances.push(mk_object(
            crate::scene::new_scene_id(),
            MeshId::CUBE,
            mu,
            ovr,
        ));
        let mut third = mk_object(crate::scene::new_scene_id(), two, 0, Default::default());
        third.instance.surface_mats.insert(
            1,
            crate::world::SurfaceMat {
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                sg_params: Default::default(),
                material_asset: mu,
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
            "значение .gmat"
        );
        assert_eq!(
            snap.custom_params.material_values[1],
            0.9f32.to_bits(),
            "оверрайд объекта сильнее ассета"
        );
        assert_eq!(
            snap.custom_params.material_values[2],
            0.6f32.to_bits(),
            "без ассета и оверрайда — дефолт layout'а"
        );
        assert_eq!(
            snap.custom_params.material_values[3],
            0.2f32.to_bits(),
            "секция с оверрайдом SurfaceMat берёт значения своего материала"
        );
    }

    /// 43: материал-ассет определяет снапшот — PBR/шейдер/значения из
    /// .gmat (custom_params ассета сильнее дефолтов layout'а, оверрайды
    /// объекта сильнее ассета); без ассета — inline-материал.
    #[test]
    fn planar_material_binding_extracts_from_scene_not_asset() {
        let temp = TempInst::new("planar_material_binding");
        let gmat = temp.root.join("receiver.gmat");
        let text = crate::graphon_material::GraphonMaterial::new("receiver").to_gmat_string().unwrap();
        std::fs::write(&gmat, &text).unwrap();
        let mut scene = SceneData::demo();
        let plane_id = u64::MAX - 128;
        scene.groups.push(crate::scene::SceneGroup {
            id: plane_id, name: "mirror".into(), scale: [1.0; 3],
            reflection_plane: Some(crate::scene::SceneReflectionPlane::default()), ..Default::default()
        });
        let mut world = World::from_scene_in(&scene, &AssetRegistry::empty());
        let material = world.load_material_asset(&gmat.to_string_lossy()).unwrap();
        let receiver = &mut world.instances[0];
        let receiver_id = receiver.id;
        receiver.instance.material_asset = material;
        receiver.instance.surface_mats.clear();
        let read = |world: &World| {
            let frame = world.extract(1.0, 60., 0.1, 200.);
            let id = frame.instances.iter().find(|r| r.object_id == receiver_id).unwrap().material.planar_plane_id;
            (id, frame.planar_slot_for_material(id))
        };
        assert_eq!(read(&world).0, None);
        world.set_planar_material_binding(material, Some(plane_id));
        assert_eq!(read(&world), (Some(plane_id), 2));
        let saved = SceneData::from_world(&world).to_ges_string(None).unwrap();
        let restored = SceneData::from_ges_str(&saved, &AssetRegistry::empty()).unwrap();
        assert_eq!(restored.planar_material_bindings.get(&material), Some(&plane_id));
        world.groups.retain(|group| group.id != plane_id);
        assert_eq!(read(&world), (Some(plane_id), 0));
        world.set_planar_material_binding(material, None);
        assert_eq!(read(&world).0, None);
        assert!(!SceneData::from_world(&world).to_ges_string(None).unwrap().contains("planar_material_bindings"));
        assert_eq!(std::fs::read_to_string(gmat).unwrap(), text);
    }

    #[test]
    fn extract_material_asset_overrides_inline() {
        use crate::world::WorldObject;
        use graphon_render::mesh::MeshId;
        use graphon_render::shader_graph::SgParamValue;
        let t = TempInst::new("gmat");
        let mut world = empty_world();
        world.instances.clear();
        let root = world.load_shader_graph(&t.gsg).unwrap();
        // .gmat: шейдер — граф, PBR, значения ассета поверх дефолтов.
        let mut mat = crate::graphon_material::GraphonMaterial::new("тест");
        mat.shader = Some(crate::scene::GesRef {
            uid: 0,
            path: t.gsg.clone(),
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
                component_metadata: Default::default(),
                gameplay: Default::default(),
                nav_source: false,
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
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
                    reflection_probes: Default::default(),
                    reflection_probe_anchor: 0,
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
        // A legacy transparent mesh must not suppress an opaque asset's graph.
        world.instances[0].instance.transparent = true;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(!snap.instances[0].transparent);
        // Объект 1: PBR/шейдер из ассета.
        let m0 = &snap.instances[0].material;
        assert_eq!(m0.shader, root, "шейдер из ассета");
        assert_eq!(m0.albedo, glam::Vec3::new(0.2, 0.4, 0.8), "PBR из ассета");
        assert!(
            (m0.roughness - 0.25).abs() < 1e-6,
            "шероховатость из ассета"
        );
        // Значения: ассет (0.7) сильнее дефолта layout'а (0.6).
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

        // Section assets override the base material and legacy mesh flags.
        mat.transparent = true;
        mat.shader = None;
        let glass_path = t.root.join("transparent.gmat");
        std::fs::write(&glass_path, mat.to_gmat_string().unwrap()).unwrap();
        let glass_rel = glass_path.to_string_lossy().replace('\\', "/");
        let glass_uid = world.load_material_asset(&glass_rel).unwrap();
        let section = |material_asset, transparent| crate::world::SurfaceMat {
            material: Default::default(),
            sg_params: Default::default(),
            material_asset,
            material_params: Default::default(),
            transparent,
        };
        world.instances[0].instance.material_asset = glass_uid;
        world.instances[0]
            .instance
            .surface_mats
            .insert(0, section(muid, true));
        world.instances[1]
            .instance
            .surface_mats
            .insert(0, section(glass_uid, false));
        world.instances[2].instance.transparent = true;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(!snap.instances[0].transparent);
        assert_eq!(snap.instances[0].material.shader, root);
        assert!(snap.instances[1].transparent);
        assert!(snap.instances[2].transparent);

        // A section without an asset owns its explicit inline type as well.
        world.instances[0]
            .instance
            .surface_mats
            .insert(0, section(0, false));
        world.instances[1]
            .instance
            .surface_mats
            .insert(0, section(0, true));
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(!snap.instances[0].transparent);
        assert!(snap.instances[1].transparent);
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
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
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
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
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
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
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
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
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
