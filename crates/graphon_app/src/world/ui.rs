//! Игровой UI: загрузка `.gui`-документов в ЕДИНЫЙ рантайм мира
//! (Этап 1, docs/ui.md — документ уровня settings.ui_doc; Этап 3 —
//! канвасы объектов: документ каждой сущности с компонентом Canvas
//! мержится в рантайм с префиксом `#<id>/`, см. UiDocument::append_prefixed).
//! Шрифты — из assets/fonts: ключ "default" резолвится в
//! roboto-regular.ttf (Apache-2.0, скачан с зеркала jsdelivr), остальные
//! ключи — `<key>.ttf`. Документ парсится serde_yaml_ng; раскладка и bake —
//! в graphon_ui (renderer-agnostic).

use crate::world::World;
use std::path::Path;

fn fonts_root() -> std::path::PathBuf {
    crate::asset_mounts::resolve_rel("fonts")
        .unwrap_or_else(|| Path::new(crate::asset_ids::ASSETS_ROOT).join("fonts"))
}

impl World {
    /// Канвас сущности (Этап 4): компонент Canvas живёт на объекте,
    /// пустышке или камере. Some — есть, писать/читать свойства с префиксом
    /// `#<id>/`; None — сущность адресует глобальный UI сцены.
    pub(crate) fn canvas_of(&self, entity: u64) -> Option<&crate::scene::SceneCanvas> {
        self.instances
            .iter()
            .find(|o| o.id == entity)
            .and_then(|o| o.canvas.as_ref())
            .or_else(|| {
                self.groups
                    .iter()
                    .find(|g| g.id == entity)
                    .and_then(|g| g.canvas.as_ref())
            })
            .or_else(|| {
                self.cameras
                    .iter()
                    .find(|c| c.id == entity)
                    .and_then(|c| c.canvas.as_ref())
            })
    }

    /// Есть ли среди канвасов сущностей документ `rel` (объекты/пустышки/
    /// камеры) — фильтр реимпорта .gui вотчером.
    pub(crate) fn canvas_of_any(&self, rel: &str) -> bool {
        let hit = |c: &crate::scene::SceneCanvas| c.doc == rel;
        self.instances
            .iter()
            .any(|e| e.canvas.as_ref().is_some_and(hit))
            || self
                .groups
                .iter()
                .any(|e| e.canvas.as_ref().is_some_and(hit))
            || self
                .cameras
                .iter()
                .any(|e| e.canvas.as_ref().is_some_and(hit))
    }

    /// Догрузить UI-источник с диска и пересобрать рантайм.
    pub fn load_ui_source(&mut self, rel: &str) -> Result<(), String> {
        let path = on_disk(rel);
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let doc: graphon_ui::UiDocument =
            serde_yaml_ng::from_str(&text).map_err(|e| format!("разбор .gui: {e}"))?;
        self.ui_src.insert(rel.to_string(), doc);
        self.rebuild_ui();
        Ok(())
    }

    /// Применить правку документа из строки (undo/redo дизайнера, Этап 2:
    /// снапшоты без диска). rel — глобальный документ или канвас объекта.
    pub fn apply_ui_source_str(&mut self, rel: &str, text: &str) -> Result<(), String> {
        let doc: graphon_ui::UiDocument =
            serde_yaml_ng::from_str(text).map_err(|e| format!("разбор .gui: {e}"))?;
        self.ui_src.insert(rel.to_string(), doc);
        self.rebuild_ui();
        Ok(())
    }

    /// Собрать экранный рантайм UI мира из ui_src: мега-документ
    /// (глобальный + канвасы сущностей, как в Этапах 1–4). Битый/отсутствующий
    /// канвас — WARN и пропуск, остальное рисуется.
    pub(crate) fn rebuild_ui(&mut self) {
        let mut mega = graphon_ui::UiDocument {
            version: 1,
            params: Vec::new(),
            elements: Vec::new(),
            animations: Vec::new(),
        };
        if let Some(rel) = self.ui_doc.clone() {
            match self.ui_src.get(&rel) {
                Some(doc) => {
                    mega = doc.clone();
                }
                None => log::warn!("UI-документ «{rel}» не загружен — пропуск"),
            }
        }
        // Канвасы сущностей — в мега-документ (порядок (order, id)).
        let mut canvases: Vec<(i32, u64, String)> = Vec::new();
        let mut collect = |id: u64, c: &crate::scene::SceneCanvas| {
            // Док не назначен (свежий «＋Canvas» до выбора .gui) — тихий
            // пропуск, иначе WARN на каждый rebuild.
            if c.doc.is_empty() {
                return;
            }
            canvases.push((c.order, id, c.doc.clone()))
        };
        for o in &self.instances {
            if let Some(c) = &o.canvas {
                collect(o.id, c);
            }
        }
        for g in &self.groups {
            if let Some(c) = &g.canvas {
                collect(g.id, c);
            }
        }
        for c in &self.cameras {
            if let Some(k) = &c.canvas {
                collect(c.id, k);
            }
        }
        canvases.sort_by_key(|(order, id, _)| (*order, *id));
        for (_, id, rel) in canvases {
            match self.ui_src.get(&rel) {
                Some(doc) => {
                    if let Err(e) = mega.append_prefixed(&format!("#{id}/"), doc) {
                        log::warn!("канвас #{id} («{rel}»): {e}");
                    }
                }
                None => log::warn!("канвас #{id}: документ «{rel}» не загружен — пропуск"),
            }
        }
        // UI-фрагменты (11-20): раскрыть слоты ссылок на внешние .gui с
        // подстановкой параметров — до локали/рантайма (картинки/шрифты/
        // easing собираются из мега уже раскрытым). Кеш на rebuild: .gui
        // маленькие, чтение дёшево; вотчер ловит правки фрагментов
        // (reload_ui_doc_if_active сканирует использования).
        {
            let mut frag_cache: std::collections::HashMap<
                String,
                Result<graphon_ui::UiDocument, String>,
            > = std::collections::HashMap::new();
            let mut frag_loader = |rel: &str| -> Result<graphon_ui::UiDocument, String> {
                if let Some(r) = frag_cache.get(rel) {
                    return r.clone();
                }
                let r = std::fs::read_to_string(on_disk(rel))
                    .map_err(|e| format!("{rel}: {e}"))
                    .and_then(|t| serde_yaml_ng::from_str(&t).map_err(|e| format!("разбор: {e}")));
                frag_cache.insert(rel.to_string(), r.clone());
                r
            };
            mega.expand_fragments(&mut frag_loader);
        }
        if mega.elements.is_empty() {
            *self.ui.borrow_mut() = None;
        } else {
            // Keep the expanded author source and dependency index in the
            // runtime. Hot reload/theme updates patch only presentation fields.
            let (session, mut styled, issues) = graphon_ui::UiStyleSession::compile(
                mega,
                &mut |rel| {
                    let source = std::fs::read_to_string(on_disk(rel))
                        .map_err(|e| format!("cannot read {rel}: {e}"))?;
                    let sheet = graphon_ui::UiStyleSheet::from_yaml(&source)?;
                    sheet.validate_all_rules().map_err(|e| e.join("; "))?;
                    Ok(sheet)
                },
                &self.ui_theme_override,
            );
            for issue in issues {
                log::warn!("UI style [{}]: {}", issue.element, issue.message);
            }
            resolve_loc(&mut styled, &self.ui_lang);
            let mut runtime = build_runtime(styled);
            if session.has_styles() {
                runtime.install_style_session(session);
            }
            load_doc_images(&mut runtime);
            load_doc_ease_curves(&mut runtime);
            *self.ui.borrow_mut() = Some(runtime);
        }
        // Рантайм пересобран — кеш data-binding неактуален (свежая
        // синхронизация следующим тиком; починенные пути оживут).
        self.ui_binding_cache.clear();
    }

    /// Data-binding (Этап 4, волна 4.2): переменные графов сущностей →
    /// свойства элементов их канвасов. Вызывается в конце play_bg_tick —
    /// после тиков графов, чтобы читать записанные ими переменные. Запись
    /// идёт только при изменении значения (кеш); ошибки пути — WARN с
    /// кешированием (не спамит каждый кадр; чистится в rebuild_ui).
    pub(crate) fn sync_ui_bindings(&mut self) {
        if self.ui.borrow().is_none() {
            return;
        }
        // Канвасы пишутся в мега-рантайм с префиксом `#<id>/`.
        let mut canvases: Vec<(u64, Vec<(String, String)>)> = Vec::new();
        let mut collect = |id: u64,
                           c: &crate::scene::SceneCanvas,
                           out: &mut Vec<(u64, Vec<(String, String)>)>| {
            if !c.bindings.is_empty() {
                out.push((
                    id,
                    c.bindings
                        .iter()
                        .map(|b| (b.var.clone(), b.path.clone()))
                        .collect(),
                ));
            }
        };
        for o in &self.instances {
            if let Some(c) = &o.canvas {
                collect(o.id, c, &mut canvases);
            }
        }
        for g in &self.groups {
            if let Some(c) = &g.canvas {
                collect(g.id, c, &mut canvases);
            }
        }
        for c in &self.cameras {
            if let Some(k) = &c.canvas {
                collect(c.id, k, &mut canvases);
            }
        }
        for (id, binds) in canvases {
            for (var, path) in binds {
                let Some(value) = self.bg_var(id, &var) else {
                    continue; // нет графа/переменной — свойство не трогаем
                };
                let key = (id, var.clone());
                if self.ui_binding_cache.get(&key) == Some(&value) {
                    continue;
                }
                let full = format!("#{id}/{path}");
                let converted = match &value {
                    crate::behavior_graph::BgValue::F32(v) => graphon_ui::UiValue::F32(*v),
                    crate::behavior_graph::BgValue::Str(v) => graphon_ui::UiValue::Str(v.clone()),
                    crate::behavior_graph::BgValue::Bool(v) => graphon_ui::UiValue::Bool(*v),
                    crate::behavior_graph::BgValue::Vec3(v) => {
                        graphon_ui::UiValue::Color([v[0], v[1], v[2], 1.0])
                    }
                    other => {
                        log::warn!("биндинг UI «{var}»→«{path}» (канвас #{id}): тип {other:?} не поддержан");
                        self.ui_binding_cache.insert(key, value);
                        continue;
                    }
                };
                let mut ui = self.ui.borrow_mut();
                let written = match ui.as_mut() {
                    Some(rt) => rt.set_property(&full, converted).is_ok(),
                    None => return,
                };
                if !written {
                    log::warn!(
                        "биндинг UI «{var}»→«{path}» (канвас #{id}): элемент/поле не найдены"
                    );
                }
                self.ui_binding_cache.insert(key, value);
            }
        }
    }
}

/// Загрузить/пересобрать UI-рантайм из rel-пути `.gui` (assets-root).
/// Документ становится глобальным документом сцены.
pub fn load_ui_doc(world: &mut World, rel: &str) -> Result<(), String> {
    world.ui_doc = Some(rel.to_string());
    world.load_ui_source(rel)
}

/// Загрузить все UI-источники сцены: глобальный документ + канвасы
/// сущностей (объекты, пустышки, камеры). Точка входа из загрузчика мира
/// (world/load.rs).
pub fn load_scene_ui(world: &mut World) {
    // Порядок важен: канвасы грузим ПЕРВЫМИ — каждый load_ui_source
    // пересобирает рантайм, и ранний rebuild (по глобальному ui_doc) иначе
    // WARN'ит про ещё не загруженные канвасы (шум с Этапа 4.1).
    let mut canvas_rels: Vec<String> = Vec::new();
    let mut collect = |c: &crate::scene::SceneCanvas| {
        if !canvas_rels.contains(&c.doc) {
            canvas_rels.push(c.doc.clone());
        }
    };
    for c in world
        .instances
        .iter()
        .filter_map(|e| e.canvas.as_ref())
        .chain(world.groups.iter().filter_map(|e| e.canvas.as_ref()))
        .chain(world.cameras.iter().filter_map(|e| e.canvas.as_ref()))
    {
        collect(c);
    }
    for rel in &canvas_rels {
        if let Err(e) = world.load_ui_source(rel) {
            log::warn!("канвас «{rel}»: {e}");
        }
    }
    // Глобальный документ последним: его rebuild видит все канвасы.
    if let Some(rel) = world.ui_doc.clone() {
        if let Err(e) = world.load_ui_source(&rel) {
            log::warn!("UI-документ «{rel}»: {e}");
        }
    }
}

/// Пересобрать рантайм, только если `rel` — активный документ сцены
/// (сохранение из дизайнера и правки вотчера чужого .gui не трогают мир).
/// Этап 3: актуален и для .gui канвасов объектов — реимпорт их ловит.
/// UI-фрагменты (11-20): пересбор и когда `rel` включён как фрагмент в
/// любой документ сцены (прямо — или косвенно: в мире есть хоть один
/// фрагмент, тогда правка любого .gui пересобирает — вложенные включения
/// иначе протухали бы молча).
pub fn reload_ui_doc_if_active(world: &mut World, rel: &str) -> Result<(), String> {
    let is_active = world.ui_doc.as_deref() == Some(rel)
        || world.canvas_of_any(rel)
        || (rel.ends_with(".gui") && world_uses_fragments(world));
    if !is_active {
        return Ok(());
    }
    // Фрагмент: ui_src не трогаем (релоадер читает .gui с диска сам),
    // пересобираем рантайм — раскрытие свежее.
    if world.ui_doc.as_deref() != Some(rel) && !world.canvas_of_any(rel) {
        world.rebuild_ui();
        return Ok(());
    }
    world.load_ui_source(rel)
}

/// Resolve linked style sheets with a per-rebuild asset cache in graphon_ui.
/// The result is a runtime-only copy; errors are nonfatal and localized.
pub(crate) fn apply_ui_styles(doc: &mut graphon_ui::UiDocument) {
    let issues = graphon_ui::resolve_ui_styles(doc, &mut |rel| {
        let data =
            std::fs::read_to_string(on_disk(rel)).map_err(|e| format!("cannot read {rel}: {e}"))?;
        let sheet = graphon_ui::UiStyleSheet::from_yaml(&data)?;
        sheet.validate_all_rules().map_err(|e| e.join("; "))?;
        Ok(sheet)
    });
    for issue in issues {
        log::warn!("UI style [{}]: {}", issue.element, issue.message);
    }
}

/// Incrementally reload only users of the changed .gstyle, including
/// styles introduced by nested fragments. Never reset live input or rebuild
/// the entire UI when an unrelated style sheet changes.
pub(crate) fn reload_ui_style_if_active(world: &mut World, rel: &str) -> Result<(), String> {
    let rel = graphon_ui::normalize_ui_style_path(rel)?;
    let mut live = world.ui.borrow_mut();
    let Some(runtime) = live.as_mut() else {
        return Ok(());
    };
    if !runtime.uses_style_sheet(&rel) {
        return Ok(());
    }
    // Parse and validate before touching the compiled stylesheet cache.
    let data = std::fs::read_to_string(on_disk(&rel)).map_err(|e| format!("{rel}: {e}"))?;
    let new_sheet = graphon_ui::UiStyleSheet::from_yaml(&data)?;
    new_sheet.validate_all_rules().map_err(|e| e.join("; "))?;
    let report = runtime.reload_style_sheet(&rel, new_sheet)?;
    if report.resources_changed {
        load_runtime_style_resources(runtime);
    }
    log::debug!(
        "UI style reload {rel}: {} elements evaluated, {} properties changed",
        report.evaluated_elements,
        report.changed_properties,
    );
    Ok(())
}

impl World {
    /// Switch the runtime-wide UI theme without changing the saved .gui,
    /// active text fields, focus, animations or other live widget state.
    /// Explicit per-element Style.theme bindings have priority.
    pub fn set_ui_theme(&mut self, theme: &str) -> Result<graphon_ui::UiStyleUpdate, String> {
        if self.ui_theme_override == theme {
            return Ok(graphon_ui::UiStyleUpdate::default());
        }
        let report = {
            let mut active = self.ui.borrow_mut();
            if let Some(runtime) = active.as_mut() {
                let report = runtime.set_style_theme(theme)?;
                if report.resources_changed {
                    load_runtime_style_resources(runtime);
                }
                report
            } else {
                graphon_ui::UiStyleUpdate::default()
            }
        };
        self.ui_theme_override = theme.to_string();
        Ok(report)
    }

    pub fn ui_theme(&self) -> &str {
        &self.ui_theme_override
    }
}

/// Load any new fonts and UI images introduced by a theme/style change.
/// Font registrations are incremental to preserve already rasterized atlas
/// glyph indices (recreating CosmicFonts would invalidate those indices).
pub(crate) fn load_runtime_style_resources(runtime: &mut graphon_ui::UiRuntime) {
    let needed: Vec<String> = collect_font_keys(runtime.doc())
        .into_iter()
        .map(str::to_string)
        .collect();
    for key in needed {
        if runtime.fonts_mut().has_font(&key) {
            continue;
        }
        let file = if key == "default" {
            "roboto-regular.ttf".to_string()
        } else {
            format!("{key}.ttf")
        };
        let path = font_disk_path(&file);
        match std::fs::read(&path) {
            Ok(bytes) => {
                if let Err(e) = runtime.fonts_mut().add_font(&key, bytes) {
                    log::warn!("UI style font {key}: {e}");
                }
            }
            Err(e) => log::warn!("UI style font {key} ({file}): {e}"),
        }
        let gpath = font_disk_path(&format!("{key}.gtex"));
        if gpath.is_file() {
            if let Some(font) = crate::tex_codec::read_gtex_font(&gpath)
                .and_then(|(img, fnt)| msdf_font_from_gtex(&img, &fnt))
            {
                runtime.fonts_mut().add_msdf_font(&key, font);
            }
        }
    }
    load_doc_images(runtime);
}

/// Есть ли в документах сцены хотя бы один слот UI-фрагмента.
fn world_uses_fragments(world: &World) -> bool {
    world.ui_src.values().any(doc_has_fragment)
}

/// Документ содержит компонент-слот Fragment (не важно, с каким path).
fn doc_has_fragment(doc: &graphon_ui::UiDocument) -> bool {
    doc.elements.iter().any(|e| {
        e.components
            .iter()
            .any(|c| matches!(c, graphon_ui::Component::Fragment(_)))
    })
}

/// Путь rel на диске: читатель .ges даёт assets/-префикс (ловушка Этапа 3,
/// паритет behavior-ссылок) — при join с корнем его снимаем. Ключи ui_src
/// остаются с префиксом (lookup симметричен). Через `asset_mounts` проходит
/// override модами (и базовый путь в плеере).
pub(crate) fn on_disk(rel: &str) -> std::path::PathBuf {
    if let Some(p) = crate::asset_mounts::resolve_asset(rel) {
        return p;
    }
    ui_assets_root().join(rel.strip_prefix("assets/").unwrap_or(rel))
}

/// Корень assets для загрузок UI (картинки, словари локали). В тестах —
/// абсолютный путь от CARGO_MANIFEST_DIR: процессный cwd крутят параллельные
/// cwd-тесты (ловушка test-infra-cwd), UI-загрузки не должны от них зависеть
/// (иначе чужой chdir ломает rebuild_ui и флакает соседние UI-тесты).
pub(crate) fn ui_assets_root() -> std::path::PathBuf {
    #[cfg(test)]
    {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets")
    }
    #[cfg(not(test))]
    {
        Path::new(crate::asset_ids::ASSETS_ROOT).to_path_buf()
    }
}

/// Прочитать и декодировать PNG картинки UI (assets-root). Возвращает
/// (RGBA8, w, h) — как ожидает `UiRuntime::image_slot`.
fn load_ui_image(rel: &str) -> Result<(Vec<u8>, u32, u32), String> {
    let path = on_disk(rel);
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    crate::gltf::decode_png_rgba_bytes(&bytes)
}

/// Словарь локализации UI (Этап 4.8): `assets/ui/loc/<lang>.yaml`, flat map
/// ключ→строка. Отсутствующий файл — пустая таблица (сцена без словарей —
/// норма: '@key' останутся ключами, WARN сработает на резолве).
fn load_loc_table(lang: &str) -> std::collections::HashMap<String, String> {
    let rel = format!("ui/loc/{lang}.yaml");
    let path = on_disk(&rel);
    let Ok(bytes) = std::fs::read(&path) else {
        return std::collections::HashMap::new();
    };
    serde_yaml_ng::from_slice(&bytes).unwrap_or_else(|e| {
        log::warn!("словарь локали UI «{rel}»: разбор: {e}");
        std::collections::HashMap::new()
    })
}

/// Локализация (Этап 4.8): '@key' в Text/Button резолвится по словарю
/// assets/ui/loc/<lang>.yaml. Проход ДО сборки шрифтов/рантайма: шейпится
/// уже переведённая строка. Нет ключа/словаря — WARN разово, ключ остаётся.
fn resolve_loc(doc: &mut graphon_ui::UiDocument, lang: &str) {
    let loc = load_loc_table(lang);
    for el in &mut doc.elements {
        for c in &mut el.components {
            let text = match c {
                graphon_ui::Component::Text(t) if t.value.starts_with('@') => Some(&mut t.value),
                graphon_ui::Component::Button(b) if b.text.starts_with('@') => Some(&mut b.text),
                _ => None,
            };
            if let Some(text) = text {
                let key = text[1..].trim();
                match loc.get(key) {
                    Some(s) => *text = s.clone(),
                    None => {
                        log::warn!("локаль UI «{key}» (язык «{lang}») не найдена — оставлен ключ")
                    }
                }
            }
        }
    }
}

/// Рантайм из документа: шрифты (локаль уже применена вызывающим).
fn build_runtime(doc: graphon_ui::UiDocument) -> graphon_ui::UiRuntime {
    let fonts = collect_fonts(&doc);
    graphon_ui::UiRuntime::new(doc, fonts)
}

/// Картинки Image/NineSlice/текстур Button (Этап 4.7 + сталкер-меню
/// 11-20): уникальные rel-пути из документа → декодинг PNG → слоты
/// UI-атласа (до первой раскладки/bake).
pub(crate) fn load_doc_images(runtime: &mut graphon_ui::UiRuntime) {
    let mut image_rels: Vec<String> = Vec::new();
    for el in &runtime.doc().elements {
        for c in &el.components {
            let mut push = |rel: &str| {
                if !image_rels.iter().any(|r| r == rel) {
                    image_rels.push(rel.to_string());
                }
            };
            match c {
                graphon_ui::Component::Image(im) if !im.texture.is_empty() => {
                    push(&im.texture);
                }
                graphon_ui::Component::NineSlice(ns) if !ns.texture.is_empty() => {
                    push(&ns.texture);
                }
                // Все непустые состояния кнопки: fallback-цепочки разрешает
                // бейк, в атлас нужен каждый упомянутый файл.
                graphon_ui::Component::Button(b) => {
                    for t in [&b.image, &b.hover_image, &b.pressed_image] {
                        if !t.is_empty() {
                            push(t);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    for rel in image_rels {
        match load_ui_image(&rel) {
            Ok((rgba, w, h)) => {
                if runtime.atlas_mut().image_slot(&rel, w, h, rgba).is_none() {
                    log::warn!(
                        "UI-картинка «{rel}» не влезла в атлас {size}²",
                        size = graphon_ui::UiRuntime::ATLAS_SIZE
                    );
                }
            }
            Err(e) => log::warn!("UI-картинка «{rel}»: {e}"),
        }
    }
}

/// Кастомные easing-кривые (волна 2): уникальные .gecv из
/// `AnimEase::Curve` треков анимаций → LUT в рантайм (детерминированный
/// сэмпл при r = 0.5 для Between-режимов). Дизайнер зовёт из set_doc.
pub(crate) fn load_doc_ease_curves(runtime: &mut graphon_ui::UiRuntime) {
    let mut rels: Vec<String> = Vec::new();
    for anim in &runtime.doc().animations {
        for track in &anim.tracks {
            for key in &track.keys {
                if let graphon_ui::AnimEase::Curve { asset } = &key.ease {
                    if !asset.is_empty() && !rels.iter().any(|r| r == asset) {
                        rels.push(asset.clone());
                    }
                }
            }
        }
    }
    for rel in rels {
        let path = on_disk(&rel);
        match std::fs::read_to_string(&path) {
            Ok(text) => match crate::curve::CurveAsset::from_gecv_str(&text) {
                Ok(crate::curve::CurveAsset::Curve { curve }) => {
                    runtime.set_ease_curve(&rel, curve.bake_lut());
                }
                Ok(_) => log::warn!("UI easing «{rel}»: ассет — градиент, жду кривую"),
                Err(e) => log::warn!("UI easing «{rel}»: разбор .gecv: {e}"),
            },
            Err(e) => log::warn!("UI easing «{rel}» не прочитан: {e}"),
        }
    }
}

/// Ключ шрифта компонента, если он выводит текст и ключ не пустой.
fn component_font(component: &graphon_ui::Component) -> Option<&str> {
    let key = match component {
        graphon_ui::Component::Text(c) => &c.font,
        graphon_ui::Component::Button(c) => &c.font,
        graphon_ui::Component::CheckBox(c) => &c.font,
        graphon_ui::Component::RadioButton(c) => &c.font,
        graphon_ui::Component::Tabs(c) => &c.font,
        graphon_ui::Component::TextInput(c) => &c.font,
        graphon_ui::Component::Dropdown(c) => &c.font,
        graphon_ui::Component::Tooltip(c) => &c.font,
        graphon_ui::Component::RichText(c) => &c.font,
        _ => return None,
    };
    (!key.is_empty()).then_some(key.as_str())
}

/// Уникальные непустые ключи шрифтов всех текстовых компонентов документа.
fn collect_font_keys(doc: &graphon_ui::UiDocument) -> Vec<&str> {
    let mut keys = Vec::new();
    let components = doc
        .elements
        .iter()
        .flat_map(|element| element.components.iter());
    for key in components.filter_map(component_font) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

fn font_disk_path(file: &str) -> std::path::PathBuf {
    crate::asset_mounts::resolve_asset(&format!("fonts/{file}"))
        .unwrap_or_else(|| fonts_root().join(file))
}

/// Собрать шрифты документа: уникальные непустые ключи всех текстовых
/// компонентов → fontdb. «default» и опциональные `.gtex` обрабатываются ниже.
pub(crate) fn collect_fonts(doc: &graphon_ui::UiDocument) -> graphon_ui::CosmicFonts {
    let mut fonts = graphon_ui::CosmicFonts::new();
    for key in collect_font_keys(doc) {
        let file = if key == "default" {
            "roboto-regular.ttf".to_string()
        } else {
            format!("{key}.ttf")
        };
        let fpath = font_disk_path(&file);
        match std::fs::read(&fpath) {
            Ok(data) => {
                if let Err(e) = fonts.add_font(key, data) {
                    log::warn!("шрифт UI «{key}» ({file}): {e}");
                }
            }
            Err(e) => log::warn!("шрифт UI «{key}» ({file}): {e}"),
        }
        // MSDF-плашки (волна 3 текста, docs/ui.md): опциональный `{key}.gtex`
        // рядом с TTF — глифы из его таблицы рисуются плашками, остальные
        // bitmap-фолбэком. Нет файла — не ошибка, шрифт bitmap-only.
        let gpath = font_disk_path(&format!("{key}.gtex"));
        if gpath.is_file() {
            let loaded = crate::tex_codec::read_gtex_font(&gpath)
                .and_then(|(img, fnt)| msdf_font_from_gtex(&img, &fnt));
            match loaded {
                Some(font) => {
                    fonts.add_msdf_font(key, font);
                }
                None => {
                    log::warn!("MSDF-шрифт UI «{key}» ({gpath:?}): битый/нет чанка GFNT/не Rgba8")
                }
            }
        }
    }
    fonts
}

/// Собрать `graphon_ui::MsdfFont` из декодированного `.gtex`-шрифта.
/// None — формат не тот (уровень 0 должен быть чистым RGBA8). Экспортирована
/// для смоук-бинов (паритет с путём collect_fonts).
pub fn msdf_font_from_gtex(
    img: &crate::tex_codec::GtexImage,
    fnt: &crate::tex_codec::GtexFont,
) -> Option<graphon_ui::MsdfFont> {
    if img.format != crate::tex_codec::GtexFormat::Rgba8 || img.levels.is_empty() {
        return None;
    }
    let glyphs: std::collections::HashMap<u16, graphon_ui::MsdfGlyph> = fnt
        .glyphs
        .iter()
        .map(|g| {
            (
                g.glyph_id,
                graphon_ui::MsdfGlyph {
                    plate: g.plate,
                    inner: g.inner,
                    bounds: g.bounds,
                    advance: g.advance,
                    range_em: g.range_em,
                },
            )
        })
        .collect();
    Some(graphon_ui::MsdfFont {
        image: img.levels[0].data.clone(),
        side: img.width,
        plate_px: fnt.plate_px,
        glyphs,
    })
}

#[cfg(test)]
mod tests {
    use super::collect_font_keys;
    use graphon_ui::{
        Button, CheckBox, Component, Dropdown, RadioButton, RichText, Tabs, Text, TextInput,
        Tooltip, UiDocument,
    };

    #[test]
    fn collects_every_font_component_once_and_skips_empty_keys() {
        let components = [
            Component::Text(Text::default()),
            Component::Button(Button {
                font: "button".into(),
                ..Default::default()
            }),
            Component::CheckBox(CheckBox {
                font: "checkbox".into(),
                ..Default::default()
            }),
            Component::RadioButton(RadioButton {
                font: "radio".into(),
                ..Default::default()
            }),
            Component::Tabs(Tabs {
                font: "tabs".into(),
                ..Default::default()
            }),
            Component::TextInput(TextInput {
                font: "input".into(),
                ..Default::default()
            }),
            Component::Dropdown(Dropdown {
                font: "dropdown".into(),
                ..Default::default()
            }),
            Component::Tooltip(Tooltip {
                font: "tooltip".into(),
                ..Default::default()
            }),
            Component::RichText(RichText {
                font: "rich".into(),
                ..Default::default()
            }),
        ];
        let mut doc = UiDocument {
            version: 1,
            params: Vec::new(),
            elements: Vec::new(),
            animations: Vec::new(),
        };
        doc.add_element(None, "fonts");
        doc.elements[0].components.extend(components.clone());
        doc.elements[0].components.extend(components);
        doc.elements[0].components.push(Component::Text(Text {
            font: String::new(),
            ..Default::default()
        }));

        assert_eq!(
            collect_font_keys(&doc),
            vec![
                "default", "button", "checkbox", "radio", "tabs", "input", "dropdown", "tooltip",
                "rich",
            ]
        );
    }
}
