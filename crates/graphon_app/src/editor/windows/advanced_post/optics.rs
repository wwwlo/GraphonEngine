//! Scene-owned physical optics and final reconstruction controls.
use super::{AdvancedPost, EditorSession, GesRef, World, slider};
use graphon_render::{
    AnamorphicStreaksSettings, LensDistortionSettings, SharpenDeblurMode, SharpenDeblurSettings,
};

pub(super) fn controls(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    post: &mut AdvancedPost,
) -> bool {
    dirt(ui, world, session, post)
        | distortion(ui, &mut post.lens_distortion)
        | streaks(ui, &mut post.anamorphic_streaks)
        | sharpen(ui, &mut post.sharpen_deblur)
}

fn dirt(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    post: &mut AdvancedPost,
) -> bool {
    ui.collapsing("Lens Dirt",|ui|{
        let mut edited=ui.checkbox(&mut post.lens_dirt.enabled,"Грязь на линзе").changed();
        edited |= slider(ui,&mut post.lens_dirt.intensity,0.0..=4.0,"Интенсивность");
        ui.weak("Маска освещается свечением Bloom. На тёмном фоне её не видно.");
        if !world.bloom_enabled {ui.weak("Bloom выключен: эффект не виден.");}
        if let Some(asset)=&post.dirt_mask {
            ui.add(egui::Label::new(&asset.path).truncate()).on_hover_text(&asset.path);
        } else {ui.weak("Встроенная маска пыли");}
        ui.horizontal_wrapped(|ui|{
            if ui.button("Выбрать маску…").on_hover_text("PNG/JPEG из assets, до 4096 × 4096. Используется яркость RGB, альфа игнорируется.").clicked() {
                match crate::post_stage_ui::choose_project_asset("Маска Lens Dirt","Маска PNG / JPEG",&["png","jpg","jpeg"]){
                    Ok(Some(rel))=>{
                        post.dirt_mask=Some(GesRef{uid:world.assets.uid_of(&rel).unwrap_or_default(),path:rel});
                        edited=true;
                    }
                    Err(e)=>session.add_toast(crate::toast::Kind::Warn,e),
                    Ok(None)=>{}
                }
            }
            if ui.add_enabled(post.dirt_mask.is_some(),egui::Button::new("Встроенная")).clicked(){post.dirt_mask=None;edited=true;}
        });
        if let Some(error)=&world.scene_dirt.error {ui.colored_label(ui.visuals().warn_fg_color,format!("Маска не применяется: {error}"));}
        edited
    }).body_returned.unwrap_or(false)
}

fn distortion(ui: &mut egui::Ui, p: &mut LensDistortionSettings) -> bool {
    ui.collapsing("Lens Distortion", |ui| {
        let mut e = ui.checkbox(&mut p.enabled, "Искажение объектива").changed();
        e |= slider(ui, &mut p.strength, -1.0..=1.0, "Сила");
        ui.weak("Плюс — бочка, минус — подушка. Ноль оставляет кадр без изменений.");
        e |= slider(ui, &mut p.center[0], 0.0..=1.0, "Центр X");
        e |= slider(ui, &mut p.center[1], 0.0..=1.0, "Центр Y");
        e |= slider(ui, &mut p.zoom, 1.0..=2.0, "Масштаб");
        e |= ui
            .checkbox(&mut p.auto_crop, "Автокадрирование")
            .on_hover_text("Подобрать масштаб без чёрных краёв")
            .changed();
        e
    })
    .body_returned
    .unwrap_or(false)
}

fn streaks(ui: &mut egui::Ui, p: &mut AnamorphicStreaksSettings) -> bool {
    ui.collapsing("Anamorphic Streaks", |ui| {
        let mut e = ui.checkbox(&mut p.enabled, "Анаморфные лучи").changed();
        e |= slider(ui, &mut p.intensity, 0.0..=4.0, "Интенсивность");
        e |= slider(ui, &mut p.threshold, 0.0..=32.0, "Порог HDR");
        e |= slider(ui, &mut p.knee, 0.0..=1.0, "Мягкость порога");
        e |= slider(ui, &mut p.length_px, 0.0..=512.0, "Длина, пикс.");
        e |= slider(ui, &mut p.angle_deg, -180.0..=180.0, "Угол, °");
        ui.horizontal(|ui| {
            ui.label("Оттенок");
            e |= ui.color_edit_button_rgb(&mut p.tint).changed();
        });
        e
    })
    .body_returned
    .unwrap_or(false)
}

fn sharpen(ui: &mut egui::Ui, p: &mut SharpenDeblurSettings) -> bool {
    use SharpenDeblurMode::*;
    ui.collapsing("Sharpen / Deblur",|ui|{
        let mut e=false;
        ui.horizontal_wrapped(|ui|{
            for (mode,label,help) in [
                (Legacy,"Как раньше","Сохранить прежнее поведение CAS и RCAS"),
                (Off,"Выкл.","Без повышения резкости"),
                (Sharpen,"Sharpen","Адаптивное контурное усиление"),
                (Deblur,"Deblur","Локальное уменьшение мягкости изображения, без восстановления невидимых деталей")
            ]{
                e |= ui.selectable_value(&mut p.mode,mode,label).on_hover_text(help).changed();
            }
        });
        if matches!(p.mode,Sharpen|Deblur){
            e |= slider(ui,&mut p.strength,0.0..=1.0,"Сила");
            e |= slider(ui,&mut p.radius_px,0.5..=2.0,"Радиус, пикс.");
            e |= slider(ui,&mut p.noise_floor,0.0..=0.1,"Порог шума");
        }
        e
    }).body_returned.unwrap_or(false)
}
