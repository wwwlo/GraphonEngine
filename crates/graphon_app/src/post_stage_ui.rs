//! The three color domains available to authored Post graphs.
pub(crate) mod sortable;

use crate::world::World;
use graphon_render::shader_graph::{PostStage, SgKind, SgParamValue};
use std::{collections::BTreeMap, path::Path};

pub(crate) fn label(stage: PostStage) -> &'static str {
    match stage {
        PostStage::BeforeTaa => "До TAA",
        PostStage::HdrStack => "HDR до тонмаппинга",
        PostStage::BeforeFinalAa => "После тонмаппинга",
    }
}

pub(crate) fn hint(stage: PostStage) -> &'static str {
    match stage {
        PostStage::BeforeTaa => "Линейный HDR. Результат входит в историю TAA, если TAA включён.",
        PostStage::HdrStack => "Линейный HDR. Положение группы задаёт «Порядок HDR-эффектов». Это стадия старых графов.",
        PostStage::BeforeFinalAa => "Экранный цвет sRGB после тонмаппинга, до DLAA, SMAA и повышения резкости.",
    }
}

pub(crate) fn selector(ui: &mut egui::Ui, stage: &mut PostStage) -> bool {
    ui.strong("Стадия пост-эффекта");
    let before = *stage;
    egui::ComboBox::from_id_salt("global_post_stage")
        .selected_text(label(*stage))
        .show_ui(ui, |ui| {
            for s in PostStage::ALL {
                ui.selectable_value(stage, s, label(s))
                    .on_hover_text(hint(s));
            }
        });
    ui.weak(hint(*stage));
    before != *stage
}

pub(crate) fn stage_of(world: &World, uid: u64) -> Option<PostStage> {
    if let Some(code) = world.shader_codes.get(&uid) {
        return (code.kind == SgKind::Post).then_some(PostStage::HdrStack);
    }
    world
        .shader_graphs
        .get(&uid)
        .filter(|g| g.kind == SgKind::Post)
        .map(|g| g.post_stage)
}

pub(crate) fn name_of(world: &World, uid: u64) -> String {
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

pub(crate) fn choose_project_post(title: &str) -> Result<Option<String>, String> {
    choose_project_asset(title, "Post Graph / Post shader", &["gsg", "wgsl"])
}

pub(crate) fn choose_project_asset(
    title: &str,
    label: &str,
    extensions: &[&str],
) -> Result<Option<String>, String> {
    let Ok(root) = Path::new(crate::asset_ids::ASSETS_ROOT).canonicalize() else {
        return Err("Папка assets проекта недоступна".into());
    };
    let Some(file) = rfd::FileDialog::new()
        .set_title(title)
        .set_directory(&root)
        .add_filter(label, extensions)
        .pick_file()
    else {
        return Ok(None);
    };
    let rel = file.canonicalize().ok().and_then(|p| {
        p.strip_prefix(&root)
            .ok()?
            .to_str()
            .map(|s| s.replace('\\', "/"))
    });
    rel.map(Some)
        .ok_or_else(|| "Выберите файл внутри assets проекта".into())
}

/// The parent scopes the widgets by stack owner and entry, not by graph UID:
/// one shader may have independent instances on the same or different cameras.
pub(crate) fn parameter_edit(
    ui: &mut egui::Ui,
    world: &World,
    uid: u64,
    current: &BTreeMap<String, SgParamValue>,
) -> Option<(String, Option<SgParamValue>)> {
    let graph = world.shader_graphs.get(&uid)?;
    let count = graph.params.iter().filter(|p| p.exposed).count();
    if count == 0 {
        return None;
    }
    let mut edit = None;
    egui::CollapsingHeader::new(format!("   параметры ({count})"))
        .id_salt(("post_params", uid))
        .show(ui, |ui| {
            for p in graph.params.iter().filter(|p| p.exposed) {
                let saved = current.get(&p.name);
                // After a graph type change preserve the stored value until an explicit edit/reset.
                let mut value = saved
                    .filter(|v| v.ty() == p.default.ty())
                    .unwrap_or(&p.default)
                    .clone();
                ui.push_id(&p.name, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::Label::new(&p.name).truncate())
                            .on_hover_text(&p.name);
                        if saved.is_some() && ui.small_button("сброс").clicked() {
                            edit = Some((p.name.clone(), None));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if crate::sg_blackboard::param_value_ui(
                            ui,
                            ui.id().with("value"),
                            &mut value,
                            Some(world),
                            p.range,
                            false,
                            p.options.as_deref(),
                            false,
                        ) {
                            edit = Some((p.name.clone(), Some(value)));
                        }
                    });
                });
            }
        });
    edit
}

#[cfg(test)]
pub(crate) mod pointer_tests;
