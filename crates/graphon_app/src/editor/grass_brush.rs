//! Режим «Расселение» (Э1): кисть расстановки кустов травы.
//!
//! Модель Nature Instances: пользователь выделяет объект-«поле», ЛКМ в
//! режиме рассеивания сажает кусты (процедурный меш blade) на ЛЮБУЮ
//! поверхность сцены — попадание луча [`World::pick_surface`] запекает
//! точку с нормалью в локальное пространство поля, хост после расстановки
//! не нужен. Кандидаты даба — диск Фибоначчи в плоскости касания,
//! репроецируются на реальную геометрию коротким лучом вдоль −нормали.
//! Undo — одна команда [`Command::GrassStroke`] на жест, значения (не
//! индексы): снимки терпят перестановки списка точек.

use egui::Context;
use glam::Vec3;

use super::brush::{brush_world_radius, Tool};
use super::*;
use crate::scene::{trim_zero3, GesGrassField, GesGrassPoint};

/// Режим кисти расселения (Э1): посадка или вырывание.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrassMode {
    /// Сажать кусты в радиусе даба.
    Paint,
    /// Вырвать кусты в радиусе даба.
    Erase,
}

/// Настройки кисти расселения (Э1). Session-only.
#[derive(Clone, Copy, Debug)]
pub struct GrassSettings {
    /// Радиус кисти в пикселях экрана (мир — через дистанцию попадания,
    /// как у вершинной кисти).
    pub radius_px: f32,
    /// Шаг расстановки в долях мирового радиуса: новый куст не ближе
    /// spacing·radius ни к одной уже саженой точке поля.
    pub spacing: f32,
    /// Режим: сажать / вырывать.
    pub mode: GrassMode,
}

impl Default for GrassSettings {
    fn default() -> Self {
        Self {
            radius_px: 90.0,
            spacing: 0.35,
            mode: GrassMode::Paint,
        }
    }
}

/// Активный мазок рассеивания (Э1): от ЛКМ-пресса до отпускания. Поле и
/// режим зафиксированы прессом — переключение выделения mid-stroke мазок
/// не меняет.
pub struct GrassDrag {
    /// Жест: undo сливает мазки одного жеста в одну команду.
    pub gesture: u64,
    /// Индекс объекта-поля в `World::instances` (цель — выделенный объект).
    pub field_index: usize,
    /// Поле создано этим жестом (до пресса компонента не было): пустой
    /// жест откатывает создание, undo снимает поле целиком.
    pub created_field: bool,
    /// Накопленные точки жеста: при Paint — посаженные, при Erase —
    /// вырванные (для undo/redo значениями).
    pub points: Vec<GesGrassPoint>,
    /// Последнее мировое попадание: отрезок между ним и новым разбивается
    /// на дабы с шагом полрадиуса — мазок не рвётся при быстрой мыши.
    pub last_hit: Option<Vec3>,
    /// Мировая нормаль последнего попадания: плоскость кандидатов даба.
    pub last_normal: Vec3,
}

/// Кандидаты даба на плоскости касания: диск Фибоначчи (золотой угол) —
/// равномерное покрытие без RNG; порядок детерминирован.
const GOLDEN_ANGLE: f32 = 2.399_963_2;

/// Локальная точка поля из мирового попадания: обратная композиция
/// трансформом поля. Нормаль — обратным линейным преобразованием
/// (shortcut: некорректно при неравномерном масштабе поля, Э1 сажает
/// поля без скью — при упоре в non-uniform scale завезти inverse-transpose).
fn localize(field_inv: &glam::Mat4, world: Vec3, normal: Vec3) -> GesGrassPoint {
    let pos = field_inv.transform_point3(world);
    let n = field_inv.transform_vector3(normal);
    let n = if n.length_squared() > 1e-8 { n.normalize() } else { Vec3::Y };
    GesGrassPoint {
        pos: trim_zero3(pos.to_array()),
        normal: trim_zero3(n.to_array()),
    }
}

/// Один даб посадки (Э1): кандидаты диска Фибоначчи в плоскости касания
/// репроецируются на реальную геометрию лучом вдоль −нормали (кривизна и
/// соседние объекты учитываются), отсеиваются по спейсингу к уже саженым.
fn paint_dab(world: &mut World, drag: &mut GrassDrag, settings: GrassSettings, center: Vec3) {
    let radius = dab_radius(world, settings, center);
    let field = world.instances[drag.field_index].instance.transform;
    let field_inv = field.inverse();
    let n = drag.last_normal;
    let n = if n.length_squared() > 1e-8 { n.normalize() } else { Vec3::Y };
    let tangent = n.any_orthonormal_vector();
    let bitangent = n.cross(tangent);
    let spacing = (radius * settings.spacing).max(0.02);
    // Число кандидатов: площадь диска / площадь на точку.
    let count = ((std::f32::consts::PI * radius * radius / (spacing * spacing)).ceil() as usize)
        .max(1);
    for k in 0..count {
        let frac = (k as f32 + 0.5) / count as f32;
        let r = radius * frac.sqrt();
        let a = k as f32 * GOLDEN_ANGLE;
        let off = tangent * (r * a.cos()) + bitangent * (r * a.sin());
        let probe_origin = center + off + n * radius.max(0.25);
        let Some((hit, hit_n)) = world.pick_surface(probe_origin, -n) else {
            continue;
        };
        // Страховка от провала на дальнюю геометрию под плоскостью касания.
        if hit.distance(center + off) > radius * 2.0 {
            continue;
        }
        let p = localize(&field_inv, hit, hit_n);
        // Спейсинг: к существующим точкам поля и к точкам этого же жеста.
        // Борьба с borrow-checker: проверка — независимый блок, мутация ниже.
        let crowded = {
            let field_points: &[GesGrassPoint] = world.instances[drag.field_index]
                .grass
                .as_ref()
                .map(|g| g.points.as_slice())
                .unwrap_or(&[]);
            let near = |pts: &[GesGrassPoint]| {
                pts.iter().any(|q| {
                    (Vec3::from_array(q.pos) - Vec3::from_array(p.pos)).length_squared()
                        < spacing * spacing
                })
            };
            near(field_points) || near(&drag.points)
        };
        if crowded {
            continue;
        }
        if let Some(g) = world.instances[drag.field_index].grass.as_mut() {
            g.points.push(p);
        }
        drag.points.push(p);
    }
}

/// Один даб вырывания (Э1): точки поля в мировом радиусе даба выкидываются,
/// вырванные значения копятся в жесте для undo.
fn erase_dab(world: &mut World, drag: &mut GrassDrag, settings: GrassSettings, center: Vec3) {
    let radius = dab_radius(world, settings, center);
    let field = world.instances[drag.field_index].instance.transform;
    let Some(g) = world.instances[drag.field_index].grass.as_mut() else {
        return;
    };
    let mut removed = Vec::new();
    g.points.retain(|p| {
        let world_p = field.transform_point3(Vec3::from_array(p.pos));
        if world_p.distance(center) < radius {
            removed.push(*p);
            false
        } else {
            true
        }
    });
    drag.points.extend(removed);
}

/// Мировой радиус кисти рассеивания: как у вершинной кисти — константа
/// на экране, миру растёт с дистанцией попадания.
fn dab_radius(world: &World, settings: GrassSettings, center: Vec3) -> f32 {
    let (fov, _, _) = world.view_params();
    brush_world_radius(settings.radius_px, world.camera_position().distance(center), fov, VIEWPORT_H)
}

/// Высота вьюпорта в px для мирового радиуса (значение как у панелей,
/// точный размер окна на дабы не влияет — константа достаточна).
const VIEWPORT_H: f32 = 1080.0;

impl EditorSession {
    /// Нажатие ЛКМ в режиме рассеивания (Э1): жест начинается, если есть
    /// выделенный объект (он — поле) и луч попал в геометрию. Поле у
    /// объекта без компонента создаётся на месте (пустой жест откатывает
    /// создание). Всегда съедает ЛКМ.
    pub fn grass_press(&mut self, world: &mut World, click: (f32, f32), size: (u32, u32)) {
        self.grass_gesture += 1;
        let Some(field_index) = self.selected else {
            return;
        };
        if !world.instances[field_index].enabled {
            return;
        }
        let (fov, near, far) = world.view_params();
        let (ro, rd) = world.screen_ray(click, size, fov, near, far);
        let Some((hit, normal)) = world.pick_surface(ro, rd) else {
            return;
        };
        let created_field = world.instances[field_index].grass.is_none();
        if created_field {
            world.instances[field_index].grass = Some(GesGrassField::default());
        }
        let mut drag = GrassDrag {
            gesture: self.grass_gesture,
            field_index,
            created_field,
            points: Vec::new(),
            last_hit: Some(hit),
            last_normal: normal,
        };
        let settings = self.grass;
        if world.instances[field_index].grass.is_some() {
            if settings.mode == GrassMode::Paint {
                paint_dab(world, &mut drag, settings, hit);
            } else {
                erase_dab(world, &mut drag, settings, hit);
            }
        }
        self.grass_drag = Some(drag);
    }

    /// Движение курсора при активном мазке рассеивания (Э1): дабы по
    /// мировому отрезку от прошлого попадания (шаг полрадиуса). Промах
    /// молча приостанавливает мазок.
    pub fn grass_move(&mut self, world: &mut World, click: (f32, f32), size: (u32, u32)) {
        let Some(drag) = self.grass_drag.as_mut() else {
            return;
        };
        let (fov, near, far) = world.view_params();
        let (ro, rd) = world.screen_ray(click, size, fov, near, far);
        let Some((hit, normal)) = world.pick_surface(ro, rd) else {
            drag.last_hit = None;
            return;
        };
        drag.last_normal = normal;
        let settings = self.grass;
        let Some(last) = drag.last_hit else {
            drag.last_hit = Some(hit);
            return;
        };
        let radius = dab_radius(world, settings, hit);
        let seg = hit - last;
        let step = (radius * 0.5).max(1e-3);
        let n = ((seg.length() / step) as usize).max(1);
        for k in 1..=n {
            let c = last + seg * (k as f32 / n as f32);
            if settings.mode == GrassMode::Paint {
                paint_dab(world, drag, settings, c);
            } else {
                erase_dab(world, drag, settings, c);
            }
        }
        drag.last_hit = Some(hit);
    }

    /// Отпускание ЛКМ рассеивания (Э1): одна undo-команда на жест. Пустой
    /// жест (промах с созданием поля) откатывает создание. true — были точки.
    pub fn grass_release(&mut self, world: &mut World) -> bool {
        let Some(drag) = self.grass_drag.take() else {
            return false;
        };
        if drag.points.is_empty() {
            if drag.created_field {
                world.instances[drag.field_index].grass = None;
            }
            return false;
        }
        let paint = self.grass.mode == GrassMode::Paint;
        self.push_grass_stroke(
            drag.field_index,
            drag.gesture,
            paint,
            drag.created_field,
            drag.points,
        );
        world.touch();
        true
    }

    /// Обрыв мазка рассеивания без undo-команды (потеря курсора/окна):
    /// точки остаются на поле, история не пишется.
    pub fn abort_grass_stroke(&mut self) {
        self.grass_drag = None;
    }
}

/// Прицел кисти рассеивания (Э1): окружность мирового радиуса в точке
/// попадания (как у вершинной кисти) + маркер «нет поля». Сквозной слой.
pub(crate) fn cursor_ui(
    ctx: &Context,
    world: &World,
    session: &EditorSession,
    size_px: (u32, u32),
) {
    if session.selected.is_none() {
        return;
    }
    let Some(pos_pts) = ctx.input(|i| i.pointer.latest_pos()) else {
        return;
    };
    if session.ui_rects.iter().any(|r| r.contains(pos_pts)) {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let click = (pos_pts.x * ppp, pos_pts.y * ppp);
    let (fov, near, far) = world.view_params();
    let (ro, rd) = world.screen_ray(click, size_px, fov, near, far);
    let Some((hit, normal)) = world.pick_surface(ro, rd) else {
        return;
    };
    let radius = brush_world_radius(
        session.grass.radius_px,
        ro.distance(hit),
        fov,
        size_px.1.max(1) as f32,
    );
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let mut p = ctx.layer_painter(egui::LayerId::background());
    p.set_clip_rect(screen);
    let p = &p;
    let (_, view, proj) = world.camera(
        size_px.0.max(1) as f32 / size_px.1.max(1) as f32,
        fov,
        near,
        far,
    );
    let view_proj = proj * view;
    let n = normal.normalize_or_zero();
    let tangent = n.any_orthonormal_vector();
    let bitangent = n.cross(tangent);
    const SEGMENTS: usize = 32;
    let mut points = Vec::with_capacity(SEGMENTS + 1);
    for k in 0..=SEGMENTS {
        let a = (k as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
        let world_p = hit + (tangent * a.cos() + bitangent * a.sin()) * radius;
        let clip4 = view_proj * world_p.extend(1.0);
        points.push(egui::pos2(
            ((clip4.x / clip4.w + 1.0) * 0.5 * size_px.0.max(1) as f32) / ppp,
            ((1.0 - clip4.y / clip4.w) * 0.5 * size_px.1.max(1) as f32) / ppp,
        ));
    }
    let color = match session.grass.mode {
        GrassMode::Paint => crate::theme::ACCENT,
        GrassMode::Erase => crate::theme::STATUS_WARN,
    };
    p.add(egui::Shape::line(points, egui::Stroke::new(1.5, color)));
}

/// Плавающее окно «Расселение» (Э1): настройки кисти. Крестик — выход
/// в инструмент выбора.
pub(crate) fn panel_ui(ctx: &Context, session: &mut EditorSession) {
    if session.tool != Tool::Grass {
        return;
    }
    let mut open = true;
    egui::Window::new("Расселение")
        .id(egui::Id::new(super::WIN_GRASS))
        .open(&mut open)
        .default_size([280.0, 150.0])
        .show(ctx, |ui| {
            let grass = &mut session.grass;
            ui.horizontal(|ui| {
                ui.label("Режим");
                ui.radio_value(&mut grass.mode, GrassMode::Paint, "Сажать");
                ui.radio_value(&mut grass.mode, GrassMode::Erase, "Вырывать");
            });
            ui.add(
                egui::Slider::new(&mut grass.radius_px, 8.0..=512.0)
                    .text("Радиус, px")
                    .integer(),
            );
            ui.add(egui::Slider::new(&mut grass.spacing, 0.05..=1.0).text("Шаг (×радиуса)"));
            ui.separator();
            ui.label(
                egui::RichText::new("Выделите объект-поле, ЛКМ — сажать/вырывать")
                    .weak()
                    .small(),
            );
        });
    if !open {
        session.tool = Tool::Select;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{test_session, Command};
    use super::*;
    use glam::vec3;

    const FOV: f32 = 50.0;
    const SIZE: (u32, u32) = (1280, 720);
    const CENTER: (f32, f32) = (640.0, 360.0);

    /// Полный жест посадки (Э1): клик по кубу сажает кусты в поле
    /// выделенного объекта; undo выкидывает посаженные, redo возвращает;
    /// поле, созданное жестом, снимается undo целиком.
    #[test]
    fn grass_stroke_plants_and_undo_restores() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        world.set_free_camera(vec3(0.0, 0.85, 5.0), vec3(0.0, 0.85, 0.0));
        let mut session = test_session();
        session.grass.radius_px = 512.0;
        session.grass.spacing = 0.2;

        // Поле — объект 0 (земля-плоскость); сажаем по кубу (объект 1).
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        assert!(
            session.grass_drag.is_some(),
            "попадание в куб — мазок начат"
        );
        assert!(
            world.instances[0].grass.is_some(),
            "поле создано жестом на объекте 0"
        );
        let planted = world.instances[0]
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert!(planted > 0, "даб посадил кусты: {planted}");

        session.grass_release(&mut world);
        assert_eq!(session.undo.len(), 1, "жест — одна undo-команда");
        let before = world.instances[0]
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);

        // Undo: поле (созданное жестом) снимается целиком.
        let cmd = session.undo[0].clone();
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo посадки");
        assert!(
            world.instances[0].grass.is_none(),
            "undo снял созданное жестом поле"
        );
        // Redo: поле и точки возвращаются.
        crate::editor::undo::apply_command(&mut world, &cmd, false).expect("redo посадки");
        assert_eq!(
            world.instances[0].grass.as_ref().map(|g| g.points.len()),
            Some(before),
            "redo вернул те же точки"
        );

        // Вырвывание: второй жест в Erase выкидывает точки, undo возвращает.
        session.grass.mode = GrassMode::Erase;
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let after_erase = world.instances[0]
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert!(after_erase < before, "Erase вырвал кусты: {before} → {after_erase}");
        assert_eq!(session.undo.len(), 2, "второй жест — вторая команда");
        let cmd = session.undo[1].clone();
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo вырывания");
        assert_eq!(
            world.instances[0].grass.as_ref().map(|g| g.points.len()),
            Some(before),
            "undo вырывания вернул точки"
        );
    }

    /// Слияние жеста: два даба одного жеста (press → move) — одна команда,
    /// точки накопились; другой жест — отдельная.
    #[test]
    fn grass_stroke_merges_gesture() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        world.set_free_camera(vec3(0.0, 0.85, 5.0), vec3(0.0, 0.85, 0.0));
        let mut session = test_session();
        session.grass.radius_px = 256.0;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_move(&mut world, (CENTER.0 + 40.0, CENTER.1), SIZE);
        session.grass_release(&mut world);
        assert_eq!(session.undo.len(), 1, "два даба одного жеста — одна команда");
        if let Command::GrassStroke { points, .. } = &session.undo[0] {
            assert!(
                points.len() > 1,
                "команда накопила точки обоих дабов: {}",
                points.len()
            );
        } else {
            panic!("вершина истории — GrassStroke");
        }
    }
}
