//! Editable, scene-owned post filters. No asset I/O until the user actually chooses a LUT.
use super::{EditorSession, World};
mod optics;
use crate::scene::{AdvancedPost, GesRef};

pub(super) fn controls(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Эффекты камеры и цвет")
        .id_salt("advanced_post")
        .show(ui, |ui| {
            ui.weak("Параметры активной сцены, общие для её камер.");
            let before = world.advanced_post_state();
            let mut next = before.clone();
            let editable = !world.playing && !session.sequence_editor.preview;
            let edited = ui
                .add_enabled_ui(editable, |ui| {
                    // All controls must draw even if an earlier section contains an edit.
                    motion_ui(ui, &mut next.motion_blur)
                        | bokeh_ui(ui, &mut next.bokeh_dof, world.dof_enabled)
                        | local_ui(ui, &mut next.local_exposure)
                        | lut_ui(ui, world, session, &mut next)
                        | kuwahara_ui(ui, &mut next.kuwahara)
                        | optics::controls(ui, world, session, &mut next)
                })
                .inner;
            if !editable {
                ui.weak("Чтобы изменить настройки, остановите Play или предпросмотр.");
            }
            if editable && edited && next != before {
                let gesture = ui.input(|i| i.pointer.press_start_time()).map(f64::to_bits);
                session.edit_advanced_post(world, next, gesture);
            }
        });
}

/// Viewing an out-of-range authored value must never clamp it or create an Undo entry.
fn slider<T: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    label: &str,
) -> bool {
    ui.add(
        egui::Slider::new(value, range)
            .clamping(egui::SliderClamping::Edits)
            .text(label),
    )
    .changed()
}

fn kuwahara_ui(ui: &mut egui::Ui, p: &mut graphon_render::KuwaharaSettings) -> bool {
    ui.collapsing("Kuwahara", |ui| {
        let mut edited = ui.checkbox(&mut p.enabled, "Живописный фильтр").changed();
        edited |= slider(
            ui,
            &mut p.radius,
            1..=graphon_render::KuwaharaSettings::MAX_RADIUS,
            "Радиус, пикс.",
        );
        edited |= slider(ui, &mut p.strength, 0.0..=1.0, "Сила фильтра");
        edited
    })
    .body_returned
    .unwrap_or(false)
}

fn motion_ui(ui: &mut egui::Ui, p: &mut graphon_render::MotionBlurSettings) -> bool {
    ui.collapsing("Motion Blur", |ui| {
        let mut edited = false;
        edited |= ui.checkbox(&mut p.enabled, "Размытие движения").changed();
        edited |= ui
            .add(
                egui::Slider::new(&mut p.shutter_angle, 0.0..=360.0)
                    .clamping(egui::SliderClamping::Edits)
                    .text("Затвор, °"),
            )
            .on_hover_text("180° соответствует выдержке в половину кадра; 0° отключает размытие.")
            .changed();
        edited |= slider(ui, &mut p.max_pixels, 0.0..=128.0, "Предел, пикс.");
        edited |= slider(ui, &mut p.samples, 3..=32, "Выборки");
        edited
    })
    .body_returned
    .unwrap_or(false)
}

fn bokeh_ui(
    ui: &mut egui::Ui,
    p: &mut graphon_render::BokehDofSettings,
    dof_enabled: bool,
) -> bool {
    ui.collapsing("Bokeh DoF", |ui| {
        let mut edited = false;
        edited |= ui
            .checkbox(&mut p.enabled, "Физическая диафрагма")
            .on_hover_text("Включено: боке по параметрам объектива. Выключено: прежний режим DoF.")
            .changed();
        if !dof_enabled {
            ui.weak("Общий выключатель DoF отключён.");
        }
        edited |= ui
            .add(
                egui::Slider::new(
                    &mut p.focus_distance_m,
                    (if p.focal_length_mm.is_finite() {
                        p.focal_length_mm.clamp(1., 500.) / 1000. + 0.0001
                    } else {
                        0.05
                    })
                    .max(0.01)..=1000.,
                )
                .logarithmic(true)
                .clamping(egui::SliderClamping::Edits)
                .text("Фокус, м"),
            )
            .changed();
        edited |= slider(ui, &mut p.focal_length_mm, 1.0..=500., "Фокусное, мм");
        edited |= slider(ui, &mut p.f_number, 0.5..=64., "Диафрагма, f/");
        edited |= slider(ui, &mut p.sensor_width_mm, 1.0..=100., "Сенсор, мм");
        edited |= slider(ui, &mut p.max_radius_px, 0.0..=32., "Радиус, пикс.");
        edited |= slider(ui, &mut p.blade_count, 3..=12, "Лепестки");
        edited |= slider(ui, &mut p.blade_curvature, 0.0..=1., "Округлость");
        edited |= slider(ui, &mut p.blade_rotation_deg, 0.0..=360., "Поворот, °");
        edited |= slider(ui, &mut p.samples, 8..=64, "Выборки");
        edited
    })
    .body_returned
    .unwrap_or(false)
}

fn local_ui(ui: &mut egui::Ui, p: &mut graphon_render::LocalExposureSettings) -> bool {
    ui.collapsing("Local Exposure", |ui| {
        let mut edited = false;
        edited |= slider(ui, &mut p.strength, 0.0..=1.0, "Сила (0 = выкл.)");
        edited |= slider(ui, &mut p.shadows, 0.0..=1.0, "Тени");
        edited |= slider(ui, &mut p.highlights, 0.0..=1.0, "Света");
        edited |= slider(ui, &mut p.detail, 0.0..=1.0, "Детали");
        edited |= slider(ui, &mut p.max_ev, 0.0..=4.0, "Предел, EV");
        edited
    })
    .body_returned
    .unwrap_or(false)
}

fn lut_ui(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    p: &mut AdvancedPost,
) -> bool {
    ui.collapsing("3D Color LUT", |ui| {
        let mut edited = false;
        edited |= ui
            .checkbox(&mut p.lut3d.enabled, "Применять 3D LUT")
            .changed();
        edited |= slider(ui, &mut p.lut3d.intensity, 0.0..=1.0, "Интенсивность");
        if let Some(asset) = &p.lut_asset {
            ui.add(egui::Label::new(&asset.path).truncate())
                .on_hover_text(&asset.path);
        } else {
            ui.weak("Таблица не выбрана. Цвет не изменяется.");
        }
        ui.horizontal(|ui| {
            if ui.button("Выбрать .cube…").clicked() {
                match crate::post_stage_ui::choose_project_asset(
                    "3D Color LUT",
                    "3D Color LUT",
                    &["cube"],
                ) {
                    Ok(Some(rel)) => {
                        edited = true;
                        p.lut_asset = Some(GesRef {
                            uid: world.assets.uid_of(&rel).unwrap_or_default(),
                            path: rel,
                        })
                    }
                    Err(e) => session.add_toast(crate::toast::Kind::Warn, e),
                    Ok(None) => {}
                }
            }
            if ui
                .add_enabled(p.lut_asset.is_some(), egui::Button::new("Убрать"))
                .clicked()
            {
                edited = true;
                p.lut_asset = None;
            }
        });
        if let Some(e) = &world.scene_lut.error {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("LUT не применяется: {e}"),
            );
        }
        edited
    })
    .body_returned
    .unwrap_or(false)
}
