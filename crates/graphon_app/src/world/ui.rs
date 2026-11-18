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
        let path = on_disk(rel);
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

    /// Собрать рантаймы UI мира из ui_src: экранный мега-документ
    /// (глобальный + канвасы space=screen, как в Этапах 1–4) и, отдельно,
    /// рантаймы ВСЕХ мировых канвасов (Этап 4.10 — квады в мире; волна
    /// 4.15 — несколько: каждый в свою текстуру/квад, порядок (order, id)
    /// совпадает с порядком снапшота). Битый/отсутствующий канвас — WARN и
    /// пропуск, остальное рисуется.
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
        // Канвасы сущностей с пространством: screen — в мега-документ
        // (порядок (order, id)), world — в отдельный рантайм.
        let mut canvases: Vec<(i32, u64, String, crate::scene::CanvasSpace, [f32; 2])> =
            Vec::new();
        let mut collect = |id: u64, c: &crate::scene::SceneCanvas| {
            // Док не назначен (свежий «＋Canvas» до выбора .gui) — тихий
            // пропуск, иначе WARN на каждый rebuild.
            if c.doc.is_empty() {
                return;
            }
            canvases.push((c.order, id, c.doc.clone(), c.space, c.world_size))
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
        canvases.sort_by_key(|(order, id, _, _, _)| (*order, *id));
        // Мировые канвасы — в свои рантаймы (viewport = размер их текстуры
        // UI_WORLD_SIZE). Паритет экранного: локаль, шрифты, картинки.
        // Порядок — тот же (order, id); он же — порядок снапшота/текстур.
        let mut world_rts: Vec<crate::world::WorldCanvas> = Vec::new();
        for (_, id, rel, space, size) in &canvases {
            if *space != crate::scene::CanvasSpace::World {
                continue;
            }
            match self.ui_src.get(rel) {
                Some(doc) => {
                    let mut doc = doc.clone();
                    resolve_loc(&mut doc, &self.ui_lang);
                    let mut runtime = build_runtime(doc);
                    runtime.set_viewport(crate::world::UI_WORLD_SIZE);
                    load_doc_images(&mut runtime);
                    world_rts.push(crate::world::WorldCanvas {
                        entity: *id,
                        size: *size,
                        runtime,
                    });
                }
                None => log::warn!("мировой канвас #{id}: документ «{rel}» не загружен"),
            }
        }
        for (_, id, rel, space, _) in canvases {
            if space == crate::scene::CanvasSpace::World {
                continue;
            }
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
        } else {
            resolve_loc(&mut mega, &self.ui_lang);
            let mut runtime = build_runtime(mega);
            load_doc_images(&mut runtime);
            *self.ui.borrow_mut() = Some(runtime);
        }
        *self.ui_world.borrow_mut() = world_rts;
        // Рантаймы пересобраны — кеш data-binding неактуален (свежая
        // синхронизация следующим тиком; починенные пути оживут).
        self.ui_binding_cache.clear();
    }

    /// Точка указателя в px документа мирового канваса (Этап 4.10;
    /// волна 4.15 — несколько): луч из камеры через пиксель → пересечение
    /// с плоскостью квада КАЖДОГО мирового канваса (XY сущности-носителя,
    /// нормаль +Z локальная) → UV → px текстуры (UI_WORLD_SIZE).
    /// Конвенция ориентации: local +Y квада — верх канваса (паритет
    /// шейдера ui_quad.wgsl). Перекрывающиеся квады — БЛИЖАЙШЕЕ попадание
    /// (по t вдоль луча). Возврат (сущность, px, py); None — мимо всех
    /// квадов или мировых канвасов нет.
    pub fn world_canvas_pointer(
        &self,
        pixel: (f32, f32),
        size: (u32, u32),
    ) -> Option<(u64, f32, f32)> {
        let wc = self.ui_world.borrow();
        if wc.is_empty() {
            return None;
        }
        let (fov, near, far) = self.view_params();
        let (origin, dir) = self.screen_ray(pixel, size, fov, near, far);
        let mut best: Option<(f32, u64, f32, f32)> = None;
        for w in wc.iter() {
            let Some(m) = self.world_transform_of(w.entity) else {
                continue;
            };
            let inv = m.inverse();
            let lo = inv.transform_point3(origin);
            let ld = inv.transform_vector3(dir);
            if ld.z.abs() < 1e-6 {
                continue;
            }
            let t = -lo.z / ld.z;
            if t < 0.0 {
                continue;
            }
            let hit = lo + ld * t;
            let u = hit.x / w.size[0] + 0.5;
            let v = 0.5 - hit.y / w.size[1];
            if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
                continue;
            }
            if best.is_none_or(|(bt, _, _, _)| t < bt) {
                best = Some((
                    t,
                    w.entity,
                    u * crate::world::UI_WORLD_SIZE[0],
                    v * crate::world::UI_WORLD_SIZE[1],
                ));
            }
        }
        best.map(|(_, entity, px, py)| (entity, px, py))
    }

    /// Data-binding (Этап 4, волна 4.2): переменные графов сущностей →
    /// свойства элементов их канвасов. Вызывается в конце play_bg_tick —
    /// после тиков графов, чтобы читать записанные ими переменные. Запись
    /// идёт только при изменении значения (кеш); ошибки пути — WARN с
    /// кешированием (не спамит каждый кадр; чистится в rebuild_ui).
    pub(crate) fn sync_ui_bindings(&mut self) {
        if self.ui.borrow().is_none() && self.ui_world.borrow().is_empty() {
            return;
        }
        // Канвасы с пространством: экранные пишутся в мега-рантайм с
        // префиксом `#<id>/`, мировые (Этап 4.10, волна 4.15) — каждый
        // в свой рантайм без префикса (документы не мержатся).
        let mut canvases: Vec<(u64, crate::scene::CanvasSpace, Vec<(String, String)>)> =
            Vec::new();
        let mut collect = |id: u64,
                           c: &crate::scene::SceneCanvas,
                           out: &mut Vec<(
            u64,
            crate::scene::CanvasSpace,
            Vec<(String, String)>,
        )>| {
            if !c.bindings.is_empty() {
                out.push((
                    id,
                    c.space,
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
        for (id, space, binds) in canvases {
            for (var, path) in binds {
                let Some(value) = self.bg_var(id, &var) else {
                    continue; // нет графа/переменной — свойство не трогаем
                };
                let key = (id, var.clone());
                if self.ui_binding_cache.get(&key) == Some(&value) {
                    continue;
                }
                let full = if space == crate::scene::CanvasSpace::World {
                    path.clone()
                } else {
                    format!("#{id}/{path}")
                };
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
                let written = if space == crate::scene::CanvasSpace::World {
                    let mut uiw = self.ui_world.borrow_mut();
                    match uiw.iter_mut().find(|w| w.entity == id) {
                        Some(w) => w.runtime.set_property(&full, converted).is_ok(),
                        None => false,
                    }
                } else {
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
pub fn reload_ui_doc_if_active(world: &mut World, rel: &str) -> Result<(), String> {
    let is_active = world.ui_doc.as_deref() == Some(rel) || world.canvas_of_any(rel);
    if !is_active {
        return Ok(());
    }
    world.load_ui_source(rel)
}

/// Путь rel на диске: читатель .ges даёт assets/-префикс (ловушка Этапа 3,
/// паритет behavior-ссылок) — при join с корнем его снимаем. Ключи ui_src
/// остаются с префиксом (lookup симметричен).
fn on_disk(rel: &str) -> std::path::PathBuf {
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

/// Картинки Image/NineSlice (Этап 4.7): уникальные rel-пути из документа →
/// декодинг PNG → слоты UI-атласа (до первой раскладки/bake).
fn load_doc_images(runtime: &mut graphon_ui::UiRuntime) {
    let mut image_rels: Vec<String> = Vec::new();
    for el in &runtime.doc().elements {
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
