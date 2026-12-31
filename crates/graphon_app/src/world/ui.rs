//! Игровой UI: загрузка `.gui`-документов в ЕДИНЫЙ рантайм мира
//! (Этап 1, docs/ui.md — документ уровня settings.ui_doc; Этап 3 —
//! канвасы объектов: документ каждой сущности с компонентом Canvas
//! мержится в рантайм с префиксом `#<id>/`, см. UiDocument::append_prefixed).
//! Шрифты — из assets/fonts: ключ "default" резолвится в
//! roboto-regular.ttf (Apache-2.0, скачан с зеркала jsdelivr), остальные
//! ключи — `<key>.ttf`. Документ парсится serde_yaml_ng; раскладка и bake —
//! в graphon_ui (renderer-agnostic).

use crate::world::World;

mod vehicle_hud;
mod vehicle_offroad;
mod vehicle_winch;
use std::path::Path;
pub(crate) use vehicle_hud::AdvancedModeState;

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
        self.cache_ui_source(rel)?;
        self.rebuild_ui();
        Ok(())
    }

    fn cache_ui_source(&mut self, rel: &str) -> Result<(), String> {
        let path = on_disk(rel);
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let doc: graphon_ui::UiDocument =
            serde_yaml_ng::from_str(&text).map_err(|e| format!("разбор .gui: {e}"))?;
        self.ui_src.insert(rel.to_string(), doc);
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
        // Regional screen documents never replace the base HUD or each other.
        for (region, rel) in &self.alife_region_ui {
            if let Some(doc) = self.ui_src.get(rel) {
                if let Err(e) = mega.append_prefixed(&format!("@region/{}/", region.get()), doc) {
                    log::warn!("A-Life regional UI: {e}");
                }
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
            // Resolve every UI target at rebuild time instead of parsing paths
            // on each tick. A source may bind to multiple different controls.
            let mut specs = Vec::new();
            let mut schemas = Vec::new();
            let mut item_mounts = Vec::new();
            let mut collect = |id: u64, canvas: &crate::scene::SceneCanvas| {
                for mount in &canvas.item_templates {
                    item_mounts.push((id, mount.clone()));
                }
                if !canvas.view_model.is_empty() {
                    schemas.push((id, canvas.view_model.clone()));
                }
                for binding in &canvas.bindings {
                    specs.push(graphon_ui::UiBindingSpec {
                        owner: id,
                        source: binding.var.clone(),
                        path: format!("#{id}/{}", binding.path),
                        mode: binding.mode,
                        trigger: binding.update_trigger,
                    });
                }
            };
            for object in &self.instances {
                if let Some(canvas) = &object.canvas {
                    collect(object.id, canvas);
                }
            }
            for group in &self.groups {
                if let Some(canvas) = &group.canvas {
                    collect(group.id, canvas);
                }
            }
            for camera in &self.cameras {
                if let Some(canvas) = &camera.canvas {
                    collect(camera.id, canvas);
                }
            }
            // Native ListView/GridView components declare their collection and
            // template directly inside .gui; no manual canvas mount required.
            let mut native_views = Vec::new();
            for element in &runtime.doc().elements {
                if let Some((_, layout)) = graphon_ui::UiCollectionLayout::from_element(element) {
                    let owner = element
                        .name
                        .strip_prefix('#')
                        .and_then(|path| path.split_once('/'))
                        .and_then(|(id, _)| id.parse::<u64>().ok())
                        .unwrap_or(0);
                    native_views.push((owner, element.name.clone(), layout));
                }
            }
            // Native view configuration takes priority over legacy manual
            // mounts. Do not mount two presenters into the same host.
            let native_hosts: std::collections::HashSet<String> = native_views
                .iter()
                .map(|(_, host, _)| host.clone())
                .collect();
            item_mounts
                .retain(|(id, mount)| !native_hosts.contains(&format!("#{id}/{}", mount.host)));
            for spec in specs {
                if let Err(error) = runtime.install_binding(spec) {
                    log::warn!("UI binding: {error}");
                }
            }
            for (owner, path) in schemas {
                let schema = std::fs::read_to_string(on_disk(&path))
                    .map_err(|error| error.to_string())
                    .and_then(|source| graphon_ui::UiViewModelSchema::from_yaml(&source));
                match schema {
                    Ok(schema) => {
                        if let Err(error) = runtime.view_models_mut().register(owner, schema) {
                            log::warn!("ViewModel #{owner} ({path}): {error}");
                        }
                    }
                    Err(error) => log::warn!("ViewModel #{owner} ({path}): {error}"),
                }
            }
            // Template assets are cached by file path and shared across
            // all instances. A nested template references another .guit path.
            if !item_mounts.is_empty() || !native_views.is_empty() {
                let mut library = graphon_ui::UiItemTemplateLibrary::default();
                let mut visited = std::collections::HashSet::new();
                for (_, mount) in &item_mounts {
                    if let Err(error) = load_item_template_asset(
                        &mount.template,
                        &mut library,
                        &mut visited,
                        &self.ui_theme_override,
                    ) {
                        log::warn!("UI item template '{}': {error}", mount.template);
                    }
                }
                for (_, host, layout) in &native_views {
                    let template = match layout {
                        graphon_ui::UiCollectionLayout::List(config) => {
                            &config.collection.item_template
                        }
                        graphon_ui::UiCollectionLayout::Grid(config) => {
                            &config.collection.item_template
                        }
                        graphon_ui::UiCollectionLayout::Legacy { .. } => continue,
                    };
                    if let Err(error) = load_item_template_asset(
                        template,
                        &mut library,
                        &mut visited,
                        &self.ui_theme_override,
                    ) {
                        log::warn!("UI collection view '{host}': {error}");
                    }
                }
                preload_item_template_fonts(&mut runtime, &library);
                let library = std::sync::Arc::new(library);
                for (id, mount) in item_mounts {
                    let host = format!("#{id}/{}", mount.host);
                    let presenter = graphon_ui::UiItemPresenter::new(
                        id,
                        mount.collection,
                        host,
                        mount.template,
                        mount.row_step,
                        std::sync::Arc::clone(&library),
                    );
                    match presenter {
                        Ok(presenter) => {
                            if let Err(error) = runtime.install_item_presenter(presenter) {
                                log::warn!("UI item presenter #{id}: {error}");
                            }
                        }
                        Err(error) => log::warn!("UI item presenter #{id}: {error}"),
                    }
                }
                for (id, host, layout) in native_views {
                    match graphon_ui::UiItemPresenter::from_collection_view(
                        id,
                        host.clone(),
                        layout,
                        std::sync::Arc::clone(&library),
                    ) {
                        Ok(presenter) => {
                            if let Err(error) = runtime.install_item_presenter(presenter) {
                                log::warn!("UI collection view {host}: {error}");
                            }
                        }
                        Err(error) => log::warn!("UI collection view {host}: {error}"),
                    }
                }
                for error in runtime.sync_item_templates().0 {
                    log::warn!("UI item template: {error}");
                }
            }
            load_doc_images(&mut runtime);
            runtime.take_template_resources_dirty();
            load_doc_ease_curves(&mut runtime);
            *self.ui.borrow_mut() = Some(runtime);
            for object in &self.instances {
                if object.active_gameplay("ItemContainer").is_some() {
                    if let Err(error) = self.sync_inventory_view_model(object.id) {
                        log::warn!("inventory #{}: {error}", object.id);
                    }
                }
            }
        }
    }

    /// Sync Behavior-owned state into typed UI ViewModels. The bindings
    /// themselves are compiled on rebuild; revisions guard individual targets.
    pub(crate) fn sync_ui_bindings(&mut self) {
        vehicle_hud::reconcile(self);
        if self.ui.borrow().is_none() {
            return;
        }
        let mut sources = std::collections::BTreeSet::new();
        let mut hud_owners = Vec::new();
        let mut collect = |id: u64, canvas: &crate::scene::SceneCanvas| {
            if vehicle_hud::owns_canvas(canvas) {
                hud_owners.push(id);
                return;
            }
            for binding in &canvas.bindings {
                sources.insert((id, binding.var.clone()));
            }
        };
        for object in &self.instances {
            if let Some(canvas) = &object.canvas {
                collect(object.id, canvas);
            }
        }
        for group in &self.groups {
            if let Some(canvas) = &group.canvas {
                collect(group.id, canvas);
            }
        }
        for camera in &self.cameras {
            if let Some(canvas) = &camera.canvas {
                collect(camera.id, canvas);
            }
        }
        for (owner, name) in sources {
            let source = match name.as_str() {
                "@inspect_active" => Some(crate::behavior_graph::BgValue::Bool(
                    self.inspect_session.is_some(),
                )),
                "@interaction_prompt" => {
                    let prompt = self
                        .interaction_focus
                        .filter(|_| self.inspect_session.is_none())
                        .and_then(|focus| {
                            self.instances
                                .iter()
                                .find(|object| object.id == focus.target)
                        })
                        .and_then(|object| object.interactable.as_ref())
                        .map_or("", |component| component.prompt.as_str());
                    Some(crate::behavior_graph::BgValue::Str(prompt.into()))
                }
                _ => self.bg_var(owner, &name),
            };
            let Some(value) = source else {
                continue;
            };
            let declared_type = {
                let ui = self.ui.borrow();
                ui.as_ref()
                    .and_then(|runtime| runtime.view_models().instance(owner))
                    .and_then(|model| model.schema().properties.get(&name))
                    .map(|property| property.ty)
            };
            let value = match value {
                crate::behavior_graph::BgValue::F32(v)
                    if declared_type == Some(graphon_ui::UiVmType::Int)
                        && v.is_finite()
                        && v.fract() == 0.0
                        && v >= i64::MIN as f32
                        && v < i64::MAX as f32 =>
                {
                    graphon_ui::UiVmValue::Int(v as i64)
                }
                crate::behavior_graph::BgValue::F32(v) => graphon_ui::UiVmValue::Float(v),
                crate::behavior_graph::BgValue::Str(v) => graphon_ui::UiVmValue::String(v),
                crate::behavior_graph::BgValue::Bool(v) => graphon_ui::UiVmValue::Bool(v),
                crate::behavior_graph::BgValue::Vec3(v)
                    if declared_type == Some(graphon_ui::UiVmType::Color) =>
                {
                    graphon_ui::UiVmValue::Color([v[0], v[1], v[2], 1.0])
                }
                crate::behavior_graph::BgValue::Vec3(v) => graphon_ui::UiVmValue::Vec3(v),
                _ => continue,
            };
            if let Some(ui) = self.ui.borrow_mut().as_mut() {
                if let Err(error) = ui.view_models_mut().ingest(owner, &name, value) {
                    log::warn!("ViewModel #{owner}.{name}: {error}");
                }
            }
        }
        // Publish the possession-selected vehicle before applying one-way bindings.
        let hud = (!hud_owners.is_empty()).then(|| vehicle_hud::VehicleHudState::from_world(self));
        if let Some(hud) = &hud {
            hud.remember_map(self);
        }
        if let Some(ui) = self.ui.borrow_mut().as_mut() {
            if let Some(hud) = hud {
                for &owner in &hud_owners {
                    if ui.view_models().instance(owner).is_some() {
                        hud.publish(ui.view_models_mut(), owner);
                        hud.publish_map(ui, owner);
                    }
                }
            }
            for result in ui.view_models_mut().flush_collection_commands() {
                if let Err(error) = result {
                    log::warn!("UI collection command: {error}");
                }
            }
            for error in ui.sync_view_model_bindings() {
                log::warn!("UI binding: {error}");
            }
            if let Some(target) = self.vehicle_advanced.take_scroll_target() {
                for owner in hud_owners {
                    ui.scroll_child_into_view(&format!("#{owner}/{target}"));
                }
            }
            let (errors, _) = ui.sync_item_templates();
            for error in errors {
                log::warn!("UI item template: {error}");
            }
            if ui.take_template_resources_dirty() {
                load_doc_images(ui);
            }
        }
    }

    pub(crate) fn vehicle_hud_owns_navigation(&self) -> bool {
        vehicle_hud::owns_navigation(self)
    }

    pub(super) fn offroad_trailer_brake(&self, chassis: u64) -> bool {
        self.vehicle_object_index(chassis).is_some_and(|index| {
            self.instances[index]
                .tags
                .iter()
                .any(|tag| tag == "vehicle.trailer")
                && self.vehicle_advanced.offroad.trailer_brake(chassis)
        })
    }

    pub(super) fn step_vehicle_winch(&mut self, dt: f32) {
        vehicle_hud::reconcile(self);
        let mut winch = std::mem::take(&mut self.vehicle_advanced.winch);
        winch.step(self, dt);
        self.vehicle_advanced.winch = winch;
        let mut offroad = std::mem::take(&mut self.vehicle_advanced.offroad);
        offroad.step(self, dt);
        self.vehicle_advanced.offroad = offroad;
    }

    pub(crate) fn update_vehicle_advanced(&mut self, input: &crate::input::InputState) -> bool {
        vehicle_hud::update_input(self, input)
    }

    pub(crate) fn handle_vehicle_hud_event(&mut self, event: &graphon_ui::UiEvent) -> bool {
        vehicle_hud::handle_event(self, event)
    }

    /// The UI has changed: write to the authoritative Behavior variable
    /// before allowing the ViewModel revision to advance.
    pub(crate) fn apply_ui_binding_event(&mut self, event: &graphon_ui::UiEvent) {
        let writes = self
            .ui
            .borrow()
            .as_ref()
            .map(|ui| ui.binding_writes_for_event(event))
            .unwrap_or_default();
        let mut rejected = false;
        for write in writes {
            let write = match write {
                Ok(write) => write,
                Err(error) => {
                    rejected = true;
                    log::warn!("UI two-way binding: {error}");
                    continue;
                }
            };
            match self.apply_inventory_ui_selection(write.owner, &write.source, &write.value) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => {
                    rejected = true;
                    log::warn!("UI inventory selection: {error}");
                    continue;
                }
            }
            let Some(current) = self.bg_var(write.owner, &write.source) else {
                // A declared ViewModel may be an independent source (e.g. UI
                // settings). Behavior ownership is optional, not mandatory.
                let result = self.ui.borrow_mut().as_mut().map(|ui| {
                    ui.view_models_mut()
                        .set(write.owner, &write.source, write.value)
                });
                match result {
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        rejected = true;
                        log::warn!("UI ViewModel write: {error}");
                    }
                    None => rejected = true,
                }
                continue;
            };
            let converted = match (&current, &write.value) {
                (crate::behavior_graph::BgValue::F32(_), graphon_ui::UiVmValue::Float(v)) => {
                    Some(crate::behavior_graph::BgValue::F32(*v))
                }
                (crate::behavior_graph::BgValue::F32(_), graphon_ui::UiVmValue::Int(v))
                    if (-16_777_216..=16_777_216).contains(v) =>
                {
                    Some(crate::behavior_graph::BgValue::F32(*v as f32))
                }
                (crate::behavior_graph::BgValue::Str(_), graphon_ui::UiVmValue::String(v)) => {
                    Some(crate::behavior_graph::BgValue::Str(v.clone()))
                }
                (crate::behavior_graph::BgValue::Bool(_), graphon_ui::UiVmValue::Bool(v)) => {
                    Some(crate::behavior_graph::BgValue::Bool(*v))
                }
                (crate::behavior_graph::BgValue::Vec3(_), graphon_ui::UiVmValue::Vec3(v)) => {
                    Some(crate::behavior_graph::BgValue::Vec3(*v))
                }
                (crate::behavior_graph::BgValue::Vec3(_), graphon_ui::UiVmValue::Color(v)) => {
                    Some(crate::behavior_graph::BgValue::Vec3([v[0], v[1], v[2]]))
                }
                _ => None,
            };
            let Some(converted) = converted else {
                rejected = true;
                log::warn!(
                    "UI binding #{}.{}: incompatible widget and Behavior types",
                    write.owner,
                    write.source
                );
                continue;
            };
            if current == converted {
                continue;
            }
            if self.bg_set_var(write.owner, &write.source, converted) {
                if let Some(ui) = self.ui.borrow_mut().as_mut() {
                    if let Err(error) =
                        ui.view_models_mut()
                            .ingest(write.owner, &write.source, write.value)
                    {
                        log::warn!("ViewModel write: {error}");
                    }
                }
            } else {
                rejected = true;
            }
        }
        if rejected {
            if let Some(ui) = self.ui.borrow_mut().as_mut() {
                for error in ui.restore_binding_event(&event.path) {
                    log::warn!("UI binding recovery: {error}");
                }
            }
        }
    }
}

/// Load a reusable template and its nested asset references once per rebuild.
/// Asset names are canonical relative paths, preventing duplicate loads.
pub(crate) fn load_item_template_asset(
    rel: &str,
    library: &mut graphon_ui::UiItemTemplateLibrary,
    visiting: &mut std::collections::HashSet<String>,
    theme: &str,
) -> Result<(), String> {
    if library.template(rel).is_some() {
        return Ok(());
    }
    if !visiting.insert(rel.to_string()) {
        return Err(format!("recursive item-template asset '{rel}'"));
    }
    let source =
        std::fs::read_to_string(on_disk(rel)).map_err(|error| format!("{rel}: {error}"))?;
    let mut template = graphon_ui::UiItemTemplate::from_yaml(&source)?;
    template.name = rel.to_string();
    for child in &template.nested {
        load_item_template_asset(&child.template, library, visiting, theme)?;
    }
    // Resolve stylesheet classes/variants once for the cached definition,
    // rather than separately for every live row.
    let doc = graphon_ui::UiDocument {
        version: 1,
        params: Vec::new(),
        animations: Vec::new(),
        elements: template.elements.clone(),
    };
    let (_, styled, issues) = graphon_ui::UiStyleSession::compile(
        doc,
        &mut |style_rel| {
            let source =
                std::fs::read_to_string(on_disk(style_rel)).map_err(|error| error.to_string())?;
            let style = graphon_ui::UiStyleSheet::from_yaml(&source)?;
            style
                .validate_all_rules()
                .map_err(|errors| errors.join("; "))?;
            Ok(style)
        },
        theme,
    );
    for issue in issues {
        log::warn!(
            "UI item template {} [{}]: {}",
            rel,
            issue.element,
            issue.message
        );
    }
    template.elements = styled.elements;
    library.register(template)?;
    visiting.remove(rel);
    Ok(())
}

pub(crate) fn preload_item_template_fonts(
    runtime: &mut graphon_ui::UiRuntime,
    library: &graphon_ui::UiItemTemplateLibrary,
) {
    let mut keys = std::collections::BTreeSet::new();
    for template in library.all_templates() {
        for element in &template.elements {
            for component in &element.components {
                if let Some(key) = component_font(component) {
                    keys.insert(key.to_string());
                }
            }
        }
    }
    for key in keys {
        if runtime.fonts_mut().has_font(&key) {
            continue;
        }
        let font_file = if key == "default" {
            "roboto-regular.ttf".to_string()
        } else {
            format!("{key}.ttf")
        };
        match std::fs::read(font_disk_path(&font_file)) {
            Ok(data) => {
                if let Err(error) = runtime.fonts_mut().add_font(&key, data) {
                    log::warn!("UI template font {key}: {error}");
                }
            }
            Err(error) => log::warn!("UI template font {key}: {error}"),
        }
        let gtex = font_disk_path(&format!("{key}.gtex"));
        if gtex.is_file() {
            if let Some(font) = crate::tex_codec::read_gtex_font(&gtex)
                .and_then(|(img, data)| msdf_font_from_gtex(&img, &data))
            {
                runtime.fonts_mut().add_msdf_font(&key, font);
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
    // Collect every source before compiling bindings. A partial runtime
    // reports valid sibling canvases as missing and resets their ViewModels.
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
    if let Some(rel) = &world.ui_doc {
        if !canvas_rels.contains(rel) {
            canvas_rels.push(rel.clone());
        }
    }
    if canvas_rels.is_empty() {
        return;
    }
    for rel in &canvas_rels {
        if let Err(e) = world.cache_ui_source(rel) {
            log::warn!("UI-документ «{rel}»: {e}");
        }
    }
    world.rebuild_ui();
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
        if runtime
            .atlas()
            .uv(&graphon_ui::AtlasKey::Image(rel.clone()))
            .is_some()
        {
            continue;
        }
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
