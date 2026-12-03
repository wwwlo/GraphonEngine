//! Painter-иконки ribbon-ленты (этап 4): единый силуэтный набор вместо
//! текстовых глифов. Стиль — как у editor/widgets.rs::paint_*_icon:
//! штрих 1.5 px в квадрате ~20 px, цвет (активный/обычный/выключенный)
//! выбирает вызывающий — paint принимает готовый Color32.
//!
//! Силуэты намеренно простые и различимые в 20 px: пункт ленты дублируется
//! подписью, иконка — ускоритель распознавания, а не самодостаточный знак.

use egui::{pos2, Color32, Painter, Pos2, Rect, Shape, Stroke};

/// Иконка пункта ленты.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RibIcon {
    // Файл
    New,
    Open,
    Save,
    SaveAs,
    Recent,
    Import,
    Gear,
    // Создать
    Cube,
    Sphere,
    Plane,
    Cylinder,
    Cone,
    Torus,
    Light,
    Camera,
    Particles,
    Decal,
    Empty,
    Sound,
    Prefab,
    /// Игровой UI канвас: рамка с вложенным прямоугольником.
    Canvas,
    /// Локальный вольюм (пост/туман-сфера): окружность с ядром.
    Volume,
    // Редактирование
    Undo,
    Redo,
    History,
    Copy,
    Paste,
    Duplicate,
    Delete,
    Move,
    Rotate,
    Scale,
    Multi,
    Local,
    Attach,
    Detach,
    Focus,
    // Вид
    Grid,
    Step,
    Icons,
    Names,
    Frustum,
    /// Скелет выделенного рига (54a): кости-линии и суставы-точки.
    Bones,
    /// Проволочные формы коллайдеров всех объектов с физикой.
    Colliders,
    Navmesh,
    /// Живые пути, цели и состояния агентов в Play.
    AiDebug,
    /// Объём световых проб (APV): сетка точек.
    Probes,
    Bookmark,
    CamReset,
    ChevronLeft,
    ChevronRight,
    // Игра
    Play,
    Pause,
    Stop,
    Crosshair,
    // Качество
    Shadow,
    Taa,
    Cascades,
    Glass,
    Ssr,
    Fog,
    Cas,
    Stat,
}

impl RibIcon {
    /// Все иконки — дымовой тест отрисовки (ribbon.rs).
    pub const ALL: [RibIcon; 63] = [
        RibIcon::New,
        RibIcon::Open,
        RibIcon::Save,
        RibIcon::SaveAs,
        RibIcon::Recent,
        RibIcon::Import,
        RibIcon::Gear,
        RibIcon::Cube,
        RibIcon::Sphere,
        RibIcon::Plane,
        RibIcon::Cylinder,
        RibIcon::Cone,
        RibIcon::Torus,
        RibIcon::Light,
        RibIcon::Camera,
        RibIcon::Particles,
        RibIcon::Decal,
        RibIcon::Empty,
        RibIcon::Sound,
        RibIcon::Prefab,
        RibIcon::Canvas,
        RibIcon::Volume,
        RibIcon::Undo,
        RibIcon::Redo,
        RibIcon::History,
        RibIcon::Copy,
        RibIcon::Paste,
        RibIcon::Duplicate,
        RibIcon::Delete,
        RibIcon::Move,
        RibIcon::Rotate,
        RibIcon::Scale,
        RibIcon::Multi,
        RibIcon::Local,
        RibIcon::Attach,
        RibIcon::Detach,
        RibIcon::Focus,
        RibIcon::Grid,
        RibIcon::Step,
        RibIcon::Icons,
        RibIcon::Names,
        RibIcon::Frustum,
        RibIcon::Bones,
        RibIcon::Colliders,
        RibIcon::Navmesh,
        RibIcon::AiDebug,
        RibIcon::Probes,
        RibIcon::Bookmark,
        RibIcon::CamReset,
        RibIcon::ChevronLeft,
        RibIcon::ChevronRight,
        RibIcon::Play,
        RibIcon::Pause,
        RibIcon::Stop,
        RibIcon::Crosshair,
        RibIcon::Shadow,
        RibIcon::Taa,
        RibIcon::Cascades,
        RibIcon::Glass,
        RibIcon::Ssr,
        RibIcon::Fog,
        RibIcon::Cas,
        RibIcon::Stat,
    ];
}

type P = Pos2;

#[inline]
fn seg(p: &Painter, a: P, b: P, s: Stroke) {
    p.add(Shape::line_segment([a, b], s));
}

#[inline]
fn closed(p: &Painter, pts: Vec<P>, s: Stroke) {
    p.add(Shape::closed_line(pts, s));
}

#[inline]
fn filled(p: &Painter, pts: Vec<P>, color: Color32) {
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Куб Безье (дуги цилиндра/конуса): от a к b с контрольными c1/c2.
fn curve(p: &Painter, a: P, c1: P, c2: P, b: P, s: Stroke) {
    p.add(egui::epaint::CubicBezierShape::from_points_stroke(
        [a, c1, c2, b],
        false,
        Color32::TRANSPARENT,
        s,
    ));
}

/// Рисунок иконки в квадрате rect (~20×20).
pub fn paint(p: &Painter, rect: Rect, color: Color32, icon: RibIcon) {
    let s = Stroke::new(1.5, color);
    let c = rect.center();
    let (cx, cy) = (c.x, c.y);
    match icon {
        RibIcon::New => {
            // Лист с загнутым уголом и плюсом.
            let page = Rect::from_min_size(pos2(cx - 5.5, cy - 7.0), egui::vec2(11.0, 14.0));
            p.rect_stroke(page, 1.5, s, egui::StrokeKind::Inside);
            seg(
                p,
                pos2(page.right() - 3.5, page.top()),
                pos2(page.right() - 3.5, page.top() + 3.5),
                s,
            );
            seg(
                p,
                pos2(page.right() - 3.5, page.top() + 3.5),
                pos2(page.right(), page.top() + 3.5),
                s,
            );
            seg(p, pos2(cx - 2.5, cy + 3.0), pos2(cx + 2.5, cy + 3.0), s);
            seg(p, pos2(cx, cy + 0.5), pos2(cx, cy + 5.5), s);
        }
        RibIcon::Open => {
            // Папка: язычок + корпус (как paint_browser_icon).
            p.rect_filled(
                Rect::from_min_size(pos2(cx - 7.0, cy - 5.5), egui::vec2(6.5, 3.5)),
                1.0,
                color,
            );
            p.rect_filled(
                Rect::from_min_max(pos2(cx - 7.0, cy - 3.5), pos2(cx + 7.0, cy + 5.5)),
                1.0,
                color,
            );
        }
        RibIcon::Save => {
            // Дискета: корпус, окно, щель.
            let body = Rect::from_min_size(pos2(cx - 6.0, cy - 6.5), egui::vec2(12.0, 13.0));
            p.rect_stroke(body, 1.5, s, egui::StrokeKind::Inside);
            p.rect_stroke(
                Rect::from_min_size(pos2(cx - 3.5, cy + 0.5), egui::vec2(7.0, 4.5)),
                1.0,
                s,
                egui::StrokeKind::Inside,
            );
            seg(p, pos2(cx - 3.5, cy - 3.5), pos2(cx + 3.5, cy - 3.5), s);
        }
        RibIcon::SaveAs => {
            // Маленькая дискета + стрелка вниз-вправо.
            let body = Rect::from_min_size(pos2(cx - 7.0, cy - 7.0), egui::vec2(9.5, 10.0));
            p.rect_stroke(body, 1.5, s, egui::StrokeKind::Inside);
            seg(p, pos2(cx - 4.5, cy - 3.0), pos2(cx - 0.5, cy - 3.0), s);
            seg(p, pos2(cx + 2.0, cy + 2.0), pos2(cx + 2.0, cy + 6.5), s);
            seg(p, pos2(cx + 2.0, cy + 6.5), pos2(cx - 0.5, cy + 4.5), s);
            seg(p, pos2(cx + 2.0, cy + 6.5), pos2(cx + 4.5, cy + 4.5), s);
        }
        RibIcon::Recent | RibIcon::History => {
            // Часы: круг и две стрелки.
            p.circle_stroke(c, 7.0, s);
            seg(p, c, pos2(cx, cy - 4.5), s);
            seg(p, c, pos2(cx + 3.5, cy + 1.5), s);
        }
        RibIcon::Import => {
            // Лоток со стрелкой вниз.
            seg(p, pos2(cx - 6.5, cy - 5.0), pos2(cx - 6.5, cy + 5.5), s);
            seg(p, pos2(cx - 6.5, cy + 5.5), pos2(cx + 6.5, cy + 5.5), s);
            seg(p, pos2(cx + 6.5, cy + 5.5), pos2(cx + 6.5, cy - 5.0), s);
            seg(p, pos2(cx, cy - 6.5), pos2(cx, cy + 1.0), s);
            seg(p, pos2(cx, cy + 1.0), pos2(cx - 2.5, cy - 1.5), s);
            seg(p, pos2(cx, cy + 1.0), pos2(cx + 2.5, cy - 1.5), s);
        }
        RibIcon::Gear => {
            // Шестерня: венец с восемью зубьями и ступица.
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let (dx, dy) = (a.cos(), a.sin());
                seg(
                    p,
                    pos2(cx + dx * 5.0, cy + dy * 5.0),
                    pos2(cx + dx * 7.0, cy + dy * 7.0),
                    s,
                );
            }
            p.circle_stroke(c, 4.5, s);
            p.circle_filled(c, 1.3, color);
        }
        RibIcon::Cube => {
            // Изометрический гексагон + Y внутри.
            let pts = vec![
                pos2(cx, cy - 7.0),
                pos2(cx + 6.0, cy - 3.5),
                pos2(cx + 6.0, cy + 3.5),
                pos2(cx, cy + 7.0),
                pos2(cx - 6.0, cy + 3.5),
                pos2(cx - 6.0, cy - 3.5),
            ];
            closed(p, pts, s);
            seg(p, c, pos2(cx, cy - 7.0), s);
            seg(p, c, pos2(cx - 6.0, cy + 3.5), s);
            seg(p, c, pos2(cx + 6.0, cy + 3.5), s);
        }
        RibIcon::Sphere => {
            // Окружность + меридиан.
            p.circle_stroke(c, 7.0, s);
            p.rect_stroke(
                Rect::from_center_size(c, egui::vec2(8.0, 14.0)),
                4.0,
                Stroke::new(1.2, color),
                egui::StrokeKind::Inside,
            );
        }
        RibIcon::Plane => {
            // Тонкая плита в перспективе.
            closed(
                p,
                vec![
                    pos2(cx - 8.0, cy + 2.5),
                    pos2(cx + 8.0, cy + 2.5),
                    pos2(cx + 5.0, cy - 2.5),
                    pos2(cx - 5.0, cy - 2.5),
                ],
                s,
            );
        }
        RibIcon::Cylinder => {
            // Верхний эллипс, боковины, нижняя дуга.
            p.rect_stroke(
                Rect::from_center_size(pos2(cx, cy - 5.0), egui::vec2(13.0, 5.0)),
                2.5,
                s,
                egui::StrokeKind::Inside,
            );
            seg(p, pos2(cx - 6.5, cy - 5.0), pos2(cx - 6.5, cy + 4.5), s);
            seg(p, pos2(cx + 6.5, cy - 5.0), pos2(cx + 6.5, cy + 4.5), s);
            curve(
                p,
                pos2(cx - 6.5, cy + 4.5),
                pos2(cx - 6.5, cy + 7.0),
                pos2(cx + 6.5, cy + 7.0),
                pos2(cx + 6.5, cy + 4.5),
                s,
            );
        }
        RibIcon::Cone => {
            // Треугольник + дуга основания.
            closed(
                p,
                vec![
                    pos2(cx, cy - 7.0),
                    pos2(cx - 6.5, cy + 3.5),
                    pos2(cx + 6.5, cy + 3.5),
                ],
                s,
            );
            curve(
                p,
                pos2(cx - 6.5, cy + 3.5),
                pos2(cx - 6.5, cy + 6.5),
                pos2(cx + 6.5, cy + 6.5),
                pos2(cx + 6.5, cy + 3.5),
                s,
            );
        }
        RibIcon::Torus => {
            // Два эллипса.
            p.rect_stroke(
                Rect::from_center_size(c, egui::vec2(16.0, 11.0)),
                5.5,
                s,
                egui::StrokeKind::Inside,
            );
            p.rect_stroke(
                Rect::from_center_size(c, egui::vec2(7.0, 4.5)),
                2.25,
                s,
                egui::StrokeKind::Inside,
            );
        }
        RibIcon::Light => {
            // Лампа: колба, цоколь, лучи.
            p.circle_stroke(pos2(cx, cy - 1.5), 4.5, s);
            seg(p, pos2(cx - 2.5, cy + 4.0), pos2(cx + 2.5, cy + 4.0), s);
            seg(p, pos2(cx - 1.5, cy + 6.0), pos2(cx + 1.5, cy + 6.0), s);
            for (dx, dy) in [(-6.5, -6.5), (0.0, -8.0), (6.5, -6.5)] {
                seg(
                    p,
                    pos2(cx + dx * 0.8, cy - 1.5 + dy * 0.8),
                    pos2(cx + dx, cy - 1.5 + dy),
                    s,
                );
            }
        }
        RibIcon::Camera => {
            // Камера: корпус, объектив, видоискатель.
            let body = Rect::from_min_size(pos2(cx - 7.0, cy - 2.5), egui::vec2(14.0, 9.0));
            p.rect_stroke(body, 2.0, s, egui::StrokeKind::Inside);
            p.circle_stroke(pos2(cx - 1.0, cy + 2.0), 2.5, s);
            p.rect_filled(
                Rect::from_min_size(pos2(cx + 2.0, cy - 5.0), egui::vec2(4.0, 2.5)),
                1.0,
                color,
            );
        }
        RibIcon::Particles => {
            // Четыре искры-точки разного размера.
            p.circle_filled(pos2(cx - 4.0, cy - 3.5), 2.0, color);
            p.circle_filled(pos2(cx + 3.5, cy - 4.5), 1.4, color);
            p.circle_filled(pos2(cx + 4.5, cy + 3.0), 2.4, color);
            p.circle_filled(pos2(cx - 2.5, cy + 4.5), 1.3, color);
        }
        RibIcon::Decal => {
            // Наклейка: квадрат со скошенным углом.
            let a = pos2(cx - 6.0, cy - 6.0);
            let b = pos2(cx + 3.0, cy - 6.0);
            let cut = pos2(cx + 6.0, cy - 3.0);
            let d = pos2(cx + 6.0, cy + 6.0);
            let e = pos2(cx - 6.0, cy + 6.0);
            closed(p, vec![a, b, cut, d, e], s);
            seg(p, b, pos2(cx + 3.0, cy - 3.0), s);
            seg(p, pos2(cx + 3.0, cy - 3.0), cut, s);
        }
        RibIcon::Empty => {
            // Пустышка: угловые скобки пунктирного квадрата.
            for (sx, sy) in [(-1.0f32, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let corner = pos2(cx + sx * 6.0, cy + sy * 6.0);
                seg(p, corner, pos2(corner.x - sx * 3.5, corner.y), s);
                seg(p, corner, pos2(corner.x, corner.y - sy * 3.5), s);
            }
        }
        RibIcon::Sound => {
            // Нота: головка, стержень, флажок.
            p.circle_filled(pos2(cx - 3.0, cy + 4.0), 2.5, color);
            seg(p, pos2(cx - 0.5, cy + 4.0), pos2(cx - 0.5, cy - 5.5), s);
            curve(
                p,
                pos2(cx - 0.5, cy - 5.5),
                pos2(cx + 3.0, cy - 5.0),
                pos2(cx + 5.0, cy - 2.5),
                pos2(cx + 5.5, cy - 0.5),
                s,
            );
        }
        RibIcon::Prefab => {
            // Кристалл: ромб с гранью.
            let top = pos2(cx, cy - 7.0);
            let right = pos2(cx + 6.0, cy);
            let bottom = pos2(cx, cy + 7.0);
            let left = pos2(cx - 6.0, cy);
            closed(p, vec![top, right, bottom, left], s);
            seg(p, left, pos2(cx, cy - 1.5), s);
            seg(p, pos2(cx, cy - 1.5), right, s);
        }
        RibIcon::Canvas => {
            // Канвас: рамка с вложенным заполненным прямоугольником.
            p.rect_stroke(
                Rect::from_min_size(pos2(cx - 7.0, cy - 5.5), egui::vec2(14.0, 11.0)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
            p.rect_filled(
                Rect::from_min_size(pos2(cx - 3.0, cy - 1.5), egui::vec2(6.0, 4.0)),
                1.0,
                color,
            );
        }
        RibIcon::Volume => {
            // Локальный вольюм: окружность с ядром-точкой.
            p.circle_stroke(pos2(cx, cy), 6.5, s);
            p.circle_filled(pos2(cx, cy), 2.0, color);
        }
        RibIcon::Undo => {
            // Стрелка дугой влево-вверх.
            curve(
                p,
                pos2(cx + 6.0, cy + 5.0),
                pos2(cx - 1.0, cy + 6.5),
                pos2(cx - 7.0, cy + 3.0),
                pos2(cx - 6.5, cy - 3.0),
                s,
            );
            filled(
                p,
                vec![
                    pos2(cx - 6.5, cy - 3.0),
                    pos2(cx - 9.0, cy + 0.5),
                    pos2(cx - 4.5, cy + 0.8),
                ],
                color,
            );
        }
        RibIcon::Redo => {
            // Зеркальная стрелка вправо-вверх.
            curve(
                p,
                pos2(cx - 6.0, cy + 5.0),
                pos2(cx + 1.0, cy + 6.5),
                pos2(cx + 7.0, cy + 3.0),
                pos2(cx + 6.5, cy - 3.0),
                s,
            );
            filled(
                p,
                vec![
                    pos2(cx + 6.5, cy - 3.0),
                    pos2(cx + 9.0, cy + 0.5),
                    pos2(cx + 4.5, cy + 0.8),
                ],
                color,
            );
        }
        RibIcon::Copy => {
            // Два прямоугольника: фоновый сдвинут, передний полный.
            p.rect_stroke(
                Rect::from_min_size(pos2(cx - 4.0, cy - 6.5), egui::vec2(8.5, 10.5)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
            seg(p, pos2(cx - 7.0, cy - 3.5), pos2(cx - 7.0, cy + 6.5), s);
            seg(p, pos2(cx - 7.0, cy + 6.5), pos2(cx + 3.0, cy + 6.5), s);
        }
        RibIcon::Paste => {
            // Буфер: планшет с зажимом.
            let body = Rect::from_min_size(pos2(cx - 5.5, cy - 5.0), egui::vec2(11.0, 12.0));
            p.rect_stroke(body, 1.5, s, egui::StrokeKind::Inside);
            p.rect_filled(
                Rect::from_min_size(pos2(cx - 2.5, cy - 6.5), egui::vec2(5.0, 3.0)),
                1.0,
                color,
            );
            seg(p, pos2(cx - 2.5, cy + 1.0), pos2(cx + 2.5, cy + 1.0), s);
        }
        RibIcon::Duplicate => {
            // Прямоугольник + пунктирный сдвинутый контур.
            p.rect_stroke(
                Rect::from_min_size(pos2(cx - 6.5, cy - 3.0), egui::vec2(9.0, 9.0)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
            seg(p, pos2(cx - 2.0, cy - 6.5), pos2(cx + 4.5, cy - 6.5), s);
            seg(p, pos2(cx + 4.5, cy - 6.5), pos2(cx + 4.5, cy - 1.0), s);
            seg(p, pos2(cx + 4.5, cy + 0.5), pos2(cx + 4.5, cy + 6.5), s);
            seg(p, pos2(cx + 4.5, cy + 6.5), pos2(cx - 1.0, cy + 6.5), s);
        }
        RibIcon::Delete => {
            // Урна: крышка и корпус с ребрами.
            seg(p, pos2(cx - 6.0, cy - 4.5), pos2(cx + 6.0, cy - 4.5), s);
            seg(p, pos2(cx - 1.5, cy - 6.5), pos2(cx + 1.5, cy - 6.5), s);
            closed(
                p,
                vec![
                    pos2(cx - 5.0, cy - 2.5),
                    pos2(cx + 5.0, cy - 2.5),
                    pos2(cx + 3.5, cy + 6.5),
                    pos2(cx - 3.5, cy + 6.5),
                ],
                s,
            );
            seg(p, pos2(cx - 1.5, cy - 1.0), pos2(cx - 1.5, cy + 4.5), s);
            seg(p, pos2(cx + 1.5, cy - 1.0), pos2(cx + 1.5, cy + 4.5), s);
        }
        RibIcon::Move => {
            // Четыре стрелки от центра.
            for (dx, dy) in [(0.0f32, -1.0f32), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)] {
                let tip = pos2(cx + dx * 7.0, cy + dy * 7.0);
                let base = pos2(cx + dx * 2.0, cy + dy * 2.0);
                seg(p, base, tip, s);
                let (hx, hy) = (-dy, dx);
                seg(
                    p,
                    tip,
                    pos2(tip.x - dx * 2.5 + hx * 1.8, tip.y - dy * 2.5 + hy * 1.8),
                    s,
                );
                seg(
                    p,
                    tip,
                    pos2(tip.x - dx * 2.5 - hx * 1.8, tip.y - dy * 2.5 - hy * 1.8),
                    s,
                );
            }
        }
        RibIcon::Rotate => {
            // Кольцевая стрелка по часовой.
            curve(
                p,
                pos2(cx - 5.0, cy - 4.0),
                pos2(cx - 1.0, cy - 7.5),
                pos2(cx + 6.0, cy - 5.5),
                pos2(cx + 6.0, cy + 0.5),
                s,
            );
            curve(
                p,
                pos2(cx + 6.0, cy + 0.5),
                pos2(cx + 6.0, cy + 5.5),
                pos2(cx + 1.0, cy + 7.5),
                pos2(cx - 3.5, cy + 6.0),
                s,
            );
            filled(
                p,
                vec![
                    pos2(cx - 3.5, cy + 6.0),
                    pos2(cx - 5.5, cy + 2.8),
                    pos2(cx - 1.2, cy + 3.2),
                ],
                color,
            );
        }
        RibIcon::Scale => {
            // Двухсторонняя стрелка по диагонали + квадрат в углу.
            p.rect_stroke(
                Rect::from_min_size(pos2(cx - 7.5, cy + 2.5), egui::vec2(5.0, 5.0)),
                1.0,
                s,
                egui::StrokeKind::Inside,
            );
            seg(p, pos2(cx - 2.0, cy + 2.0), pos2(cx + 6.5, cy - 6.5), s);
            filled(
                p,
                vec![
                    pos2(cx + 6.5, cy - 6.5),
                    pos2(cx + 2.5, cy - 6.0),
                    pos2(cx + 6.0, cy - 2.5),
                ],
                color,
            );
            filled(
                p,
                vec![
                    pos2(cx - 2.0, cy + 2.0),
                    pos2(cx + 1.5, cy + 3.5),
                    pos2(cx - 0.5, cy + 5.5),
                ],
                color,
            );
        }
        RibIcon::Multi => {
            // Четыре квадрата 2×2 — гизмо на каждом.
            for dx in [-3.5f32, 3.5] {
                for dy in [-3.5f32, 3.5] {
                    p.rect_stroke(
                        Rect::from_center_size(pos2(cx + dx, cy + dy), egui::vec2(4.5, 4.5)),
                        1.0,
                        s,
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        RibIcon::Local => {
            // Локальный триэдр: три оси из угла.
            let o = pos2(cx - 5.5, cy + 5.5);
            seg(p, o, pos2(cx + 6.5, cy + 5.5), s);
            seg(p, o, pos2(cx - 5.5, cy - 6.5), s);
            seg(p, o, pos2(cx + 2.5, cy - 1.5), s);
            filled(
                p,
                vec![
                    pos2(cx + 6.5, cy + 5.5),
                    pos2(cx + 3.0, cy + 4.0),
                    pos2(cx + 3.0, cy + 7.0),
                ],
                color,
            );
            filled(
                p,
                vec![
                    pos2(cx - 5.5, cy - 6.5),
                    pos2(cx - 7.0, cy - 3.0),
                    pos2(cx - 4.0, cy - 3.0),
                ],
                color,
            );
            filled(
                p,
                vec![
                    pos2(cx + 2.5, cy - 1.5),
                    pos2(cx + 0.0, cy - 3.5),
                    pos2(cx + 4.0, cy - 4.0),
                ],
                color,
            );
        }
        RibIcon::Attach => {
            // Две звена цепи внахлёст.
            p.rect_stroke(
                Rect::from_center_size(pos2(cx - 3.0, cy), egui::vec2(7.5, 5.0)),
                2.5,
                s,
                egui::StrokeKind::Inside,
            );
            p.rect_stroke(
                Rect::from_center_size(pos2(cx + 3.0, cy), egui::vec2(7.5, 5.0)),
                2.5,
                s,
                egui::StrokeKind::Inside,
            );
        }
        RibIcon::Detach => {
            // Одно звено + оторванное, поднятое под углом.
            p.rect_stroke(
                Rect::from_center_size(pos2(cx - 3.5, cy + 2.0), egui::vec2(7.5, 5.0)),
                2.5,
                s,
                egui::StrokeKind::Inside,
            );
            let link = Rect::from_center_size(pos2(cx + 4.5, cy - 3.5), egui::vec2(7.0, 4.5));
            p.add(Shape::closed_line(
                vec![
                    link.left_bottom(),
                    link.left_top(),
                    link.right_top(),
                    link.right_bottom(),
                ],
                s,
            ));
        }
        RibIcon::Focus => {
            // Прицел фокуса: круг с четырьмя засечками.
            p.circle_stroke(c, 4.5, s);
            seg(p, pos2(cx, cy - 7.5), pos2(cx, cy - 6.0), s);
            seg(p, pos2(cx, cy + 6.0), pos2(cx, cy + 7.5), s);
            seg(p, pos2(cx - 7.5, cy), pos2(cx - 6.0, cy), s);
            seg(p, pos2(cx + 6.0, cy), pos2(cx + 7.5, cy), s);
        }
        RibIcon::Grid => {
            // Квадрат с двумя линиями в каждую сторону.
            let body = Rect::from_center_size(c, egui::vec2(14.0, 14.0));
            p.rect_stroke(body, 1.5, s, egui::StrokeKind::Inside);
            seg(
                p,
                pos2(cx - 2.3, body.top()),
                pos2(cx - 2.3, body.bottom()),
                s,
            );
            seg(
                p,
                pos2(cx + 2.3, body.top()),
                pos2(cx + 2.3, body.bottom()),
                s,
            );
            seg(
                p,
                pos2(body.left(), cy - 2.3),
                pos2(body.right(), cy - 2.3),
                s,
            );
            seg(
                p,
                pos2(body.left(), cy + 2.3),
                pos2(body.right(), cy + 2.3),
                s,
            );
        }
        RibIcon::Step => {
            // Линейка: корпус и деления.
            let body = Rect::from_min_size(pos2(cx - 7.5, cy - 2.5), egui::vec2(15.0, 5.0));
            p.rect_stroke(body, 1.0, s, egui::StrokeKind::Inside);
            for i in 0..4 {
                let x = body.left() + 2.5 + i as f32 * 3.5;
                let h = if i % 2 == 0 { 3.0 } else { 1.8 };
                seg(p, pos2(x, body.top()), pos2(x, body.top() + h), s);
            }
        }
        RibIcon::Icons => {
            // Флажок: древко и полотнище.
            seg(p, pos2(cx - 4.5, cy - 7.0), pos2(cx - 4.5, cy + 7.0), s);
            filled(
                p,
                vec![
                    pos2(cx - 4.5, cy - 7.0),
                    pos2(cx + 6.0, cy - 4.0),
                    pos2(cx - 4.5, cy - 1.0),
                ],
                color,
            );
        }
        RibIcon::Names => {
            // Ярлык: рамка со срезом и точкой.
            closed(
                p,
                vec![
                    pos2(cx - 6.5, cy - 4.5),
                    pos2(cx + 1.5, cy - 4.5),
                    pos2(cx + 6.5, cy),
                    pos2(cx + 1.5, cy + 4.5),
                    pos2(cx - 6.5, cy + 4.5),
                ],
                s,
            );
            p.circle_filled(pos2(cx + 1.0, cy), 1.4, color);
        }
        RibIcon::Frustum => {
            // Пирамида: основание и четыре ребра к вершине.
            let base = Rect::from_center_size(pos2(cx, cy + 4.5), egui::vec2(11.0, 5.0));
            p.rect_stroke(base, 1.5, s, egui::StrokeKind::Inside);
            let apex = pos2(cx, cy - 7.0);
            for corner in [
                base.left_top(),
                base.right_top(),
                base.left_bottom(),
                base.right_bottom(),
            ] {
                seg(p, apex, corner, s);
            }
        }
        RibIcon::Bones => {
            // Цепочка из двух звеньев по диагонали, суставы — точки.
            let a = pos2(cx - 6.0, cy + 5.0);
            let b = pos2(cx, cy);
            let c2 = pos2(cx + 6.0, cy - 5.0);
            seg(p, a, b, s);
            seg(p, b, c2, s);
            for q in [a, b, c2] {
                p.circle_filled(q, 1.8, color);
            }
        }
        RibIcon::Colliders => {
            // Проволочный куб: передний и задний квадраты + рёбра между.
            let f = Rect::from_center_size(pos2(cx - 1.5, cy + 1.5), egui::vec2(8.0, 8.0));
            let b = Rect::from_center_size(pos2(cx + 1.5, cy - 1.5), egui::vec2(8.0, 8.0));
            p.rect_stroke(f, 1.0, s, egui::StrokeKind::Inside);
            p.rect_stroke(b, 1.0, s, egui::StrokeKind::Inside);
            for c in [
                f.left_top(),
                f.right_top(),
                f.right_bottom(),
                f.left_bottom(),
            ] {
                seg(p, c, c + egui::vec2(3.0, -3.0), s);
            }
        }
        RibIcon::Probes => {
            // Сетка 3×3 точек (пробы объёма): крестики-точки без заливки.
            for dx in [-3.0, 0.0, 3.0] {
                for dy in [-3.0, 0.0, 3.0] {
                    let c = pos2(cx + dx, cy + dy);
                    if dx == 0.0 && dy == 0.0 {
                        seg(p, c + egui::vec2(-1.6, -1.6), c + egui::vec2(1.6, 1.6), s);
                        seg(p, c + egui::vec2(-1.6, 1.6), c + egui::vec2(1.6, -1.6), s);
                    } else {
                        seg(p, c + egui::vec2(-1.4, 0.0), c + egui::vec2(1.4, 0.0), s);
                        seg(p, c + egui::vec2(0.0, -1.4), c + egui::vec2(0.0, 1.4), s);
                    }
                }
            }
        }
        RibIcon::Navmesh => {
            // Соты: два ряда треугольников (та же грамматика, что у
            // иконки тайла .genav в браузере).
            for (dx, dy, up) in [
                (-3.0, 2.0, true),
                (3.0, 2.0, false),
                (-3.0, -3.0, false),
                (3.0, -3.0, true),
            ] {
                let cc = pos2(cx + dx, cy + dy);
                let (a, b, d) = if up {
                    (
                        cc + egui::vec2(0.0, -2.4),
                        cc + egui::vec2(-2.2, 1.8),
                        cc + egui::vec2(2.2, 1.8),
                    )
                } else {
                    (
                        cc + egui::vec2(0.0, 2.4),
                        cc + egui::vec2(-2.2, -1.8),
                        cc + egui::vec2(2.2, -1.8),
                    )
                };
                seg(p, a, b, s);
                seg(p, b, d, s);
                seg(p, d, a, s);
            }
        }
        RibIcon::AiDebug => {
            // Путь из двух сегментов и кольцо цели в конце.
            let a = pos2(cx - 7.0, cy + 5.0);
            let b = pos2(cx - 1.0, cy - 3.0);
            let target = pos2(cx + 6.0, cy + 1.0);
            seg(p, a, b, s);
            seg(p, b, target, s);
            p.circle_filled(a, 2.0, color);
            p.circle_filled(b, 1.7, color);
            p.circle_stroke(target, 3.5, s);
            p.circle_filled(target, 1.0, color);
        }
        RibIcon::Bookmark => {
            // Закладка-ленточка с вырезом.
            closed(
                p,
                vec![
                    pos2(cx - 4.5, cy - 7.0),
                    pos2(cx + 4.5, cy - 7.0),
                    pos2(cx + 4.5, cy + 7.0),
                    pos2(cx, cy + 3.0),
                    pos2(cx - 4.5, cy + 7.0),
                ],
                s,
            );
        }
        RibIcon::CamReset => {
            // Дом: крыша и корпус.
            closed(
                p,
                vec![
                    pos2(cx - 6.5, cy - 0.5),
                    pos2(cx, cy - 7.0),
                    pos2(cx + 6.5, cy - 0.5),
                ],
                s,
            );
            p.rect_stroke(
                Rect::from_min_max(pos2(cx - 4.0, cy - 0.5), pos2(cx + 4.0, cy + 6.5)),
                1.0,
                s,
                egui::StrokeKind::Inside,
            );
        }
        RibIcon::ChevronLeft => {
            closed(
                p,
                vec![
                    pos2(cx + 2.5, cy - 5.5),
                    pos2(cx - 4.5, cy),
                    pos2(cx + 2.5, cy + 5.5),
                ],
                s,
            );
        }
        RibIcon::ChevronRight => {
            closed(
                p,
                vec![
                    pos2(cx - 2.5, cy - 5.5),
                    pos2(cx + 4.5, cy),
                    pos2(cx - 2.5, cy + 5.5),
                ],
                s,
            );
        }
        RibIcon::Play => {
            filled(
                p,
                vec![
                    pos2(cx - 4.0, cy - 6.5),
                    pos2(cx - 4.0, cy + 6.5),
                    pos2(cx + 6.5, cy),
                ],
                color,
            );
        }
        RibIcon::Pause => {
            p.rect_filled(
                Rect::from_min_size(pos2(cx - 5.0, cy - 6.5), egui::vec2(3.5, 13.0)),
                1.0,
                color,
            );
            p.rect_filled(
                Rect::from_min_size(pos2(cx + 1.5, cy - 6.5), egui::vec2(3.5, 13.0)),
                1.0,
                color,
            );
        }
        RibIcon::Stop => {
            p.rect_filled(
                Rect::from_center_size(c, egui::vec2(10.0, 10.0)),
                2.0,
                color,
            );
        }
        RibIcon::Crosshair => {
            // Прицел: круг, точка, засечки.
            p.circle_stroke(c, 5.5, s);
            p.circle_filled(c, 1.3, color);
            seg(p, pos2(cx, cy - 8.0), pos2(cx, cy - 6.5), s);
            seg(p, pos2(cx, cy + 6.5), pos2(cx, cy + 8.0), s);
            seg(p, pos2(cx - 8.0, cy), pos2(cx - 6.5, cy), s);
            seg(p, pos2(cx + 6.5, cy), pos2(cx + 8.0, cy), s);
        }
        RibIcon::Shadow => {
            // Отбрасывающий квадрат и смещённая тень.
            p.rect_stroke(
                Rect::from_min_size(pos2(cx - 7.0, cy - 6.5), egui::vec2(8.5, 8.5)),
                1.5,
                s,
                egui::StrokeKind::Inside,
            );
            let sh = Rect::from_min_size(pos2(cx - 1.5, cy + 0.5), egui::vec2(8.5, 8.5));
            p.add(Shape::closed_line(
                vec![
                    sh.left_top(),
                    sh.right_top(),
                    sh.right_bottom(),
                    sh.left_bottom(),
                ],
                s,
            ));
        }
        RibIcon::Taa => {
            // Два призрачных круга в движении.
            p.circle_stroke(pos2(cx - 2.5, cy), 5.5, s);
            p.circle_stroke(pos2(cx + 2.5, cy), 5.5, s);
            seg(p, pos2(cx + 7.5, cy - 3.5), pos2(cx + 9.0, cy - 3.5), s);
            seg(p, pos2(cx + 7.5, cy + 3.5), pos2(cx + 9.0, cy + 3.5), s);
        }
        RibIcon::Cascades => {
            // Лесенка из трёх ступеней.
            p.rect_filled(
                Rect::from_min_size(pos2(cx - 7.5, cy + 2.0), egui::vec2(4.5, 4.5)),
                1.0,
                color,
            );
            p.rect_filled(
                Rect::from_min_size(pos2(cx - 2.0, cy - 1.5), egui::vec2(4.5, 8.0)),
                1.0,
                color,
            );
            p.rect_filled(
                Rect::from_min_size(pos2(cx + 3.5, cy - 5.0), egui::vec2(4.5, 11.5)),
                1.0,
                color,
            );
        }
        RibIcon::Glass => {
            // Огранка: ромб с вертикальной гранью.
            let top = pos2(cx, cy - 7.5);
            let right = pos2(cx + 7.0, cy);
            let bottom = pos2(cx, cy + 7.5);
            let left = pos2(cx - 7.0, cy);
            closed(p, vec![top, right, bottom, left], s);
            seg(p, top, c, s);
            seg(p, c, right, s);
        }
        RibIcon::Ssr => {
            // Луч и отражение: сплошная и пунктирная диагонали.
            seg(p, pos2(cx - 6.5, cy + 6.5), pos2(cx + 1.0, cy - 1.0), s);
            seg(p, pos2(cx + 2.5, cy - 2.5), pos2(cx + 4.0, cy - 4.0), s);
            seg(p, pos2(cx + 5.5, cy - 5.5), pos2(cx + 7.0, cy - 7.0), s);
            seg(p, pos2(cx - 6.5, cy + 6.5), pos2(cx - 2.5, cy + 6.5), s);
            seg(p, pos2(cx - 6.5, cy + 6.5), pos2(cx - 6.5, cy + 2.5), s);
        }
        RibIcon::Fog => {
            // Три полосы тумана разной длины.
            seg(p, pos2(cx - 7.0, cy - 3.5), pos2(cx + 7.0, cy - 3.5), s);
            seg(p, pos2(cx - 5.0, cy), pos2(cx + 5.0, cy), s);
            seg(p, pos2(cx - 6.0, cy + 3.5), pos2(cx + 6.0, cy + 3.5), s);
        }
        RibIcon::Cas => {
            // «A+» текстом (как подпись, но крупнее).
            let galley = p.layout_no_wrap("A+".to_owned(), egui::FontId::proportional(13.0), color);
            let size = galley.size();
            p.galley(pos2(cx - size.x * 0.5, cy - size.y * 0.5), galley, color);
        }
        RibIcon::Stat => {
            // Мини-график: ось-уголок и три столбика (оверлей «Стата»).
            seg(p, pos2(cx - 7.0, cy + 6.0), pos2(cx - 7.0, cy - 6.0), s);
            seg(p, pos2(cx - 7.0, cy + 6.0), pos2(cx + 7.0, cy + 6.0), s);
            for (i, h) in [4.0f32, 7.0, 10.0].iter().enumerate() {
                let x = cx - 4.5 + i as f32 * 4.5;
                seg(p, pos2(x, cy + 6.0), pos2(x, cy + 6.0 - h), s);
            }
        }
    }
}
