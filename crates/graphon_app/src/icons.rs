//! Значки сущностей во вьюпорте (этап 26) — как в Unity/Unigine: у каждой
//! не-мешевой сущности (свет, звук, частицы, пустышка, камера, декаль) и у
//! мешей с визуальным скриптом (.geb) рисуется значок постоянного экранного
//! размера. Рисование — egui-слой рядом с гизмо (2D-иконки Unity: поверх
//! геометрии, клик по значку выделяет сущность).
//!
//! Кадр: [`collect_icons`] (чистая, тестируется) → [`place_icons`]
//! (проекция + сортировка дальние→ближние) → [`icons_ui`] (рисование и
//! хит-прямоугольники в `session.icon_hits` для `finish_click`; при захвате
//! камеры значки продолжают рисоваться — гасится только интерактив).

use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::editor::EditorSession;
use crate::world::{EntitySlot, World};

/// Сторона значка (points, egui-координаты).
const ICON_SIZE_PT: f32 = 15.0;
/// Сторона бейджа визуального скрипта (меньше значков сущностей).
const BADGE_SIZE_PT: f32 = 10.0;
/// Запас хит-зоны вокруг значка (физические пиксели).
const HIT_SLOP_PX: f32 = 3.0;
/// Затухание значков с дистанцией: ближе [`FADE_NEAR`] — полная
/// непрозрачность, дальше [`FADE_FAR`] — четверть.
const FADE_NEAR: f32 = 30.0;
const FADE_FAR: f32 = 150.0;
/// Размер подписи имени под значком (при `show_icon_labels`).
const LABEL_FONT_SIZE: f32 = 10.0;

/// Тип значка: глиф, цвет и подпись тултипа.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IconKind {
    Light,
    /// Прожектор (36c): конус света с осью.
    Spot,
    Emitter,
    Particles,
    Group,
    Camera,
    Decal,
    /// Пост-вольюм (локальный пост): зона с оверрайдами пост-параметров.
    PostVolume,
    /// Туманный объём: сфера с цветным свечением.
    FogVolume,
    /// Reflection-проба: сфера влияния захвата кубмапы.
    ReflectionProbe,
    /// Бейдж визуального скрипта на меш-ноде; клик выделяет меш.
    Script,
}

impl IconKind {
    /// Человеческое имя для тултипа («Свет · Огонь 1»).
    fn label(self) -> &'static str {
        match self {
            IconKind::Light => "Свет",
            IconKind::Spot => "Прожектор",
            IconKind::Emitter => "Звук",
            IconKind::Particles => "Частицы",
            IconKind::Group => "Пустышка",
            IconKind::Camera => "Камера",
            IconKind::Decal => "Декаль",
            IconKind::PostVolume => "Пост-вольюм",
            IconKind::FogVolume => "Туманный объём",
            IconKind::ReflectionProbe => "Проба отражений",
            IconKind::Script => "Визуальный скрипт",
        }
    }

    /// Цвет глифа — общий источник (theme; как у тогглов панелей, свой тон
    /// на тип: свет жёлтый, звук голубой, частицы оранжевые…).
    fn color(self) -> Color32 {
        match self {
            IconKind::Light => crate::theme::ICON_LIGHT,
            IconKind::Spot => crate::theme::ICON_SPOT,
            IconKind::Emitter => crate::theme::ICON_EMITTER,
            IconKind::Particles => crate::theme::ICON_PARTICLES,
            IconKind::Group => crate::theme::ICON_GROUP,
            IconKind::Camera => crate::theme::ICON_CAMERA,
            IconKind::Decal => crate::theme::ICON_DECAL,
            IconKind::PostVolume => crate::theme::ICON_POSTVOL,
            IconKind::FogVolume => crate::theme::ICON_FOGVOL,
            IconKind::ReflectionProbe => crate::theme::ICON_REFLPROBE,
            IconKind::Script => crate::theme::ICON_SCRIPT,
        }
    }
}

/// Значок кадра: сущность, точка привязки и авторское имя.
pub struct IconDraw {
    pub kind: IconKind,
    pub slot: EntitySlot,
    pub pos: glam::Vec3,
    pub name: String,
}

/// Сбор значков кадра (чистая функция): все пулы не-мешевых сущностей +
/// бейджи .geb у мешей. Порядок пулов не важен — place_icons сортирует.
pub fn collect_icons(world: &World) -> Vec<IconDraw> {
    let mut out = Vec::new();
    for (i, l) in world.lights.iter().enumerate() {
        if !world.visible_in_editor(l.id) {
            continue;
        }
        out.push(IconDraw {
            kind: if l.spot.is_some() {
                IconKind::Spot
            } else {
                IconKind::Light
            },
            slot: EntitySlot::Light(i),
            pos: l.position(),
            name: l.name.clone(),
        });
    }
    for (i, e) in world.emitters.iter().enumerate() {
        if !world.visible_in_editor(e.id) {
            continue;
        }
        out.push(IconDraw {
            kind: IconKind::Emitter,
            slot: EntitySlot::Emitter(i),
            pos: e.position(),
            name: e.name.clone(),
        });
    }
    for (i, p) in world.particles.iter().enumerate() {
        if !world.visible_in_editor(p.id) {
            continue;
        }
        out.push(IconDraw {
            kind: IconKind::Particles,
            slot: EntitySlot::Particles(i),
            pos: world.particles_world_pos(p),
            name: p.name.clone(),
        });
    }
    for (i, g) in world.groups.iter().enumerate() {
        if !world.visible_in_editor(g.id) {
            continue;
        }
        out.push(IconDraw {
            kind: IconKind::Group,
            slot: EntitySlot::Group(i),
            pos: g.transform.w_axis.truncate(),
            name: g.name.clone(),
        });
    }
    for (i, c) in world.cameras.iter().enumerate() {
        if !world.visible_in_editor(c.id) {
            continue;
        }
        out.push(IconDraw {
            kind: IconKind::Camera,
            slot: EntitySlot::Camera(i),
            pos: c.transform.w_axis.truncate(),
            name: c.name.clone(),
        });
    }
    for (i, d) in world.decals.iter().enumerate() {
        if !world.visible_in_editor(d.id) {
            continue;
        }
        out.push(IconDraw {
            kind: IconKind::Decal,
            slot: EntitySlot::Decal(i),
            pos: d.snapshot.model.w_axis.truncate(),
            name: world.entity_name(EntitySlot::Decal(i)),
        });
    }
    for (i, v) in world.post_volumes.iter().enumerate() {
        if !world.visible_in_editor(v.id) {
            continue;
        }
        out.push(IconDraw {
            kind: IconKind::PostVolume,
            slot: EntitySlot::PostVolume(i),
            pos: v.transform.w_axis.truncate(),
            name: v.name.clone(),
        });
    }
    for (i, v) in world.fog_volume_nodes.iter().enumerate() {
        if !world.visible_in_editor(v.id) {
            continue;
        }
        out.push(IconDraw {
            kind: IconKind::FogVolume,
            slot: EntitySlot::FogVolume(i),
            pos: v.transform.w_axis.truncate(),
            name: v.name.clone(),
        });
    }
    for (i, v) in world.reflection_probe_nodes.iter().enumerate() {
        if !world.visible_in_editor(v.id) {
            continue;
        }
        out.push(IconDraw {
            kind: IconKind::ReflectionProbe,
            slot: EntitySlot::ReflectionProbe(i),
            pos: v.transform.w_axis.truncate(),
            name: v.name.clone(),
        });
    }
    // Бейджи скриптов: имя графа, если задано, иначе путь ассета.
    for (i, o) in world.instances.iter().enumerate() {
        let Some(uid) = o.behavior_graph.first().copied() else {
            continue;
        };
        let name = world
            .behavior_graphs
            .get(&uid)
            .map(|g| g.name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| world.behavior_graph_paths.get(&uid).cloned())
            .unwrap_or_else(|| "визуальный скрипт".into());
        out.push(IconDraw {
            kind: IconKind::Script,
            slot: EntitySlot::Object(i),
            pos: o.instance.transform.w_axis.truncate(),
            name,
        });
    }
    out
}

/// Размещённый значок: экранные координаты (физические пиксели окна) и
/// дистанция до глаза камеры (сортировка и затухание).
struct PlacedIcon {
    draw: IconDraw,
    px: Pos2,
    dist: f32,
}

/// Проекция и сортировка дальние→ближние (чистая функция, тестируется
/// без egui-контекста). Значки за камерой отсекаются в `to_screen`.
fn place_icons(world: &World, w: f32, h: f32) -> Vec<PlacedIcon> {
    // Параметры текущего источника вида (35c): при просмотре через камеру
    // сцены значки проецируются её камерой, а не редакторской.
    let (fov, near, far) = world.view_params();
    let (eye, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let mut out: Vec<PlacedIcon> = collect_icons(world)
        .into_iter()
        .filter_map(|draw| {
            crate::editor::to_screen(vp, w, h, draw.pos).map(|px| PlacedIcon {
                dist: (draw.pos - eye).length(),
                draw,
                px,
            })
        })
        .collect();
    out.sort_by(|a, b| b.dist.total_cmp(&a.dist));
    out
}

/// Кадр значков: Area-слой рядом с гизмо (создаётся до панелей — панели
/// при перекрытии забирают клики). Заполняет `session.icon_hits` — их
/// читает `finish_click` ДО пробы по мешам (значок приоритетнее).
///
/// `interactive = false` — захват камеры (ПКМ-облёт/полёт, панорама):
/// значки рисуются и следуют за камерой, но хит-тест, подсветка и тултип
/// гасятся — egui-указатель при захвате заморожен, а клики всё равно не
/// обрабатываются. Без этого слой приходилось прятать целиком, и значки
/// исчезали на каждый жест камеры.
pub fn icons_ui(
    ctx: &egui::Context,
    world: &World,
    session: &mut EditorSession,
    interactive: bool,
) {
    let ppp = ctx.pixels_per_point();
    // egui 0.36: экранная область — Option в raw input (вьюпорт-модель).
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    let placed = place_icons(world, w, h);

    session.icon_hits.clear();
    // Сквозная painter-область: interactable=false — иначе bounding всех
    // значков глотал клики мыши между ними (этап 30а). Выбор значка делает
    // finish_click по icon_hits, egui-интеракция не нужна.
    // Корневой слой egui, отрисовка ДО ленты и док-панелей (frame.rs):
    // панели рисуются позже в том же слое и накрывают значки, окна
    // (Middle) накрывают панели. Отдельная Area легла бы слоем над
    // корневым. Без Area ввод не перехватывается (этап 30а).
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let painter = &painter;
    let pointer_px = ctx.input(|i| i.pointer.latest_pos()).map(|p| p * ppp);
    for icon in &placed {
        let script = icon.draw.kind == IconKind::Script;
        let size_pt = if script { BADGE_SIZE_PT } else { ICON_SIZE_PT };
        let center_pt = icon.px / ppp;
        let rect = Rect::from_center_size(center_pt, Vec2::splat(size_pt));
        let selected = session.is_slot_highlighted(world, icon.draw.slot);
        let alpha = fade_alpha(icon.dist);

        // Хит-прямоугольник в физ. px с запасом (курсор промахивается
        // меньше, чем по глифу).
        let hit = Rect::from_center_size(icon.px, Vec2::splat(size_pt * ppp + 2.0 * HIT_SLOP_PX));
        let hovered = interactive && pointer_px.map_or(false, |p| hit.contains(p));

        // Тёмная подложка — читаемость на светлом небе (как пластина
        // иконок Unity).
        let plate = Color32::from_rgba_unmultiplied(16, 18, 22, (150.0 * alpha) as u8);
        painter.circle_filled(center_pt, size_pt * 0.5 + 1.0, plate);
        paint_icon(&painter, rect, icon.draw.kind, alpha);
        if selected {
            painter.rect_stroke(
                rect.expand(2.5),
                3.0,
                Stroke::new(1.5, Color32::WHITE),
                StrokeKind::Inside,
            );
        }
        if session.show_icon_labels && !script {
            let tone = (210.0 * alpha) as u8;
            painter.text(
                egui::pos2(center_pt.x, rect.bottom() + 1.0),
                Align2::CENTER_TOP,
                &icon.draw.name,
                FontId::proportional(LABEL_FONT_SIZE),
                Color32::from_rgba_unmultiplied(tone, tone, tone, (230.0 * alpha) as u8),
            );
        }
        // Самодельный тултип (область сквозная — egui-ховер не живёт):
        // имя и тип под значком, ниже постоянной подписи.
        if hovered {
            let tone = (235.0 * alpha) as u8;
            painter.text(
                egui::pos2(center_pt.x, rect.bottom() + 3.0),
                Align2::CENTER_TOP,
                format!("{} · {}", icon.draw.kind.label(), icon.draw.name),
                FontId::proportional(LABEL_FONT_SIZE),
                Color32::from_rgba_unmultiplied(tone, tone, tone, (240.0 * alpha) as u8),
            );
        }

        if interactive {
            session.icon_hits.push((hit, icon.draw.slot));
        }
    }
}

/// Затухание с дистанцией: 1.0 вблизи, 0.25 за [`FADE_FAR`].
fn fade_alpha(dist: f32) -> f32 {
    1.0 - ((dist - FADE_NEAR) / (FADE_FAR - FADE_NEAR)).clamp(0.0, 0.75)
}

/// Цвет глифа с альфой затухания.
fn tint(kind: IconKind, alpha: f32) -> Color32 {
    let c = kind.color();
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f32 * alpha) as u8)
}

/// Глифы значков — компактные версии иконок панелей редактора (та же
/// стилистика Painter-примитивов, свои размеры под [`ICON_SIZE_PT`]).
fn paint_icon(p: &egui::Painter, rect: Rect, kind: IconKind, alpha: f32) {
    let color = tint(kind, alpha);
    let line = Stroke::new(1.5, color);
    let c = rect.center();
    match kind {
        IconKind::Light => {
            // Солнце: диск и восемь лучей.
            p.circle_filled(c, 2.5, color);
            for i in 0..8 {
                let (s, co) = (i as f32 * std::f32::consts::TAU / 8.0).sin_cos();
                p.line_segment(
                    [
                        c + egui::vec2(co * 4.0, s * 4.0),
                        c + egui::vec2(co * 6.5, s * 6.5),
                    ],
                    line,
                );
            }
        }
        IconKind::Spot => {
            // Прожектор (36c): точка-источник и расходящийся вниз конус.
            p.circle_filled(c + egui::vec2(0.0, -3.0), 1.8, color);
            p.add(egui::Shape::line(
                vec![
                    c + egui::vec2(-0.8, -2.0),
                    c + egui::vec2(-4.5, 5.5),
                    c + egui::vec2(4.5, 5.5),
                    c + egui::vec2(0.8, -2.0),
                ],
                line,
            ));
        }
        IconKind::Emitter => {
            // Динамик: корпус, рупор и две дуги-волны.
            p.rect_filled(
                Rect::from_min_max(
                    egui::pos2(c.x - 5.5, c.y - 2.5),
                    egui::pos2(c.x - 2.5, c.y + 2.5),
                ),
                1.0,
                color,
            );
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - 2.5, c.y - 2.5),
                    egui::pos2(c.x + 0.5, c.y - 5.5),
                    egui::pos2(c.x + 0.5, c.y + 5.5),
                    egui::pos2(c.x - 2.5, c.y + 2.5),
                ],
                color,
                Stroke::NONE,
            ));
            for r in [2.5f32, 4.5] {
                p.add(egui::Shape::line(
                    vec![
                        egui::pos2(c.x + 2.0, c.y - r * 0.6),
                        egui::pos2(c.x + 2.0 + r * 0.55, c.y),
                        egui::pos2(c.x + 2.0, c.y + r * 0.6),
                    ],
                    line,
                ));
            }
        }
        IconKind::Particles => {
            // Язычок пламени с двумя искрами.
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x - 3.5, c.y + 5.0),
                    egui::pos2(c.x + 3.5, c.y + 5.0),
                    egui::pos2(c.x, c.y - 6.0),
                ],
                color,
                Stroke::NONE,
            ));
            p.circle_filled(egui::pos2(c.x - 6.0, c.y - 1.0), 1.2, color);
            p.circle_filled(egui::pos2(c.x + 6.0, c.y - 1.0), 1.2, color);
        }
        IconKind::Group => {
            // Пустышка: ромб-каркас с точкой в центре.
            let pts = [
                egui::pos2(c.x, c.y - 5.5),
                egui::pos2(c.x + 5.5, c.y),
                egui::pos2(c.x, c.y + 5.5),
                egui::pos2(c.x - 5.5, c.y),
            ];
            for i in 0..4 {
                p.line_segment([pts[i], pts[(i + 1) % 4]], line);
            }
            p.circle_filled(c, 1.2, color);
        }
        IconKind::Camera => {
            // Камера: корпус и конус объектива.
            p.rect_stroke(
                Rect::from_min_max(
                    egui::pos2(c.x - 6.0, c.y - 3.5),
                    egui::pos2(c.x + 1.0, c.y + 3.5),
                ),
                1.5,
                line,
                StrokeKind::Inside,
            );
            p.add(egui::Shape::line(
                vec![
                    egui::pos2(c.x + 1.0, c.y - 1.8),
                    egui::pos2(c.x + 6.0, c.y - 4.5),
                    egui::pos2(c.x + 6.0, c.y + 4.5),
                    egui::pos2(c.x + 1.0, c.y + 1.8),
                ],
                line,
            ));
        }
        IconKind::Decal => {
            // Пятно-проекция: квадрат с диагональю.
            p.rect_stroke(
                Rect::from_center_size(c, egui::vec2(9.0, 9.0)),
                1.5,
                line,
                StrokeKind::Inside,
            );
            p.line_segment(
                [
                    egui::pos2(c.x - 4.5, c.y + 4.5),
                    egui::pos2(c.x + 4.5, c.y - 4.5),
                ],
                line,
            );
        }
        IconKind::PostVolume => {
            // Зона пост-эффектов: проволочный квадрат с волной-«градиентом»
            // внутри (намёк на блендинг параметров).
            p.rect_stroke(
                Rect::from_center_size(c, egui::vec2(10.0, 10.0)),
                1.5,
                line,
                StrokeKind::Inside,
            );
            for dy in [-2.0f32, 0.0, 2.0] {
                p.line_segment(
                    [
                        egui::pos2(c.x - 3.0, c.y + dy + 1.0),
                        egui::pos2(c.x + 3.0, c.y + dy - 1.0),
                    ],
                    line,
                );
            }
        }
        IconKind::FogVolume => {
            // Сфера тумана: проволочный круг (ободок с полупрозрачным
            // диском — намёк на объём).
            p.circle_filled(c, 4.5, color.gamma_multiply(0.3));
            p.circle_stroke(c, 4.5, line);
        }
        IconKind::ReflectionProbe => {
            // Зеркальная сфера: ободок с бликом-диагональю.
            p.circle_stroke(c, 4.5, line);
            p.line_segment(
                [
                    egui::pos2(c.x - 2.5, c.y + 2.5),
                    egui::pos2(c.x + 2.5, c.y - 2.5),
                ],
                line,
            );
        }
        IconKind::Script => {
            // Блок-схема: рамка исполнения со стрелкой в узел.
            let body = Rect::from_min_max(
                egui::pos2(c.x - 4.5, c.y - 3.5),
                egui::pos2(c.x - 0.5, c.y + 3.5),
            );
            p.rect_stroke(body, 1.5, line, StrokeKind::Inside);
            p.line_segment(
                [egui::pos2(body.right(), c.y), egui::pos2(c.x + 4.0, c.y)],
                line,
            );
            p.circle_filled(egui::pos2(c.x + 4.0, c.y), 1.5, color);
        }
    }
}

/// ─── Фрустумы камер (35d) ────────────────────────────────────────────────

/// Дальность проволочного фрустума: четверть реального far (читаемость —
/// у far 80–120 пирамида закрыла бы полэкрана), но не ближе near + 1.5.
fn frustum_far_cap(c: &crate::world::CameraNode) -> f32 {
    (c.near + (c.far - c.near) * 0.22).clamp(c.near + 1.5, c.far)
}

/// 8 вершин проволочного объёма камеры в пикселях экрана (порядок:
/// near 0..3, far 4..7): пирамида у перспективы, параллелепипед у ортографии
/// (прямоугольники near/far одинакового размера — следам проекции). None —
/// хоть одна вершина за камерой: частично ушедший за спину объём не рисуем
/// (линии рвались бы через экран; значки ведут так же).
fn frustum_points(
    c: &crate::world::CameraNode,
    aspect: f32,
    vp: glam::Mat4,
    w: f32,
    h: f32,
) -> Option<[egui::Pos2; 8]> {
    let far_cap = frustum_far_cap(c);
    let half_tan = (c.fov * 0.5).to_radians().tan();
    let ortho_s = c.ortho_size.max(0.01);
    let corner = |d: f32, sx: f32, sy: f32| {
        // Перспектива: срез растёт с дистанцией; ортография: постоянный.
        let (hw, hh) = match c.projection {
            crate::scene::CamProjection::Orthographic => (ortho_s * aspect, ortho_s),
            crate::scene::CamProjection::Perspective => (half_tan * d * aspect, half_tan * d),
        };
        c.transform
            .transform_point3(glam::vec3(sx * hw, sy * hh, -d))
    };
    let world_pts = [
        corner(c.near, -1.0, -1.0),
        corner(c.near, 1.0, -1.0),
        corner(c.near, 1.0, 1.0),
        corner(c.near, -1.0, 1.0),
        corner(far_cap, -1.0, -1.0),
        corner(far_cap, 1.0, -1.0),
        corner(far_cap, 1.0, 1.0),
        corner(far_cap, -1.0, 1.0),
    ];
    let mut out = [egui::Pos2::ZERO; 8];
    for (i, p) in world_pts.iter().enumerate() {
        out[i] = crate::editor::to_screen(vp, w, h, *p)?;
    }
    Some(out)
}

/// Проволочные фрустумы камер сцены в Edit-режиме — как в Unity Scene
/// view: пирамида от позы камеры (взгляд вдоль −Z), ближний прямоугольник
/// по near, дальний по укороченному far. Выделенная — белая и толще,
/// активная (Play) — жёлтая метка-уголок. Слой сквозной
/// (interactable=false): клики не глотает, выбор — строкой «Иерархии».
pub fn camera_frustums_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if !session.show_camera_frustums || world.playing || world.cameras.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    // Проекция — текущим источником вида (35c): при просмотре через камеру
    // фрустумы рисуются её камерой, как картинку видит пользователь.
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    // Корневой слой, отрисовка до ленты/док-панелей — под ними и под
    // окнами (см. gizmo_overlay_ui); отдельная Area легла бы НАД корневым.
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let painter = &painter;
    for (i, c) in world.cameras.iter().enumerate() {
        if !world.visible_in_editor(c.id) {
            continue;
        }
        let pts: Vec<egui::Pos2> = match frustum_points(c, w / h, vp, w, h) {
            Some(p) => p.iter().map(|p| px_to_pt(*p, ppp)).collect(),
            None => continue,
        };
        let selected = session.selected_camera == Some(i);
        let stroke_w = if selected { 2.0 } else { 1.2 } * ppp;
        let alpha = if selected { 255 } else { 170 };
        let color = if selected {
            Color32::from_rgba_unmultiplied(255, 255, 255, alpha)
        } else {
            // Фирменный фиолетовый значка камеры.
            Color32::from_rgba_unmultiplied(0xb0, 0x7c, 0xff, alpha)
        };
        let stroke = Stroke::new(stroke_w, color);
        // Ближний и дальний прямоугольники + 4 боковых ребра.
        for (a, b) in [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
        ] {
            painter.line_segment([pts[a], pts[b]], stroke);
        }
        for i in 0..4 {
            painter.line_segment([pts[i], pts[i + 4]], stroke);
        }
        // Маркер активной камеры Play — жёлтый «характер взгляда»
        // на ближней плоскости.
        if c.active {
            let a = Color32::from_rgba_unmultiplied(255, 210, 80, 220);
            painter.line_segment([pts[0], pts[2]], Stroke::new(stroke_w, a));
            painter.line_segment([pts[1], pts[3]], Stroke::new(stroke_w, a));
        }
    }
}

/// ─── Гизмо света и солнца (36d) ──────────────────────────────────────────

/// Точки проволочной окружности в экране. None — хоть одна точка за
/// камерой: рваное кольцо не рисуем (фрустумы ведут себя так же).
pub(crate) fn wire_circle(
    center: glam::Vec3,
    u: glam::Vec3,
    v: glam::Vec3,
    radius: f32,
    vp: glam::Mat4,
    w: f32,
    h: f32,
) -> Option<Vec<egui::Pos2>> {
    const SEGMENTS: usize = 32;
    let mut pts = Vec::with_capacity(SEGMENTS + 1);
    for i in 0..=SEGMENTS {
        let a = i as f32 * std::f32::consts::TAU / SEGMENTS as f32;
        let p = center + (u * a.cos() + v * a.sin()) * radius;
        pts.push(crate::editor::to_screen(vp, w, h, p)?);
    }
    Some(pts)
}

/// Гизмо источников света в Edit-режиме — как в Unity Scene view: у
/// точечных два кольца радиуса, у прожекторов конус (основание на
/// дистанции радиуса + рёбра), у солнца луч направления от цели камеры.
/// Слой сквозной (interactable=false): клики не глотает, выделение —
/// строкой «Иерархии»/значком. Рисуется только у выбранного источника
/// (белый и толстый), у остальных — только значки.
pub fn light_gizmos_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if world.playing || world.lights.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    // Проекция текущим источником вида (35c) — как у значков и фрустумов.
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    // Корневой слой, отрисовка до ленты/док-панелей — под ними и под
    // окнами (см. gizmo_overlay_ui); отдельная Area легла бы НАД корневым.
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let painter = &painter;
    // Гизмо только у выбранного источника.
    if let Some(l) = session
        .selected_light
        .filter(|i| *i < world.lights.len())
        .map(|i| &world.lights[i])
    {
        let stroke = Stroke::new(
            2.0 * ppp,
            Color32::from_rgba_unmultiplied(255, 255, 255, 230),
        );
        match l.spot {
            Some(spot) => {
                // Конус: основание на дистанции радиуса вдоль оси,
                // радиус основания = radius·tan(угол/2).
                // Ось в мире (39): локальные углы × поворот родителя.
                let axis = l.spot_world_dir().unwrap_or(spot.dir());
                let len = l.radius;
                let base_r = (spot.angle_deg.to_radians() * 0.5).tan() * len;
                let base_c = l.position() + axis * len;
                let helper = if axis.y.abs() > 0.9 {
                    glam::Vec3::X
                } else {
                    glam::Vec3::Y
                };
                let u = axis.cross(helper).normalize();
                let v = axis.cross(u);
                if let Some(ring) = wire_circle(base_c, u, v, base_r, vp, w, h) {
                    painter.add(egui::Shape::line(
                        ring.iter().map(|p| px_to_pt(*p, ppp)).collect(),
                        stroke,
                    ));
                }
                let apex = px_to_pt_opt(crate::editor::to_screen(vp, w, h, l.position()), ppp);
                for k in 0..4 {
                    let a = k as f32 * std::f32::consts::TAU / 4.0;
                    let edge = base_c + (u * a.cos() + v * a.sin()) * base_r;
                    if let (Some(e), Some(apex)) = (
                        px_to_pt_opt(crate::editor::to_screen(vp, w, h, edge), ppp),
                        apex,
                    ) {
                        painter.line_segment([e, apex], stroke);
                    }
                }
            }
            None => {
                // Сфера: горизонтальное кольцо XZ + вертикальное XY.
                if let Some(ring) = wire_circle(
                    l.position(),
                    glam::Vec3::X,
                    glam::Vec3::Z,
                    l.radius,
                    vp,
                    w,
                    h,
                ) {
                    painter.add(egui::Shape::line(
                        ring.iter().map(|p| px_to_pt(*p, ppp)).collect(),
                        stroke,
                    ));
                }
                if let Some(ring) = wire_circle(
                    l.position(),
                    glam::Vec3::X,
                    glam::Vec3::Y,
                    l.radius,
                    vp,
                    w,
                    h,
                ) {
                    painter.add(egui::Shape::line(
                        ring.iter().map(|p| px_to_pt(*p, ppp)).collect(),
                        stroke,
                    ));
                }
            }
        }
    }
    // Солнце: луч направления от цели камеры К солнцу (не
    // селектится, правка — панель «Освещение»).
    if world.sun.intensity > 0.0 {
        if let (Some(pa), Some(pb)) = (
            px_to_pt_opt(crate::editor::to_screen(vp, w, h, world.camera_target), ppp),
            px_to_pt_opt(
                crate::editor::to_screen(
                    vp,
                    w,
                    h,
                    world.camera_target + world.sun.dir_to_light * 6.0,
                ),
                ppp,
            ),
        ) {
            let sun = Stroke::new(
                1.5 * ppp,
                Color32::from_rgba_unmultiplied(0xff, 0xd5, 0x4d, 180),
            );
            painter.line_segment([pa, pb], sun);
            let dir = (pb - pa).normalized() * 8.0 * ppp;
            if dir.is_finite() {
                let perp = egui::vec2(-dir.y, dir.x) * 0.45;
                painter.line_segment([pb, pb - dir + perp], sun);
                painter.line_segment([pb, pb - dir - perp], sun);
            }
        }
    }
}

/// Гизмо эмиттеров звука (37c) — как полосы AudioSource в Unity Scene
/// view: кольцо начала затухания (reference, яркое) и дальности (max,
/// приглушённое). Слой сквозной, только Edit; выделенный — белый.
pub fn emitter_gizmos_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if world.playing || world.emitters.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    // Корневой слой, отрисовка до ленты/док-панелей — под ними и под
    // окнами (см. gizmo_overlay_ui); отдельная Area легла бы НАД корневым.
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let painter = &painter;
    for (i, e) in world.emitters.iter().enumerate() {
        if !world.visible_in_editor(e.id) {
            continue;
        }
        let selected = session.selected_emitter == Some(i);
        let stroke_w = if selected { 2.0 } else { 1.2 } * ppp;
        // Фирменный голубой значка звука; выделенный — белый.
        let (near_c, far_c) = if selected {
            (
                Color32::from_rgba_unmultiplied(255, 255, 255, 230),
                Color32::from_rgba_unmultiplied(255, 255, 255, 110),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(0x4d, 0xc8, 0xff, 130),
                Color32::from_rgba_unmultiplied(0x4d, 0xc8, 0xff, 55),
            )
        };
        let pos = e.position();
        if e.reference_distance > 0.05 {
            if let Some(ring) = wire_circle(
                pos,
                glam::Vec3::X,
                glam::Vec3::Z,
                e.reference_distance,
                vp,
                w,
                h,
            ) {
                painter.add(egui::Shape::line(
                    ring.iter().map(|p| px_to_pt(*p, ppp)).collect(),
                    Stroke::new(stroke_w, near_c),
                ));
            }
        }
        if e.max_distance > e.reference_distance {
            if let Some(ring) =
                wire_circle(pos, glam::Vec3::X, glam::Vec3::Z, e.max_distance, vp, w, h)
            {
                painter.add(egui::Shape::line(
                    ring.iter().map(|p| px_to_pt(*p, ppp)).collect(),
                    Stroke::new(stroke_w, far_c),
                ));
            }
        }
    }
}

/// Гизмо reflection-проб — как сфера Reflection Probe в Unity Scene view:
/// кольцо радиуса влияния (яркое) и кольцо начала кромки бленда
/// (radius − blend_distance, приглушённое; не рисуется при blend ≤ 0).
/// Слой сквозной, только Edit; выделенная — белая (как гизмо огней 36d).
pub fn probe_gizmos_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if world.playing || world.reflection_probe_nodes.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let painter = &painter;
    for (i, v) in world.reflection_probe_nodes.iter().enumerate() {
        if !world.visible_in_editor(v.id) {
            continue;
        }
        let selected = session.selected_reflection_probe == Some(i);
        let stroke_w = if selected { 2.0 } else { 1.2 } * ppp;
        let (ring_c, blend_c) = if selected {
            (
                Color32::from_rgba_unmultiplied(255, 255, 255, 230),
                Color32::from_rgba_unmultiplied(255, 255, 255, 110),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(0x8e, 0xd8, 0xd2, 130),
                Color32::from_rgba_unmultiplied(0x8e, 0xd8, 0xd2, 55),
            )
        };
        let pos = v.transform.w_axis.truncate();
        if v.shape == graphon_render::snapshot::ProbeShape::Box {
            // Бокс влияния: 12 рёбер каркаса (центр = pos + поворот·offset).
            let (_s, rot, _p) = v.transform.to_scale_rotation_translation();
            let center = pos + rot * v.box_offset;
            let he = v.box_half_extents;
            let mut corner = |sx: f32, sy: f32, sz: f32| {
                crate::editor::to_screen(
                    vp,
                    w,
                    h,
                    center + rot * glam::vec3(sx * he.x, sy * he.y, sz * he.z),
                )
            };
            let mut c = [[None; 2]; 4];
            let mut ok = true;
            for (i, (sy, sz)) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .iter()
                .enumerate()
            {
                for (j, sx) in [-1.0f32, 1.0].iter().enumerate() {
                    match corner(*sx, *sy, *sz) {
                        Some(p) => c[i][j] = Some(p),
                        None => ok = false,
                    }
                }
            }
            if ok {
                // Рёбра: грани x=-1 / x=+1 (по кольцу y/z) + 4 продольных.
                let stroke = Stroke::new(stroke_w, ring_c);
                for j in 0..2 {
                    for i in 0..4 {
                        let a = c[i][j].expect("ок");
                        let b = c[(i + 1) % 4][j].expect("ок");
                        painter.line_segment([px_to_pt(a, ppp), px_to_pt(b, ppp)], stroke);
                    }
                }
                for i in 0..4 {
                    let a = c[i][0].expect("ок");
                    let b = c[i][1].expect("ок");
                    painter.line_segment([px_to_pt(a, ppp), px_to_pt(b, ppp)], stroke);
                }
            }
            continue;
        }
        // Два кольца радиуса в горизонтали и вертикали — объём читается
        // (как два кольца точечного света).
        for (u, axis_v) in [
            (glam::Vec3::X, glam::Vec3::Z),
            (glam::Vec3::X, glam::Vec3::Y),
        ] {
            if let Some(ring) = wire_circle(pos, u, axis_v, v.radius, vp, w, h) {
                painter.add(egui::Shape::line(
                    ring.iter().map(|p| px_to_pt(*p, ppp)).collect(),
                    Stroke::new(stroke_w, ring_c),
                ));
            }
            let inner = v.radius - v.blend_distance;
            if v.blend_distance > 0.0 && inner > 0.05 {
                if let Some(ring) = wire_circle(pos, u, axis_v, inner, vp, w, h) {
                    painter.add(egui::Shape::line(
                        ring.iter().map(|p| px_to_pt(*p, ppp)).collect(),
                        Stroke::new(stroke_w, blend_c),
                    ));
                }
            }
        }
    }
}

/// to_screen возвращает ФИЗИЧЕСКИЕ пиксели (вход w/h — физ.), painter
/// рисует в points: перед отрисовкой позиции делим на ppp — тот же
/// контракт, что у place_icons (icon.px / ppp). Иначе при масштабировании
/// экрана ≠100% весь сценический оверлей «плывёт» от меша.
fn px_to_pt(s: egui::Pos2, ppp: f32) -> egui::Pos2 {
    s / ppp
}
fn px_to_pt_opt(s: Option<egui::Pos2>, ppp: f32) -> Option<egui::Pos2> {
    s.map(|s| px_to_pt(s, ppp))
}

/// Якоря джойнтов выделенного тела (52e): линии связок и крестики в
/// мировых точках якорей. Только Edit и только у выделенного — как гизмо
/// огней (36d). Проекция — текущим источником вида (35c).
pub fn joint_gizmos_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    use crate::world::PhysicsJoint;
    if world.playing || world.physics_joints.is_empty() {
        return;
    }
    let Some(sel) = session.selected else {
        return;
    };
    let Some(obj) = world.instances.get(sel) else {
        return;
    };
    let self_id = obj.id;
    let joints: Vec<&PhysicsJoint> = world
        .physics_joints
        .iter()
        .filter(|j| j.a == self_id || j.b == self_id)
        .collect();
    if joints.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    // Мир якоря: трансформ тела × локальный якорь (тела без payload —
    // сторона пропущена в start_play — якоря не рисуются).
    let anchor_world = |id: u64, local: glam::Vec3| -> Option<glam::Vec3> {
        world
            .instances
            .iter()
            .find(|o| o.id == id)
            .map(|o| o.instance.transform.transform_point3(local))
    };
    // Корневой слой, отрисовка до ленты/док-панелей — под ними и под
    // окнами (см. gizmo_overlay_ui); отдельная Area легла бы НАД корневым.
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let painter = &painter;
    let line_stroke = Stroke::new(
        1.5 * ppp,
        Color32::from_rgba_unmultiplied(120, 220, 255, 200),
    );
    let cross_stroke = Stroke::new(
        2.0 * ppp,
        Color32::from_rgba_unmultiplied(255, 190, 80, 255),
    );
    // Те же физ. px → points, что в skeleton_gizmos_ui.
    for j in &joints {
        let (Some(wa), Some(wb)) = (anchor_world(j.a, j.anchor_a), anchor_world(j.b, j.anchor_b))
        else {
            continue;
        };
        if let (Some(sa), Some(sb)) = (
            px_to_pt_opt(crate::editor::to_screen(vp, w, h, wa), ppp),
            px_to_pt_opt(crate::editor::to_screen(vp, w, h, wb), ppp),
        ) {
            painter.line_segment([sa, sb], line_stroke);
            for p in [sa, sb] {
                let r = 5.0 * ppp;
                painter.line_segment([p - egui::vec2(r, r), p + egui::vec2(r, r)], cross_stroke);
                painter.line_segment([p - egui::vec2(r, -r), p + egui::vec2(-r, r)], cross_stroke);
            }
        }
    }
}

/// Скелет выделенного скин-объекта (54a): кости — линии «сустав → родитель»,
/// суставы — точки, корень — крест крупнее. Поза — `local_pose` аниматора
/// (слияние слоёв + поз-модификаторы, то, что видит сцена); аниматора нет
/// (меш ещё не анимировали) — бинд-поза скелета, как у extract.rs. Мировая
/// точка джойнта: `instance.transform × model_pose[j]` — та же композиция,
/// что в mesh.wgsl (`object.model × skin`). Только Edit; тогл — лента
/// «Вид» → «Оверлеи» («кости»). Тот же корневой painter, что у
/// joint_gizmos_ui: под панелями и окнами, клики не глотает.
pub fn skeleton_gizmos_ui(ctx: &egui::Context, world: &World, session: &mut EditorSession) {
    if world.playing || !session.show_skeleton {
        return;
    }
    let Some(sel) = session.selected else {
        return;
    };
    let Some(obj) = world.instances.get(sel) else {
        return;
    };
    let Some(skin) = world.meshes.skin_of(obj.instance.mesh) else {
        return;
    };
    let local = match world.animators.iter().find(|a| a.instance == sel) {
        Some(a) => a
            .controller
            .local_pose(&skin.clips, &skin.blend_spaces, &skin.skeleton),
        None => {
            // Бинд-поза (extract.rs:197): неанимированные джойнты остаются
            // в rest_local; resize — на случай несоответствия длин.
            let mut rest = skin.skeleton.rest_local.clone();
            rest.resize(skin.skeleton.num_joints(), Default::default());
            rest
        }
    };
    let models = skin.skeleton.model_pose(&local);
    let ppp = ctx.pixels_per_point();
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    // Корневой слой, первыми шейпами, до панелей/окон — как joint_gizmos_ui.
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen);
    let painter = &painter;
    let bone_stroke = Stroke::new(
        1.5 * ppp,
        Color32::from_rgba_unmultiplied(150, 235, 130, 220),
    );
    let joint_fill = Color32::from_rgba_unmultiplied(150, 235, 130, 255);
    let root_stroke = Stroke::new(
        2.0 * ppp,
        Color32::from_rgba_unmultiplied(255, 190, 80, 255),
    );
    let m = obj.instance.transform;
    // Screen-space hit test shares projected vertices with the overlay.
    // The last UI frame's rects protect panels against bone selection.
    let pointer = ctx
        .input(|i| {
            if i.pointer.primary_clicked() {
                i.pointer.interact_pos()
            } else {
                None
            }
        })
        .filter(|pos| {
            !session.ui_rects.iter().any(|r| r.contains(*pos))
                && !session.float_rects.values().any(|r| {
                    egui::Rect::from_min_size(egui::pos2(r[0], r[1]), egui::vec2(r[2], r[3]))
                        .contains(*pos)
                })
        });
    let mut closest: Option<(usize, f32)> = None;
    for (a, b) in bone_segments_world(&skin.skeleton, &models, m) {
        if let (Some(sa), Some(sb)) = (
            px_to_pt_opt(crate::editor::to_screen(vp, w, h, a), ppp),
            px_to_pt_opt(crate::editor::to_screen(vp, w, h, b), ppp),
        ) {
            painter.line_segment([sa, sb], bone_stroke);
        }
    }
    // «Хвосты» листовых костей: glTF длин костей не несёт, иначе последняя
    // в цепочке — одинокая точка. Дорисовываем коротыш по направлению
    // родительского сегмента (половина его длины) — визуальная подсказка.
    for (a, b) in leaf_stubs_world(&skin.skeleton, &models, m) {
        if let (Some(sa), Some(sb)) = (
            px_to_pt_opt(crate::editor::to_screen(vp, w, h, a), ppp),
            px_to_pt_opt(crate::editor::to_screen(vp, w, h, b), ppp),
        ) {
            painter.line_segment([sa, sb], bone_stroke);
        }
    }
    for (i, model) in models.iter().enumerate() {
        let Some(s) = px_to_pt_opt(
            crate::editor::to_screen(vp, w, h, m.transform_point3(model.w_axis.truncate())),
            ppp,
        ) else {
            continue;
        };
        if let Some(cursor) = pointer {
            let distance = s.distance(cursor);
            if distance <= 11.0 && closest.is_none_or(|(_, best)| distance < best) {
                closest = Some((i, distance));
            }
        }
        let selected = session.anim_editor.selected_bone == Some(i);
        if selected {
            painter.circle_stroke(s, 7.0 * ppp, Stroke::new(1.8 * ppp, Color32::WHITE));
            painter.text(
                s + egui::vec2(8.0, -8.0),
                Align2::LEFT_BOTTOM,
                &skin.skeleton.names[i],
                FontId::proportional(12.0),
                Color32::WHITE,
            );
        }
        if skin.skeleton.parents[i] < 0 {
            // Корень: крест как у якорей физ-джойнтов — заметен среди точек.
            let r = 4.0 * ppp;
            painter.line_segment([s - egui::vec2(r, r), s + egui::vec2(r, r)], root_stroke);
            painter.line_segment([s - egui::vec2(r, -r), s + egui::vec2(-r, r)], root_stroke);
        } else {
            painter.circle_filled(s, 2.5 * ppp, joint_fill);
        }
    }
    if let Some((joint, _)) = closest {
        session.anim_editor.selected_bone = Some(joint);
        session.anim_editor.pose_draft = None;
    }
    // Local-space IK targets move with the actor. Draw target and pole
    // using the same view/model matrices as bones and skinned geometry.
    if let Some(animator) = world.animators.iter().find(|a| a.instance == sel) {
        let target_stroke = Stroke::new(1.7 * ppp, Color32::from_rgb(90, 225, 250));
        let pole_stroke = Stroke::new(1.3 * ppp, Color32::from_rgb(250, 190, 90));
        for ik in animator.controller.rig_ik.iter().filter(|ik| ik.enabled) {
            let Some(tip) = models.get(ik.joints[2] as usize) else {
                continue;
            };
            let target = m.transform_point3(ik.target);
            let tip_world = m.transform_point3(tip.w_axis.truncate());
            if let (Some(a), Some(b)) = (
                px_to_pt_opt(crate::editor::to_screen(vp, w, h, target), ppp),
                px_to_pt_opt(crate::editor::to_screen(vp, w, h, tip_world), ppp),
            ) {
                painter.circle_stroke(a, 6.0 * ppp, target_stroke);
                painter.line_segment(
                    [a - egui::vec2(4.0, 0.0), a + egui::vec2(4.0, 0.0)],
                    target_stroke,
                );
                painter.line_segment(
                    [a - egui::vec2(0.0, 4.0), a + egui::vec2(0.0, 4.0)],
                    target_stroke,
                );
                painter.line_segment([a, b], Stroke::new(1.0 * ppp, target_stroke.color));
            }
            if let Some(pole) = ik.pole {
                let pole_world = m.transform_point3(pole);
                if let Some(p) = px_to_pt_opt(crate::editor::to_screen(vp, w, h, pole_world), ppp) {
                    painter.circle_stroke(p, 4.0 * ppp, pole_stroke);
                }
            }
        }
        // Arbitrary-length CCD goals are visualized separately from
        // analytic two-bone goals; all coordinates are skeleton-local.
        let multi_stroke = Stroke::new(1.8 * ppp, Color32::from_rgb(180, 125, 255));
        for ik in animator
            .controller
            .rig_multi_ik
            .iter()
            .filter(|ik| ik.enabled)
        {
            let Some(&tip) = ik.joints.last() else {
                continue;
            };
            let Some(end) = models.get(tip as usize) else {
                continue;
            };
            let goal_world = m.transform_point3(ik.target);
            let end_world = m.transform_point3(end.w_axis.truncate());
            if let (Some(goal), Some(end)) = (
                px_to_pt_opt(crate::editor::to_screen(vp, w, h, goal_world), ppp),
                px_to_pt_opt(crate::editor::to_screen(vp, w, h, end_world), ppp),
            ) {
                painter.circle_stroke(goal, 5.0 * ppp, multi_stroke);
                painter.line_segment([goal, end], multi_stroke);
            }
        }
        // Foot targets from the previous resolved Play frame. In Edit,
        // there are no physics contacts, so no misleading grounded marker.
        let foot_stroke = Stroke::new(1.5 * ppp, Color32::from_rgb(250, 215, 110));
        for target in animator.controller.foot_targets.iter().flatten() {
            if let Some(point) = px_to_pt_opt(
                crate::editor::to_screen(vp, w, h, m.transform_point3(target.point)),
                ppp,
            ) {
                painter.circle_stroke(point, 3.5 * ppp, foot_stroke);
            }
        }
    }
}

/// Мировые сегменты костей (54a): пара «мировая позиция родителя → сустава»
/// для каждого джойнта с родителем; корень (parents == -1) сегмента не даёт.
/// Матрицы model_pose в пространстве скелета — доводит instance-трансформ.
fn bone_segments_world(
    skeleton: &graphon_render::anim::Skeleton,
    models: &[glam::Mat4],
    instance: glam::Mat4,
) -> Vec<(glam::Vec3, glam::Vec3)> {
    skeleton
        .parents
        .iter()
        .enumerate()
        .filter(|(i, p)| **p >= 0 && *i < models.len())
        .map(|(i, p)| {
            (
                instance.transform_point3(models[*p as usize].w_axis.truncate()),
                instance.transform_point3(models[i].w_axis.truncate()),
            )
        })
        .collect()
}

/// Визуальные «хвосты» листовых костей (54c): у джойнта без детей нет
/// сегмента «к голове ребёнка» — коротыш от головы по направлению
/// родительского сегмента, половина его длины. Корень-одиночка (родителя
/// нет — неоткуда взять направление) и вырожденный родительский сегмент
/// (~нулевой — направление не определено) хвоста не дают.
fn leaf_stubs_world(
    skeleton: &graphon_render::anim::Skeleton,
    models: &[glam::Mat4],
    instance: glam::Mat4,
) -> Vec<(glam::Vec3, glam::Vec3)> {
    let n = skeleton.parents.len().min(models.len());
    let mut has_child = vec![false; n];
    for &p in &skeleton.parents {
        if p >= 0 && (p as usize) < n {
            has_child[p as usize] = true;
        }
    }
    let mut out = Vec::new();
    for i in 0..n {
        if has_child[i] {
            continue;
        }
        let p = skeleton.parents[i];
        if p < 0 {
            continue;
        }
        let seg = models[i].w_axis.truncate() - models[p as usize].w_axis.truncate();
        if seg.length() < 1e-6 {
            continue;
        }
        let tip = models[i].w_axis.truncate() + seg * 0.5;
        out.push((
            instance.transform_point3(models[i].w_axis.truncate()),
            instance.transform_point3(tip),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneData;
    use crate::world::World;
    use glam::vec3;
    use glam::Mat4;

    /// Сегменты костей (54a): цепочка из трёх джойнтов, локальные смещения
    /// вдоль X; инстанс масштабом 2 и подъёмом +10 по Y даёт мировые пары
    /// «родитель → сустав» (композиция локальных: второй джойнт на 1+2=3
    /// в скелетном пространстве); корень (parents == -1) сегмента не даёт.
    #[test]
    fn bone_segments_chain_with_instance_transform() {
        use graphon_render::anim::{LocalTransform, Skeleton};
        let lt = |x: f32| LocalTransform {
            t: vec3(x, 0.0, 0.0),
            r: glam::Quat::IDENTITY,
            s: glam::Vec3::ONE,
        };
        let skel = Skeleton {
            name: "t".into(),
            parents: vec![-1, 0, 1],
            names: vec!["root".into(), "a".into(), "b".into()],
            rest_local: vec![lt(0.0), lt(1.0), lt(2.0)],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        };
        let models = skel.model_pose(&skel.rest_local);
        let inst = Mat4::from_scale_rotation_translation(
            glam::Vec3::splat(2.0),
            glam::Quat::IDENTITY,
            vec3(0.0, 10.0, 0.0),
        );
        let segs = bone_segments_world(&skel, &models, inst);
        assert_eq!(segs.len(), 2, "корень сегмента не даёт");
        let close = |a: glam::Vec3, b: glam::Vec3| (a - b).length() < 1e-5;
        assert!(close(segs[0].0, vec3(0.0, 10.0, 0.0)), "{:?}", segs[0].0);
        assert!(close(segs[0].1, vec3(2.0, 10.0, 0.0)), "{:?}", segs[0].1);
        assert!(close(segs[1].0, vec3(2.0, 10.0, 0.0)), "{:?}", segs[1].0);
        assert!(close(segs[1].1, vec3(6.0, 10.0, 0.0)), "{:?}", segs[1].1);
    }

    /// Скелет из одного корня: сегментов нет вовсе (рисуется только крест
    /// корня — это путь painter'а, сегменты ему не нужны).
    #[test]
    fn bone_segments_single_root_empty() {
        use graphon_render::anim::Skeleton;
        let skel = Skeleton {
            name: "t".into(),
            parents: vec![-1],
            names: vec!["root".into()],
            rest_local: vec![Default::default()],
            inverse_binds: vec![Mat4::IDENTITY],
        };
        let models = skel.model_pose(&skel.rest_local);
        assert!(bone_segments_world(&skel, &models, Mat4::IDENTITY).is_empty());
        assert!(leaf_stubs_world(&skel, &models, Mat4::IDENTITY).is_empty());
    }

    /// «Хвосты» листовых костей (54c): цепочка 3 джойнтов — хвост только у
    /// последнего (у 0 ребёнок, у 1 ребёнок), по направлению родительского
    /// сегмента, половина его длины (композиция локальных: головы на 0, 1, 3;
    /// сегмент 1→3 длиной 2 → хвост 3→4).
    #[test]
    fn leaf_stubs_chain_tip() {
        use graphon_render::anim::{LocalTransform, Skeleton};
        let lt = |x: f32| LocalTransform {
            t: vec3(x, 0.0, 0.0),
            r: glam::Quat::IDENTITY,
            s: glam::Vec3::ONE,
        };
        let skel = Skeleton {
            name: "t".into(),
            parents: vec![-1, 0, 1],
            names: vec!["a".into(), "b".into(), "c".into()],
            rest_local: vec![lt(0.0), lt(1.0), lt(2.0)],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        };
        let models = skel.model_pose(&skel.rest_local);
        let stubs = leaf_stubs_world(&skel, &models, Mat4::IDENTITY);
        assert_eq!(stubs.len(), 1, "хвост один — у листовой «c»");
        let close = |a: glam::Vec3, b: glam::Vec3| (a - b).length() < 1e-5;
        assert!(close(stubs[0].0, vec3(3.0, 0.0, 0.0)), "{:?}", stubs[0].0);
        assert!(close(stubs[0].1, vec3(4.0, 0.0, 0.0)), "{:?}", stubs[0].1);
    }

    /// Два листа: у обычного — свой хвост; у листа с вырожденным родительским
    /// сегментом (голова совпадает с родителем, длина ~0) — нет: направление
    /// не определено, NaN в кадр не тащим.
    #[test]
    fn leaf_stubs_degenerate_parent_skipped() {
        use graphon_render::anim::{LocalTransform, Skeleton};
        let lt = |x: f32| LocalTransform {
            t: vec3(x, 0.0, 0.0),
            r: glam::Quat::IDENTITY,
            s: glam::Vec3::ONE,
        };
        // j2 и j3 — листы у «b»; у j3 нулевое локальное смещение — голова
        // совпадает с родителем «b» (сегмент ~нулевой).
        let skel = Skeleton {
            name: "t".into(),
            parents: vec![-1, 0, 1, 1],
            names: vec!["a".into(), "b".into(), "c".into(), "d".into()],
            rest_local: vec![lt(0.0), lt(1.0), lt(2.0), lt(0.0)],
            inverse_binds: vec![Mat4::IDENTITY; 4],
        };
        let models = skel.model_pose(&skel.rest_local);
        let stubs = leaf_stubs_world(&skel, &models, Mat4::IDENTITY);
        assert_eq!(stubs.len(), 1, "хвост только у «c», у «d» сегмент нулевой");
        let close = |a: glam::Vec3, b: glam::Vec3| (a - b).length() < 1e-5;
        assert!(close(stubs[0].0, vec3(3.0, 0.0, 0.0)), "{:?}", stubs[0].0);
        assert!(close(stubs[0].1, vec3(4.0, 0.0, 0.0)), "{:?}", stubs[0].1);
    }

    /// Позиции оверлея при ppp≠1 (регресс 54a): to_screen возвращает
    /// ФИЗИЧЕСКИЕ пиксели, painter рисует в points — центр точки-сустава
    /// обязан быть /ppp от физпиксельной проекции. Иначе при масштабе
    /// экрана ≠100% скелет «плыл» от меша, чем дальше камера, тем
    /// заметнее (пользовательский репорт anim_smoke.ges, LogPixels=106).
    #[test]
    fn skeleton_overlay_positions_divide_by_ppp() {
        use graphon_render::anim::{LocalTransform, Skeleton};
        use graphon_render::mesh::SkinAsset;
        // Мини-мир со скин-кубом: скелет из двух джойнтов, второй выше
        // первого на 1 м; инстанс кладём точно в цель камеры — оба
        // сустава гарантированно в кадре (образец mannequin_world).
        let mut world = World::from_scene(&SceneData::demo());
        let rest = vec![
            LocalTransform::default(),
            LocalTransform {
                t: vec3(0.0, 1.0, 0.0),
                r: glam::Quat::IDENTITY,
                s: glam::Vec3::ONE,
            },
        ];
        let skin = SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest,
                inverse_binds: vec![Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(Vec::new()),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.instances[0].instance.transform = Mat4::from_translation(world.camera_target);
        let mut session = crate::editor::test_session();
        session.selected = Some(0);
        // Кадр с экранным масштабом 150%: как у wint-интеграции —
        // native_pixels_per_point на корневом вьюпорте (set_pixels_per_point
        // — зум поверх, без native egui берёт 10000²-дефолт за screen_rect).
        let ctx = egui::Context::default();
        let mut seen_ppp = 0.0f32;
        let mut full = ctx.run_ui(
            {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                ));
                let vp_info = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
                vp_info.inner_rect = raw.screen_rect;
                vp_info.outer_rect = raw.screen_rect;
                vp_info.native_pixels_per_point = Some(1.5);
                raw
            },
            |ctx| {
                seen_ppp = ctx.pixels_per_point();
                skeleton_gizmos_ui(ctx, &world, &mut session);
            },
        );
        full.textures_delta.clear();
        assert!((seen_ppp - 1.5).abs() < 1e-3, "прогон реально при ppp=1.5");
        // Ожидаемая экранная позиция «кончика»: та же формула, что в оверлее,
        // с делением на ppp.
        let ppp = 1.5f32;
        let (w, h) = (1280.0 * ppp, 720.0 * ppp);
        let (fov, near, far) = world.view_params();
        let (_, view, proj) = world.camera(w / h, fov, near, far);
        let vp = proj * view;
        let tip_world = world.camera_target + vec3(0.0, 1.0, 0.0);
        let want = crate::editor::to_screen(vp, w, h, tip_world).expect("кончик в кадре") / ppp;
        let circles: Vec<egui::Pos2> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Circle(c) => Some(c.center),
                _ => None,
            })
            .collect();
        assert_eq!(
            circles.len(),
            1,
            "одна точка-сустав (корень — крест): {circles:?}"
        );
        assert!(
            (circles[0] - want).length() < 0.05,
            "точка нарисована в {:?}, ожидалось (физ. px / ppp) {:?}",
            circles[0],
            want
        );
    }

    /// Проволочное кольцо (36d): перед камерой — полный набор точек,
    /// целиком за камерой — None (рваные кольца не рисуем).
    #[test]
    fn wire_circle_front_and_behind() {
        let world = World::from_scene(&SceneData::demo());
        let (w, h) = (1280.0f32, 720.0f32);
        let (fov, near, far) = world.view_params();
        let (eye, view, proj) = world.camera(w / h, fov, near, far);
        let vp = proj * view;
        let target = world.camera_target;
        // Кольцо на цели камеры — в кадре.
        let ring = wire_circle(target, glam::Vec3::X, glam::Vec3::Z, 1.0, vp, w, h)
            .expect("кольцо перед камерой");
        assert_eq!(ring.len(), 33, "32 сегмента + замыкание");
        // Кольцо за спиной камеры — отсечено.
        let behind = eye - (target - eye).normalize() * 5.0;
        assert!(wire_circle(behind, glam::Vec3::X, glam::Vec3::Z, 1.0, vp, w, h).is_none());
    }

    fn icon_at(out: &[IconDraw], kind: IconKind, name: &str) -> bool {
        out.iter().any(|d| d.kind == kind && d.name == name)
    }

    /// Все не-мешевые сущности демо-сцены собрались; позиции совпадают
    /// с источниками (свободные эмиттер/частицы — собственная pos).
    #[test]
    fn collect_covers_all_entity_kinds() {
        let world = World::from_scene(&SceneData::demo());
        let out = collect_icons(&world);
        assert_eq!(
            out.iter().filter(|d| d.kind == IconKind::Light).count(),
            world.lights.len(),
            "по значку на каждый свет"
        );
        assert_eq!(
            out.iter().filter(|d| d.kind == IconKind::Emitter).count(),
            world.emitters.len()
        );
        assert_eq!(
            out.iter().filter(|d| d.kind == IconKind::Particles).count(),
            world.particles.len()
        );
        assert_eq!(
            out.iter().filter(|d| d.kind == IconKind::Group).count(),
            world.groups.len()
        );
        assert_eq!(
            out.iter().filter(|d| d.kind == IconKind::Camera).count(),
            world.cameras.len()
        );
        assert_eq!(
            out.iter().filter(|d| d.kind == IconKind::Decal).count(),
            world.decals.len()
        );
        // Позиции корневых сущностей — сами точки (39: композит).
        for e in &world.emitters {
            if e.parent.is_none() {
                assert!(out.iter().any(|d| d.kind == IconKind::Emitter
                    && d.name == e.name
                    && d.pos.abs_diff_eq(e.position(), 1e-5)));
            }
        }
    }

    /// Эмиттер и частицы с родителем резолвятся через композит иерархии
    /// (39): локальный offset учитывается, у звука важна только точка.
    #[test]
    fn attached_entities_resolve_host_position() {
        let mut world = World::from_scene(&SceneData::demo());
        let host_id = world.instances[0].id;
        world.emitters.clear();
        world.particles.clear();
        let el = Mat4::from_translation(vec3(999.0, 0.0, 0.0));
        world.emitters.push(crate::world::AudioEmitter {
            source: Default::default(),
            tags: Vec::new(),
            id: 900,
            name: "привязанный".into(),
            buffer: "procedural:ping".into(),
            bus: String::new(),
            parent: Some(host_id),
            local: el,
            transform: el,
            gain: 1.0,
            pitch: 1.0,
            looping: false,
            reference_distance: 1.0,
            max_distance: 10.0,
            send_reverb: 0.0,
            send_echo: 0.0,
            occlusion: 0.0,
        });
        let pl = Mat4::from_translation(vec3(0.0, 2.0, 0.0));
        world.particles.push(crate::world::ParticlesNode {
            tags: Vec::new(),
            id: 901,
            name: "огонёк".into(),
            parent: Some(host_id),
            local: pl,
            transform: pl,
            params: Default::default(),
        });
        world.recompute_hierarchy();
        let out = collect_icons(&world);
        let e = out
            .iter()
            .find(|d| d.kind == IconKind::Emitter && d.name == "привязанный")
            .expect("значок эмиттера с родителем");
        // 39: полный родитель — локальный offset УЧИТЫВАЕТСЯ в композите.
        let expected_e = (world.instances[0].instance.transform * el)
            .w_axis
            .truncate();
        assert!(
            e.pos.abs_diff_eq(expected_e, 1e-4),
            "композит хозяин × local"
        );
        let expected = (world.instances[0].instance.transform * pl)
            .w_axis
            .truncate();
        let p = out
            .iter()
            .find(|d| d.kind == IconKind::Particles && d.name == "огонёк")
            .expect("значок attach-частиц");
        assert!(
            p.pos.abs_diff_eq(expected, 1e-4),
            "offset в системе хозяина"
        );
    }

    /// Бейдж скрипта: имя графа, фолбэк — путь ассета; клик выделяет
    /// меш-хозяин (слот Object).
    #[test]
    fn script_badge_names_graph_or_path() {
        let mut world = World::from_scene(&SceneData::demo());
        world.instances[0].behavior_graph = vec![77];
        world
            .behavior_graph_paths
            .insert(77, "behaviors/spin.geb".into());
        let out = collect_icons(&world);
        assert!(
            icon_at(&out, IconKind::Script, "behaviors/spin.geb"),
            "фолбэк на путь"
        );
        assert_eq!(
            out.iter()
                .find(|d| d.kind == IconKind::Script)
                .unwrap()
                .slot,
            EntitySlot::Object(0),
            "бейдж выбирает меш-хозяин"
        );
    }

    /// Дальние значки рисуются раньше ближних (не перекрывают их).
    #[test]
    fn place_sorts_far_first() {
        let mut world = World::from_scene(&SceneData::demo());
        // Оба огня — вдоль взгляда камеры: гарантированно в кадре.
        let eye = world.camera_position();
        let fwd = (world.camera_target - eye).normalize_or_zero();
        world.lights.clear();
        for (name, d) in [("близкий", 5.0f32), ("далёкий", 40.0)] {
            let local = Mat4::from_translation(eye + fwd * d);
            world.lights.push(crate::world::PointLight {
                id: d as u64,
                name: name.into(),
                parent: None,
                local,
                transform: local,
                color: vec3(1.0, 1.0, 1.0),
                intensity: 1.0,
                radius: 4.0,
                pulse: 1.0,
                spot: None,
                cast_shadows: true,
                ..Default::default()
            });
        }
        let placed = place_icons(&world, 1280.0, 720.0);
        // Значки прочих сущностей демо-сцены не мешают: смотрим только огни.
        let lights: Vec<&PlacedIcon> = placed
            .iter()
            .filter(|p| p.draw.kind == IconKind::Light)
            .collect();
        assert_eq!(lights.len(), 2, "оба огня в кадре");
        let near = lights
            .iter()
            .position(|p| p.draw.name == "близкий")
            .unwrap();
        let far = lights
            .iter()
            .position(|p| p.draw.name == "далёкий")
            .unwrap();
        assert!(far < near, "дальний рисуется раньше (индекс меньше)");
    }

    /// Headless-кадр icons_ui: чистый egui::Context без winit, экран
    /// 1280×720 (ppp=1 — физ. px равны points). Возвращает FullOutput —
    /// из shapes берётся факт рисования.
    fn run_icons_ui(
        world: &World,
        session: &mut EditorSession,
        interactive: bool,
    ) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 720.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            crate::icons::icons_ui(ctx, world, session, interactive)
        });
        // Контракт egui 0.36: TexturesDelta с неприменёнными изменениями
        // паникует в Drop — рендерера в тесте нет, атлас шрифтов сбрасываем.
        full.textures_delta.clear();
        full
    }

    /// Хит-прямоугольники пишутся по одному на значок кадра — их читает
    /// finish_click (клик по значку выделяет сущность).
    #[test]
    fn icons_ui_records_hits_for_every_placed_icon() {
        let world = World::from_scene(&SceneData::demo());
        let mut session = crate::editor::test_session();
        run_icons_ui(&world, &mut session, true);
        let placed = place_icons(&world, 1280.0, 720.0);
        assert!(!placed.is_empty(), "в демо-сцене есть значки в кадре");
        assert_eq!(
            session.icon_hits.len(),
            placed.len(),
            "хит на каждый значок"
        );
        for ((_, slot), p) in session.icon_hits.iter().zip(&placed) {
            assert_eq!(*slot, p.draw.slot, "слот хита совпадает со значком");
        }
    }

    /// Захват камеры: интерактив гасится (icon_hits пуст — клики при облёте
    /// невозможны, замороженный указатель не подсвечивает), но слой
    /// рисуется — значки не исчезают при движении камеры.
    #[test]
    fn icons_ui_while_camera_grabbed_draws_without_hits() {
        let world = World::from_scene(&SceneData::demo());
        let mut session = crate::editor::test_session();
        let out = run_icons_ui(&world, &mut session, false);
        assert!(session.icon_hits.is_empty(), "хит-тест при захвате погашен");
        assert!(
            !out.shapes.is_empty(),
            "значки рисуются и при захвате камеры"
        );
        // Контроль: тот же кадр с интерактивом даёт хиты.
        run_icons_ui(&world, &mut session, true);
        assert!(!session.icon_hits.is_empty());
    }
}
