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
    Path::new(crate::asset_ids::ASSETS_ROOT).join("fonts")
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
            || self.groups.iter().any(|e| e.canvas.as_ref().is_some_and(hit))
            || self
                .cameras
                .iter()
                .any(|e| e.canvas.as_ref().is_some_and(hit))
    }

    /// Догрузить UI-источник с диска и пересобрать рантайм.
    pub fn load_ui_source(&mut self, rel: &str) -> Result<(), String> {
        let path = Path::new(crate::asset_ids::ASSETS_ROOT).join(rel);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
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

    /// Собрать единый рантайм UI мира из ui_src: глобальный документ
    /// (world.ui_doc) первым, затем канвасы сущностей (объекты, пустышки,
    /// камеры) в порядке (order, id) — Этап 4: order решает перекрытие,
    /// при равных — id (стабильно). Позже смержен — выше в z-порядке, ввод
    /// адресует верхний. Битый/отсутствующий канвас — WARN и пропуск,
    /// остальное рисуется.
    pub(crate) fn rebuild_ui(&mut self) {
        let mut mega = graphon_ui::UiDocument {
            version: 1,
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
        let mut canvases: Vec<(i32, u64, String)> = Vec::new();
        for (order, id, doc) in self
            .instances
            .iter()
            .filter_map(|o| o.canvas.as_ref().map(|c| (c.order, o.id, c.doc.clone())))
        {
            canvases.push((order, id, doc));
        }
        for (order, id, doc) in self
            .groups
            .iter()
            .filter_map(|g| g.canvas.as_ref().map(|c| (c.order, g.id, c.doc.clone())))
        {
            canvases.push((order, id, doc));
        }
        for (order, id, doc) in self
            .cameras
            .iter()
            .filter_map(|c| c.canvas.as_ref().map(|k| (k.order, c.id, k.doc.clone())))
        {
            canvases.push((order, id, doc));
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
        if mega.elements.is_empty() {
            *self.ui.borrow_mut() = None;
            self.ui_binding_cache.clear();
            return;
        }
        // Локализация (Этап 4.8): '@key' в Text/Button резолвится по словарю
        // assets/ui/loc/<ui_lang>.yaml (flat map ключ→строка). Проход ДО
        // сборки шрифтов/рантайма: шейпится уже переведённая строка. Нет
        // ключа/словаря — WARN разово на rebuild, ключ остаётся как есть.
        let loc = load_loc_table(&self.ui_lang);
        for el in &mut mega.elements {
            for c in &mut el.components {
                let text = match c {
                    graphon_ui::Component::Text(t) if t.value.starts_with('@') => {
                        Some(&mut t.value)
                    }
                    graphon_ui::Component::Button(b) if b.text.starts_with('@') => {
                        Some(&mut b.text)
                    }
                    _ => None,
                };
                if let Some(text) = text {
                    let key = text[1..].trim();
                    match loc.get(key) {
                        Some(s) => *text = s.clone(),
                        None => log::warn!(
                            "локаль UI «{key}» (язык «{}») не найдена — оставлен ключ",
                            self.ui_lang
                        ),
                    }
                }
            }
        }
        // Картинки Image/NineSlice (Этап 4.7): уникальные rel-пути из
        // мега-документа → декодинг PNG → слоты UI-атласа. Пути —
        // относительно assets/ (как ключи шрифтов). Битый файл — WARN,
        // квад не печётся (ядро предупреждает разово).
        let mut image_rels: Vec<String> = Vec::new();
        for el in &mega.elements {
            for c in &el.components {
                let rel = match c {
                    graphon_ui::Component::Image(im) if !im.texture.is_empty() => {
                        Some(im.texture.as_str())
                    }
                    graphon_ui::Component::NineSlice(ns) if !ns.texture.is_empty() => {
                        Some(ns.texture.as_str())
                    }
                    _ => None,
                };
                if let Some(rel) = rel {
                    if !image_rels.iter().any(|r| r == rel) {
                        image_rels.push(rel.to_string());
                    }
                }
            }
        }
        let fonts = collect_fonts(&mega);
        let mut runtime = graphon_ui::UiRuntime::new(mega, fonts);
        for rel in image_rels {
            match load_ui_image(&rel) {
                Ok((rgba, w, h)) => {
                    if runtime.atlas_mut().image_slot(&rel, w, h, rgba).is_none() {
                        log::warn!("UI-картинка «{rel}» не влезла в атлас {size}²",
                            size = graphon_ui::UiRuntime::ATLAS_SIZE);
                    }
                }
                Err(e) => log::warn!("UI-картинка «{rel}»: {e}"),
            }
        }
        *self.ui.borrow_mut() = Some(runtime);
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
        let mut canvases: Vec<(u64, Vec<(String, String)>)> = Vec::new();
        let mut collect =
            |id: u64, c: &crate::scene::SceneCanvas, out: &mut Vec<(u64, Vec<(String, String)>)>| {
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
                    crate::behavior_graph::BgValue::Str(v) => {
                        graphon_ui::UiValue::Str(v.clone())
                    }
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
                let written = {
                    let mut ui = self.ui.borrow_mut();
                    let Some(rt) = ui.as_mut() else {
                        return;
                    };
                    rt.set_property(&full, converted).is_ok()
                };
                if !written {
                    log::warn!("биндинг UI «{var}»→«{path}» (канвас #{id}): элемент/поле не найдены");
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
    if let Some(rel) = world.ui_doc.clone() {
        if let Err(e) = world.load_ui_source(&rel) {
            log::warn!("UI-документ «{rel}»: {e}");
        }
    }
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
    for rel in canvas_rels {
        if let Err(e) = world.load_ui_source(&rel) {
            log::warn!("канвас «{rel}»: {e}");
        }
    }
    world.rebuild_ui();
}

/// Пересобрать рантайм, только если `rel` — активный документ сцены
/// (сохранение из дизайнера и правки вотчера чужого .gui не трогают мир).
/// Этап 3: актуален и для .gui канвасов объектов — реимпорт их ловит.
pub fn reload_ui_doc_if_active(world: &mut World, rel: &str) -> Result<(), String> {
    let is_active = world.ui_doc.as_deref() == Some(rel) || world.canvas_of_any(rel);
    if !is_active {
        return Ok(());
    }
    world.load_ui_source(rel)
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
    let path = ui_assets_root().join(rel);
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    crate::gltf::decode_png_rgba_bytes(&bytes)
}

/// Словарь локализации UI (Этап 4.8): `assets/ui/loc/<lang>.yaml`, flat map
/// ключ→строка. Отсутствующий файл — пустая таблица (сцена без словарей —
/// норма: '@key' останутся ключами, WARN сработает на резолве).
fn load_loc_table(lang: &str) -> std::collections::HashMap<String, String> {
    let rel = format!("ui/loc/{lang}.yaml");
    let path = ui_assets_root().join(&rel);
    let Ok(bytes) = std::fs::read(&path) else {
        return std::collections::HashMap::new();
    };
    serde_yaml_ng::from_slice(&bytes).unwrap_or_else(|e| {
        log::warn!("словарь локали UI «{rel}»: разбор: {e}");
        std::collections::HashMap::new()
    })
}

/// Собрать шрифты документа: уникальные ключи Text/Button → fontdb.
pub(crate) fn collect_fonts(doc: &graphon_ui::UiDocument) -> graphon_ui::CosmicFonts {
    let mut fonts = graphon_ui::CosmicFonts::new();
    let mut keys: Vec<String> = Vec::new();
    for el in &doc.elements {
        for c in &el.components {
            match c {
                graphon_ui::Component::Text(t) => {
                    if !keys.contains(&t.font) {
                        keys.push(t.font.clone());
                    }
                }
                graphon_ui::Component::Button(b) => {
                    if !keys.contains(&b.font) {
                        keys.push(b.font.clone());
                    }
                }
                _ => {}
            }
        }
    }
    for key in keys {
        let file = if key == "default" {
            "roboto-regular.ttf".to_string()
        } else {
            format!("{key}.ttf")
        };
        let fpath = fonts_root().join(&file);
        match std::fs::read(&fpath) {
            Ok(data) => {
                if let Err(e) = fonts.add_font(&key, data) {
                    log::warn!("шрифт UI «{key}» ({file}): {e}");
                }
            }
            Err(e) => log::warn!("шрифт UI «{key}» ({file}): {e}"),
        }
    }
    fonts
}
