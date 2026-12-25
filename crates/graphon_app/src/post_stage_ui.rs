//! The three color domains available to authored Post graphs.
use graphon_render::shader_graph::PostStage;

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
