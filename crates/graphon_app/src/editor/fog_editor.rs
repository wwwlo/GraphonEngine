//! Authoring tools for scene-owned local media. Cached bounds are only refreshed
//! when the scene or its loaded meshes change; the UI never reads triangles.
use super::{EditorSession, World};
use crate::{
    fog_asset::FogBakeStatus,
    scene::{FogBakeFormat, FogBakeRule, FogBakeSettings, FogMediumMode, FogRuleMode, FogRuleOp},
    world::FogVolumeNode,
};
use glam::Vec3;
use graphon_render::snapshot::FogFieldSnapshot;

#[derive(Default)]
pub(crate) struct FogTools {
    sources_key: Option<(u64, u64, u64, u64, usize, u64)>,
    pub(crate) sources: Vec<crate::fog_bake::SourceInfo>,
    counts: Vec<usize>,
    skipped: usize,
    source_error: Option<String>,
    highlight: Option<usize>,
    boxes: Vec<(Vec3, Vec3)>,
    preview: Option<((u64, u64, usize, u32), egui::TextureHandle)>,
    axis: usize,
    slice: u32,
    error: Option<(u64, String)>,
}
impl FogTools {
    pub(crate) fn error_for(&self, id: u64) -> Option<&str> {
        self.error
            .as_ref()
            .filter(|e| e.0 == id)
            .map(|e| e.1.as_str())
    }
    pub(crate) fn report_error(&mut self, id: u64, error: String) {
        self.error = Some((id, error));
    }
}
pub(crate) fn poll(world: &mut World, session: &mut EditorSession) {
    if world.playing || session.sequence_editor.preview || super::save_prompt::pending(session) {
        return;
    }
    for (id, before) in session
        .fog_bake_jobs
        .poll(world, session.scene_registry_generation)
    {
        if let Some((idx, after)) = world
            .fog_volume_nodes
            .iter()
            .enumerate()
            .find(|(_, v)| v.id == id)
        {
            session.push_fog_volume(idx, before, after.clone());
        }
    }
}

pub(crate) fn mode_row(ui: &mut egui::Ui, mode: &mut FogMediumMode) {
    use FogMediumMode::*;
    let choices = [
        (Sphere, "Sphere"),
        (Box, "Box"),
        (BakedVolume, "Baked Volume"),
        (ShaderGraph, "Shader Graph Volume"),
    ];
    ui.horizontal_wrapped(|ui| {
        ui.label("Тип объёма");
        pick(ui, "medium", mode, &choices);
    });
}
fn pick<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, choices: &[(T, &str)]) {
    let label = choices
        .iter()
        .find(|(v, _)| v == value)
        .map_or("—", |x| x.1);
    egui::ComboBox::from_id_salt(id)
        .selected_text(label)
        .show_ui(ui, |ui| {
            for &(v, label) in choices {
                ui.selectable_value(value, v, label);
            }
        });
}
fn value(ui: &mut egui::Ui, label: &str, v: &mut f32, min: f32) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(v).speed(0.01).range(min..=100_000.0));
    });
}
pub(crate) enum Action {
    Start,
    Cancel,
    Clear,
}
pub(crate) fn apply_action(
    world: &mut World,
    session: &mut EditorSession,
    i: usize,
    action: Action,
) {
    if world.playing || session.sequence_editor.preview {
        return;
    }
    let Some(node) = world.fog_volume_nodes.get(i) else {
        return;
    };
    let id = node.id;
    session.fog_tools.error = None;
    match action {
        Action::Start => {
            if let Err(e) =
                session
                    .fog_bake_jobs
                    .start(world, id, session.scene_registry_generation)
            {
                session.fog_tools.report_error(id, e);
            }
        }
        Action::Cancel => {
            session.fog_bake_jobs.cancel(id);
        }
        Action::Clear => {
            let before = node.clone();
            session.fog_bake_jobs.clear(world, id);
            let after = world.fog_volume_nodes[i].clone();
            session.push_fog_volume(i, before, after);
        }
    }
}
fn refresh_sources(world: &World, s: &mut EditorSession, v: &FogVolumeNode) {
    let key = (
        s.scene_registry_generation,
        v.id,
        world.scene_version,
        world.tag_version,
        std::sync::Arc::as_ptr(&world.meshes) as usize,
        world.scene_serial,
    );
    let t = &mut s.fog_tools;
    if t.sources_key == Some(key) {
        return;
    }
    if !t
        .sources_key
        .is_some_and(|k| k.0 == key.0 && k.1 == key.1 && k.5 == key.5)
    {
        t.highlight = None;
        t.error = None;
        t.preview = None;
        t.axis = 2;
        t.slice = v.medium.bake.resolution[2] / 2;
    }
    t.sources_key = Some(key);
    t.sources.clear();
    t.source_error = None;
    match crate::fog_bake::source_info(world, v.id) {
        Ok(rows) => t.sources = rows,
        Err(e) => t.source_error = Some(e),
    }
    t.counts.clear();
    t.counts.resize(v.medium.bake.rules.len(), 0);
    t.skipped = 0;
    for row in &t.sources {
        if row.skipped.is_some() {
            t.skipped += 1;
            continue;
        }
        for &i in &row.rule_indices {
            if let Some(c) = t.counts.get_mut(i) {
                *c += 1;
            }
        }
    }
    update_highlights(world, t);
}
fn update_highlights(world: &World, t: &mut FogTools) {
    t.boxes.clear();
    let Some(selected) = t.highlight else { return };
    let wanted: std::collections::HashSet<_> = t
        .sources
        .iter()
        .filter(|s| s.skipped.is_none() && s.rule_indices.contains(&selected))
        .map(|s| s.id)
        .collect();
    for obj in world.instances.iter().filter(|o| wanted.contains(&o.id)) {
        let Some(mesh) = world.meshes.try_asset(obj.instance.mesh) else {
            continue;
        };
        let min = Vec3::from_array(mesh.aabb_min);
        let max = Vec3::from_array(mesh.aabb_max);
        let mat = obj.instance.transform;
        let size = (max - min) * 0.5;
        let extents = mat.x_axis.truncate().abs() * size.x
            + mat.y_axis.truncate().abs() * size.y
            + mat.z_axis.truncate().abs() * size.z;
        t.boxes
            .push((mat.transform_point3((min + max) * 0.5), extents));
    }
}
pub(crate) fn source_overlay(ctx: &egui::Context, world: &World, s: &EditorSession) {
    if world.playing || !s.details.open {
        return;
    }
    let Some(node) = s
        .selected_fog_volume
        .and_then(|i| world.fog_volume_nodes.get(i))
    else {
        return;
    };
    if !matches!(
        node.medium.mode,
        FogMediumMode::Box | FogMediumMode::BakedVolume
    ) {
        return;
    }
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let ppp = ctx.pixels_per_point();
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, v, p) = world.camera(w / h, fov, near, far);
    let vp = p * v;
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let matrix = node.transform * glam::Mat4::from_scale(node.half_extents);
    let vertices: [Vec3; 8] = std::array::from_fn(|i| {
        matrix.transform_point3(Vec3::new(
            if i & 1 == 0 { -1. } else { 1. },
            if i & 2 == 0 { -1. } else { 1. },
            if i & 4 == 0 { -1. } else { 1. },
        ))
    });
    for i in 0..8 {
        for bit in [1, 2, 4] {
            let j = i ^ bit;
            if i >= j {
                continue;
            }
            if let (Some(a), Some(b)) = (
                super::gizmo::to_screen(vp, w, h, vertices[i]),
                super::gizmo::to_screen(vp, w, h, vertices[j]),
            ) {
                painter.line_segment(
                    [a / ppp, b / ppp],
                    egui::Stroke::new(1.0, egui::Color32::LIGHT_BLUE),
                );
            }
        }
    }
    let t = &s.fog_tools;
    if node.medium.mode == FogMediumMode::BakedVolume
        && t.sources_key.is_some_and(|k| {
            k.0 == s.scene_registry_generation
                && k.1 == node.id
                && k.2 == world.scene_version
                && k.5 == world.scene_serial
        })
    {
        for &(center, extents) in &t.boxes {
            super::probe_overlay::draw_box(
                &mut painter,
                vp,
                w,
                h,
                ppp,
                center,
                extents,
                egui::Color32::LIGHT_GREEN,
            );
        }
    }
}
pub(crate) fn baked_ui(
    ui: &mut egui::Ui,
    world: &World,
    s: &mut EditorSession,
    v: &FogVolumeNode,
    bake: &mut FogBakeSettings,
    half: Vec3,
) -> Option<Action> {
    refresh_sources(world, s, v);
    ui.separator();
    ui.strong("Поле плотности");
    ui.horizontal_wrapped(|ui| {
        ui.label("Разрешение");
        for (i, l) in ["X", "Y", "Z"].iter().enumerate() {
            ui.add(
                egui::DragValue::new(&mut bake.resolution[i])
                    .range(1..=512)
                    .prefix(format!("{l} ")),
            );
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Формат");
        pick(
            ui,
            "format",
            &mut bake.format,
            &[
                (FogBakeFormat::R8Unorm, "R8Unorm"),
                (FogBakeFormat::R16Float, "R16Float"),
            ],
        );
    });
    let samples = bake.resolution.map(|n| n.max(1));
    let meters = half
        * 2.0
        * Vec3::new(
            v.transform.x_axis.truncate().length(),
            v.transform.y_axis.truncate().length(),
            v.transform.z_axis.truncate().length(),
        );
    let voxel = meters / Vec3::new(samples[0] as f32, samples[1] as f32, samples[2] as f32);
    let bytes = samples.into_iter().fold(
        if bake.format == FogBakeFormat::R8Unorm {
            1u64
        } else {
            2
        },
        |a, b| a.saturating_mul(b as u64),
    );
    ui.weak(format!(
        "Воксель {:.3} × {:.3} × {:.3} м · поле {:.2} МиБ",
        voxel.x,
        voxel.y,
        voxel.z,
        bytes as f64 / 1048576.0
    ));
    if bytes > 32 * 1024 * 1024 {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "Поле больше GPU-лимита 32 МиБ: уменьшите разрешение или выберите R8Unorm.",
        );
    }
    ui.separator();
    ui.strong("Правила");
    ui.weak("Сначала меньший приоритет; при равенстве — сверху вниз.");
    let mut movement = None;
    let rule_count = bake.rules.len();
    let mut highlight = s.fog_tools.highlight;
    for (i, rule) in bake.rules.iter_mut().enumerate() {
        ui.push_id(("fog_rule", i), |ui| {
            let count = s.fog_tools.counts.get(i).copied().unwrap_or(0);
            egui::CollapsingHeader::new(format!(
                "{}. {} · {} кандидатов",
                i + 1,
                if rule.tags.is_empty() {
                    "Нет тегов".into()
                } else {
                    rule.tags.join(", ")
                },
                count
            ))
            .id_salt("rule_body")
            .default_open(true)
            .show(ui, |ui| {
                rule_ui(ui, rule, &world.project.tags);
                if ui
                    .selectable_label(highlight == Some(i), "Подсветить источники")
                    .clicked()
                {
                    highlight = if highlight == Some(i) { None } else { Some(i) }
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(i > 0, egui::Button::new("↑"))
                        .on_hover_text("Выше в списке")
                        .clicked()
                    {
                        movement = Some((i, Some(i - 1)));
                    }
                    if ui
                        .add_enabled(i + 1 < rule_count, egui::Button::new("↓"))
                        .on_hover_text("Ниже в списке")
                        .clicked()
                    {
                        movement = Some((i, Some(i + 1)));
                    }
                    if ui.button("Удалить правило").clicked() {
                        movement = Some((i, None));
                    }
                });
            });
        });
    }
    if let Some((a, b)) = movement {
        if let Some(b) = b {
            bake.rules.swap(a, b)
        } else {
            bake.rules.remove(a);
        }
        highlight = None;
    }
    if ui.button("+ Правило").clicked() {
        bake.rules.push(FogBakeRule::default());
    }
    if s.fog_tools.highlight != highlight {
        s.fog_tools.highlight = highlight;
        update_highlights(world, &mut s.fog_tools);
    }
    if let Some(e) = &s.fog_tools.source_error {
        ui.colored_label(ui.visuals().warn_fg_color, e);
    }
    let skipped = s.fog_tools.skipped;
    if skipped > 0 {
        egui::CollapsingHeader::new(format!("Пропущенные источники ({skipped})")).show(ui, |ui| {
            for row in &s.fog_tools.sources {
                if let Some(e) = &row.skipped {
                    ui.label(format!("{}: {e}", row.name));
                }
            }
        });
    }
    ui.separator();
    let status = s.fog_bake_jobs.status(world, v.id);
    let running = matches!(status, FogBakeStatus::Running { .. });
    match status {
        FogBakeStatus::Missing => {
            ui.label("Нет данных");
        }
        FogBakeStatus::Ready => {
            ui.label("Готово");
        }
        FogBakeStatus::Stale => {
            ui.colored_label(ui.visuals().warn_fg_color, "Устарело: повторите запекание");
        }
        FogBakeStatus::Error(e) => {
            ui.colored_label(ui.visuals().error_fg_color, format!("Ошибка: {e}"));
        }
        FogBakeStatus::Running { done, total } => {
            let fraction = done as f32 / total.max(1) as f32;
            ui.add(
                egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
                    .text(format!("Запекается: {done}/{total}")),
            );
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    if let Some((_, e)) = s.fog_tools.error.as_ref().filter(|x| x.0 == v.id) {
        ui.colored_label(ui.visuals().error_fg_color, e);
    }
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !running && bytes <= 32 * 1024 * 1024 && s.fog_tools.counts.iter().any(|&v| v > 0),
                egui::Button::new("Запечь"),
            )
            .on_disabled_hover_text("Нужно правило с подходящим статическим мешем")
            .clicked()
        {
            action = Some(Action::Start);
        }
        if running && ui.button("Отменить").clicked() {
            action = Some(Action::Cancel);
        }
        if ui
            .add_enabled(
                !running && bake.baked_uid != 0,
                egui::Button::new("Отвязать поле"),
            )
            .on_hover_text("Правила и файл сохранятся")
            .clicked()
        {
            action = Some(Action::Clear);
        }
    });
    egui::CollapsingHeader::new("Preview Density")
        .id_salt("fog_preview")
        .show(ui, |ui| {
            if let Some(f) = v.field.as_ref() {
                preview_ui(ui, &mut s.fog_tools, f);
            } else {
                ui.weak("Запеките поле для просмотра срезов.");
            }
        });
    action
}
fn rule_ui(ui: &mut egui::Ui, r: &mut FogBakeRule, tags: &[String]) {
    ui.horizontal_wrapped(|ui| {
        use FogRuleMode::*;
        pick(
            ui,
            "mode",
            &mut r.mode,
            &[
                (AboveSurface, "Above Surface"),
                (BelowSurface, "Below Surface"),
                (AroundSurface, "Around Surface"),
                (InsideMesh, "Inside Mesh"),
            ],
        );
        use FogRuleOp::*;
        pick(
            ui,
            "operation",
            &mut r.operation,
            &[
                (Add, "Add"),
                (Max, "Max"),
                (Subtract, "Subtract"),
                (Replace, "Replace"),
                (Exclude, "Exclude"),
            ],
        );
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Теги");
        ui.menu_button("Выбрать теги…", |ui| {
            if tags.is_empty() {
                ui.weak("Словарь проекта пуст");
            }
            for tag in tags {
                let mut on = r.tags.contains(tag);
                if ui.checkbox(&mut on, tag).changed() {
                    if on {
                        r.tags.push(tag.clone())
                    } else {
                        r.tags.retain(|t| t != tag);
                    }
                }
            }
        });
        let mut remove = None;
        for (i, tag) in r.tags.iter().enumerate() {
            if ui.small_button(format!("{tag} ×")).clicked() {
                remove = Some(i);
            }
        }
        if let Some(i) = remove {
            r.tags.remove(i);
        }
    });
    ui.checkbox(&mut r.include_children, "Включать дочерние теги");
    ui.horizontal(|ui| {
        ui.label("Приоритет");
        ui.add(egui::DragValue::new(&mut r.priority));
    });
    if r.mode != FogRuleMode::InsideMesh {
        value(ui, "Отступ, м", &mut r.offset, 0.0);
        value(ui, "Дальность, м", &mut r.distance, 0.001);
        if r.operation != FogRuleOp::Exclude {
            value(ui, "Спад", &mut r.falloff, 0.001);
        }
    }
    if r.operation != FogRuleOp::Exclude {
        value(ui, "Пиковая плотность, м⁻¹", &mut r.density, 0.0);
    }
}
fn preview_ui(ui: &mut egui::Ui, t: &mut FogTools, f: &FogFieldSnapshot) {
    ui.horizontal(|ui| {
        ui.label("Ось");
        for (i, axis) in ["X", "Y", "Z"].iter().enumerate() {
            ui.selectable_value(&mut t.axis, i, *axis);
        }
    });
    let max = f.size[t.axis].saturating_sub(1);
    t.slice = t.slice.min(max);
    ui.add(egui::Slider::new(&mut t.slice, 0..=max).text("Срез"));
    let key = (f.uid, f.revision, t.axis, t.slice);
    if t.preview.as_ref().is_none_or(|(k, _)| *k != key) {
        if let Some(image) = slice_image(f, t.axis, t.slice) {
            t.preview = Some((
                key,
                ui.ctx()
                    .load_texture("fog_density_slice", image, egui::TextureOptions::NEAREST),
            ));
        } else {
            t.preview = None;
        }
    }
    if let Some((_, texture)) = &t.preview {
        let size = texture.size_vec2();
        let factor = (ui.available_width() / size.x).min(160.0 / size.y);
        ui.image((texture.id(), size * factor));
        ui.weak(format!("Белый: {:.3} м⁻¹", f.scale));
    }
}
fn slice_image(f: &FogFieldSnapshot, axis: usize, slice: u32) -> Option<egui::ColorImage> {
    use graphon_render::snapshot::FogFieldFormat;
    let (u, v) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        2 => (0, 1),
        _ => return None,
    };
    if f.size.contains(&0) || slice >= f.size[axis] {
        return None;
    }
    let w = f.size[u].min(192) as usize;
    let h = f.size[v].min(192) as usize;
    let mut image = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let mut p = [0usize; 3];
            p[axis] = slice as usize;
            p[u] = (x * f.size[u] as usize) / w;
            p[v] = ((h - 1 - y) * f.size[v] as usize) / h;
            let i = p[2]
                .checked_mul(f.size[1] as usize)?
                .checked_add(p[1])?
                .checked_mul(f.size[0] as usize)?
                .checked_add(p[0])?;
            let lum = match f.format {
                FogFieldFormat::R8Unorm => *f.data.get(i)?,
                FogFieldFormat::R16Float => {
                    let byte = i.checked_mul(2)?;
                    let bits = u16::from_le_bytes([*f.data.get(byte)?, *f.data.get(byte + 1)?]);
                    let exponent = ((bits >> 10) & 31) as i32;
                    let mant = (bits & 1023) as f32;
                    let n = if bits >= 0x8000 || exponent == 31 {
                        0.
                    } else if exponent == 0 {
                        mant * 2.0f32.powi(-24)
                    } else {
                        (1.0 + mant / 1024.0) * 2.0f32.powi(exponent - 15)
                    };
                    (n.clamp(0., 1.) * 255.).round() as u8
                }
            };
            image.push(egui::Color32::from_gray(lum));
        }
    }
    Some(egui::ColorImage::new([w, h], image))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{
        Context, Event, Modifiers, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, Vec2,
    };
    use graphon_render::snapshot::{FogFieldFormat, FogFieldSnapshot};
    use std::sync::Arc;
    struct Harness {
        ctx: Context,
        world: World,
        session: EditorSession,
        t: f64,
        labels: Vec<(String, Rect)>,
    }
    impl Harness {
        fn new(dock: bool, dpi: f32, mode: FogMediumMode) -> Self {
            let ctx = Context::default();
            let world = World::from_scene(&crate::scene::SceneData::demo());
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = dock;
            session.capture_float_rect(
                crate::editor::WIN_DETAILS,
                Rect::from_min_size(egui::pos2(16., 16.), egui::vec2(555., 680.)),
            );
            session.select_entity_slot(&world, crate::world::EntitySlot::FogVolume(0));
            let mut me = Self {
                ctx,
                world,
                session,
                t: 0.,
                labels: Vec::new(),
            };
            me.ctx.set_pixels_per_point(dpi);
            me.world.fog_volume_nodes[0].medium.mode = mode;
            me.world.project.tags = vec!["Water".into(), "Water/Lake".into()];
            for _ in 0..6 {
                me.draw(vec![]);
            }
            me
        }
        fn draw(&mut self, events: Vec<Event>) {
            self.t += 0.1;
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1050., 760.))),
                time: Some(self.t),
                events,
                ..Default::default()
            };
            let mut full = self.ctx.run_ui(raw, |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    if self.session.details.docked {
                        crate::details::docked_ui(ui, &mut self.world, &mut self.session);
                    } else {
                        crate::details::float_ui(ui, &mut self.world, &mut self.session);
                    }
                });
            });
            full.textures_delta.clear();
            self.labels.clear();
            for c in full.shapes {
                if let egui::epaint::Shape::Text(t) = c.shape {
                    let r = Rect::from_min_size(t.pos, t.galley.size()).intersect(c.clip_rect);
                    if r.width() > 1. && r.height() > 3. {
                        self.labels.push((t.galley.job.text.trim().to_owned(), r));
                    }
                }
            }
        }
        fn visible(&self, label: &str) -> Option<Pos2> {
            self.labels
                .iter()
                .rev()
                .find(|(t, _)| t == label)
                .map(|p| p.1.center())
        }
        fn scroll(&mut self, dy: f32) {
            // Get the current scroll region from an actually visible body row.
            let p = self
                .labels
                .iter()
                .filter(|(t, r)| r.center().y > 90. && r.center().y < 610. && !t.is_empty())
                .map(|x| x.1.center())
                .next()
                .unwrap_or(Pos2::new(130., 342.));
            self.draw(vec![
                Event::PointerMoved(p),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0., dy),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                },
            ]);
            for _ in 0..4 {
                self.draw(vec![]);
            }
        }
        fn find(&mut self, label: &str) -> Pos2 {
            if let Some(p) = self.visible(label) {
                return p;
            }
            for dy in [-175., 175.] {
                for _ in 0..18 {
                    self.scroll(dy);
                    if let Some(p) = self.visible(label) {
                        return p;
                    }
                }
            }
            panic!(
                "Не видно {label:?}: {:?}",
                self.labels.iter().map(|x| &x.0).collect::<Vec<_>>()
            )
        }
        fn click(&mut self, s: &str) {
            let p = self.find(s);
            self.draw(vec![Event::PointerMoved(p)]);
            for pressed in [true, false] {
                self.draw(vec![Event::PointerButton {
                    pos: p,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }]);
            }
            for _ in 0..3 {
                self.draw(vec![]);
            }
        }
    }
    #[test]
    fn fog_inspector_rule_tag_undo_and_lower_actions_real_controls() {
        for dock in [false, true] {
            for dpi in [1.0, 2.0] {
                let mut h = Harness::new(dock, dpi, FogMediumMode::BakedVolume);
                h.find("Preview Density");
                h.click("+ Правило");
                assert_eq!(h.world.fog_volume_nodes[0].medium.bake.rules.len(), 1);
                h.click("Выбрать теги…");
                h.click("Water");
                h.draw(vec![Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]);
                h.draw(vec![]);
                assert_eq!(
                    h.world.fog_volume_nodes[0].medium.bake.rules[0].tags,
                    ["Water"]
                );
                h.click("Включать дочерние теги");
                assert!(h.world.fog_volume_nodes[0].medium.bake.rules[0].include_children);
                h.session.undo(&mut h.world);
                let r = &h.world.fog_volume_nodes[0].medium.bake.rules[0];
                assert!(!r.include_children);
                assert_eq!(r.tags, ["Water"]);
                h.session.redo(&mut h.world);
                h.find("Запечь");
                h.find("Отвязать поле");
                h.world.playing = true;
                h.click("+ Правило");
                assert_eq!(h.world.fog_volume_nodes[0].medium.bake.rules.len(), 1);
            }
        }
    }
    #[test]
    fn fog_inspector_clear_keeps_rules_and_undo_restores_field() {
        for dock in [true, false] {
            for dpi in [1., 2.] {
                let mut h = Harness::new(dock, dpi, FogMediumMode::BakedVolume);
                let n = &mut h.world.fog_volume_nodes[0];
                n.medium.bake.rules.push(FogBakeRule::default());
                n.medium.bake.baked_uid = 81;
                n.field = Some(test_field());
                h.world.touch();
                h.draw(vec![]);
                h.click("Preview Density");
                for axis in ["X", "Y", "Z"] {
                    h.click(axis);
                }
                h.click("Отвязать поле");
                let n = &h.world.fog_volume_nodes[0];
                assert_eq!(n.medium.bake.rules.len(), 1);
                assert!(n.field.is_none());
                assert_eq!(n.medium.bake.baked_uid, 0);
                h.session.undo(&mut h.world);
                assert_eq!(h.world.fog_volume_nodes[0].medium.bake.baked_uid, 81);
                assert!(h.world.fog_volume_nodes[0].field.is_some());
            }
        }
    }
    #[test]
    fn fog_inspector_modes_actual_combo_four_types() {
        for dock in [true, false] {
            for dpi in [1.0, 2.0] {
                let mut h = Harness::new(dock, dpi, FogMediumMode::Sphere);
                for (prev, next, mode) in [
                    ("Sphere", "Box", FogMediumMode::Box),
                    ("Box", "Baked Volume", FogMediumMode::BakedVolume),
                    (
                        "Baked Volume",
                        "Shader Graph Volume",
                        FogMediumMode::ShaderGraph,
                    ),
                    ("Shader Graph Volume", "Sphere", FogMediumMode::Sphere),
                ] {
                    h.click(prev);
                    h.click(next);
                    assert_eq!(h.world.fog_volume_nodes[0].medium.mode, mode);
                }
                assert_eq!(h.world.fog_volume_nodes[0].medium.density_multiplier, 1.0);
            }
        }
    }
    #[test]
    fn fog_inspector_bake_cancel_actual_buttons() {
        let mut h = Harness::new(true, 1.0, FogMediumMode::BakedVolume);
        let temp = std::env::temp_dir().join(format!("fog-ui-{}", crate::asset_ids::new_uid()));
        h.session.fog_bake_jobs = crate::fog_asset::FogBakeJobs::in_root(&temp);
        let n = &mut h.world.fog_volume_nodes[0];
        let id = n.id;
        n.half_extents = Vec3::splat(100.);
        n.medium.bake.rules.push(FogBakeRule {
            tags: vec!["Water".into()],
            ..Default::default()
        });
        h.world.instances[0].tags = vec!["Water".into()];
        h.world.touch();
        h.draw(vec![]);
        h.click("Запечь");
        assert!(matches!(
            h.session.fog_bake_jobs.status(&h.world, id),
            FogBakeStatus::Running { .. }
        ));
        h.click("Отменить");
        assert!(!matches!(
            h.session.fog_bake_jobs.status(&h.world, id),
            FogBakeStatus::Running { .. }
        ));
        assert_eq!(h.world.fog_volume_nodes[0].medium.bake.baked_uid, 0);
    }
    fn test_field() -> FogFieldSnapshot {
        FogFieldSnapshot {
            uid: 81,
            revision: 1,
            size: [2, 2, 2],
            format: FogFieldFormat::R8Unorm,
            scale: 0.4,
            data: Arc::from([0, 31, 62, 93, 124, 155, 186, 217]),
        }
    }
    #[test]
    fn fog_slices_use_xyz_and_validate_payload() {
        let f = test_field();
        for (axis, want) in [
            (0, vec![155, 217, 31, 93]),
            (1, vec![186, 217, 62, 93]),
            (2, vec![186, 217, 124, 155]),
        ] {
            assert_eq!(
                slice_image(&f, axis, 1)
                    .unwrap()
                    .pixels
                    .iter()
                    .map(|c| c.r())
                    .collect::<Vec<_>>(),
                want
            );
        }
        let half = FogFieldSnapshot {
            format: FogFieldFormat::R16Float,
            size: [2, 1, 1],
            data: Arc::from([0, 0x38, 0, 0x3c]),
            ..f.clone()
        };
        assert_eq!(
            slice_image(&half, 2, 0)
                .unwrap()
                .pixels
                .iter()
                .map(|c| c.r())
                .collect::<Vec<_>>(),
            [128, 255]
        );
        assert!(slice_image(&half, 0, 2).is_none());
        assert!(slice_image(
            &FogFieldSnapshot {
                data: Arc::from([]),
                ..f
            },
            0,
            0
        )
        .is_none());
    }
}
