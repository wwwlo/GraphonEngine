//! Scene-global material stack. A row is a scene slot, never a stage-local parameter page.
use super::{EditorSession, World};
use crate::post_stage_ui::{hint, label};
use graphon_render::shader_graph::{PostStage, SgKind};
use std::collections::BTreeMap;
use std::path::Path;

pub(super) fn controls(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Глобальные пост-материалы")
        .id_salt("scene_global_post_materials")
        .show(ui, |ui| {
            ui.weak("Список активной сцены, общий для её камер. Стадия задаётся в свойствах Post Graph.");
            let editable = !world.playing && !session.sequence_editor.preview;
            ui.add_enabled_ui(editable, |ui| material_list(ui, world, session));
            if !editable {
                ui.weak("Правка доступна после остановки Play или предпросмотра.");
            }
        });
}

fn stage_of(world: &World, uid: u64) -> Option<PostStage> {
    if let Some(code) = world.shader_codes.get(&uid) {
        return (code.kind == SgKind::Post).then_some(PostStage::HdrStack);
    }
    world
        .shader_graphs
        .get(&uid)
        .filter(|g| g.kind == SgKind::Post)
        .map(|g| g.post_stage)
}

fn name_of(world: &World, uid: u64) -> String {
    if let Some(graph) = world.shader_graphs.get(&uid) {
        if !graph.name.is_empty() {
            return graph.name.clone();
        }
    }
    world
        .shader_rel_of(uid)
        .and_then(|rel| Path::new(&rel).file_name()?.to_str().map(str::to_string))
        .unwrap_or_else(|| format!("UID {uid}"))
}

fn material_list(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let ids = world.post_graph_uids.clone();
    let limit = graphon_render::resources::SG_POST_PARAM_PAGES;
    if ids.len() > limit {
        ui.weak(format!(
            "В кадре используются только первые {limit} загруженных материалов."
        ));
    }
    let mut next = None;
    for stage in PostStage::ALL.into_iter().map(Some).chain([None]) {
        let slots: Vec<_> = (0..ids.len())
            .filter(|&i| stage_of(world, ids[i]) == stage)
            .collect();
        if slots.is_empty() {
            continue;
        }
        if let Some(s) = stage {
            ui.strong(label(s)).on_hover_text(hint(s));
        } else {
            ui.strong("Недоступны");
        }
        for (row, &i) in slots.iter().enumerate() {
            let uid = ids[i];
            ui.push_id(("global_post", uid, i), |ui| {
                ui.horizontal(|ui| {
                    for (arrow, target, tooltip) in [
                        (
                            "↑",
                            row.checked_sub(1).and_then(|r| slots.get(r)),
                            "Раньше внутри стадии",
                        ),
                        ("↓", slots.get(row + 1), "Позже внутри стадии"),
                    ] {
                        if ui
                            .add_enabled(
                                stage.is_some() && target.is_some(),
                                egui::Button::new(arrow).small(),
                            )
                            .on_hover_text(tooltip)
                            .clicked()
                        {
                            if let Some(&j) = target {
                                let mut after = ids.clone();
                                after.swap(i, j);
                                next = Some(after);
                            }
                        }
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text("Убрать из сцены")
                        .clicked()
                    {
                        let mut after = ids.clone();
                        after.remove(i);
                        next = Some(after);
                    }
                    let name = name_of(world, uid);
                    ui.add(egui::Label::new(&name).truncate())
                        .on_hover_text(world.shader_rel_of(uid).unwrap_or(name));
                });
                parameter_controls(ui, world, session, uid);
            });
        }
    }
    if let Some(index) = session.scene_index(session.active_scene()) {
        for key in session.scenes[index].unresolved_post(world) {
            ui.add(egui::Label::new(format!("Недоступен: {key}")).truncate())
                .on_hover_text(format!("{key}\nНе исполняется; ссылка сохранена в сцене."));
        }
    }
    if let Some(after) = next {
        session.push_post(world, after);
    }
    if ui
        .add_enabled(
            ids.len() < limit,
            egui::Button::new("Добавить пост-материал…"),
        )
        .on_disabled_hover_text("Пост-цепочка заполнена")
        .clicked()
    {
        choose_asset(world, session);
    }
    if !ids.is_empty() && ui.small_button("Убрать все доступные").clicked() {
        session.push_post(world, Vec::new());
    }
}

fn choose_asset(world: &mut World, session: &mut EditorSession) {
    let Ok(root) = Path::new(crate::asset_ids::ASSETS_ROOT).canonicalize() else {
        session.add_toast(crate::toast::Kind::Error, "Папка assets проекта недоступна");
        return;
    };
    let Some(file) = rfd::FileDialog::new()
        .set_title("Глобальный пост-материал сцены")
        .set_directory(&root)
        .add_filter("Post Graph / Post shader", &["gsg", "wgsl"])
        .pick_file()
    else {
        return;
    };
    let rel = file.canonicalize().ok().and_then(|p| {
        p.strip_prefix(&root)
            .ok()?
            .to_str()
            .map(|s| s.replace('\\', "/"))
    });
    if let Some(rel) = rel {
        session.add_post_graph(world, &rel);
    } else {
        session.add_toast(
            crate::toast::Kind::Warn,
            "Выберите файл внутри assets проекта",
        );
    }
}

fn parameter_controls(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, uid: u64) {
    let decl: Vec<graphon_render::shader_graph::SgParam> = world
        .shader_graphs
        .get(&uid)
        .map(|g| g.params.iter().filter(|p| p.exposed).cloned().collect())
        .unwrap_or_default();
    if !decl.is_empty() {
        use graphon_render::shader_graph::SgParamValue;
        let mut current = world.post_sg_params.get(&uid).cloned().unwrap_or_default();
        let mut after: Option<BTreeMap<String, SgParamValue>> = None;
        egui::CollapsingHeader::new(format!("   параметры ({})", decl.len()))
            .id_salt(("post_params", uid))
            .default_open(false)
            .show(ui, |ui| {
                for p in &decl {
                    let overridden = current.contains_key(&p.name);
                    let mut value = current
                        .get(&p.name)
                        .cloned()
                        .unwrap_or_else(|| p.default.clone());
                    let mut edit: Option<SgParamValue> = None;
                    let mut reset = false;
                    ui.horizontal(|ui| {
                        ui.monospace(
                            egui::RichText::new(if overridden { "•" } else { " " }).small(),
                        );
                        ui.label(&p.name);
                        // SG22b: общий редактор значений (все типы + слайдер).
                        if crate::sg_blackboard::param_value_ui(
                            ui,
                            egui::Id::new("post_param").with(uid).with(&p.name),
                            &mut value,
                            Some(world),
                            p.range,
                            false,
                            p.options.as_deref(),
                            false,
                        ) {
                            edit = Some(value.clone());
                        }
                        if overridden && ui.small_button("сброс").clicked() {
                            reset = true;
                        }
                    });
                    if let Some(v) = edit {
                        current.insert(p.name.clone(), v);
                        after = Some(current.clone());
                    }
                    if reset {
                        current.remove(&p.name);
                        after = Some(current.clone());
                    }
                }
            });
        if let Some(a) = after {
            session.push_post_params(world, uid, a);
        }
    }
}
