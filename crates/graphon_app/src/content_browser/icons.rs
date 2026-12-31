//! paint_*-иконки браузера (папка, меши, текстуры, графы, куб) (этап R7: механический вынос без изменения логики).
use super::*;

pub(crate) fn paint_triangle(p: &egui::Painter, rect: Rect, open: bool) {
    let c = rect.center();
    let pts: Vec<egui::Pos2> = if open {
        vec![
            egui::pos2(c.x - 4.0, c.y - 2.5),
            egui::pos2(c.x + 4.0, c.y - 2.5),
            egui::pos2(c.x, c.y + 3.5),
        ]
    } else {
        vec![
            egui::pos2(c.x - 2.5, c.y - 4.0),
            egui::pos2(c.x + 3.5, c.y),
            egui::pos2(c.x - 2.5, c.y + 4.0),
        ]
    };
    p.add(egui::Shape::convex_polygon(pts, GHOST, Stroke::NONE));
}

/// Маленькая папка для строки дерева (рисуется в позиции курсора, курсор
/// двигает вызывающий через add_space).
pub(crate) fn paint_folder_icon(ui: &mut egui::Ui) {
    let rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 13.0));
    let p = ui.painter();
    let tab = Rect::from_min_max(
        egui::pos2(rect.left(), rect.top()),
        egui::pos2(rect.left() + 6.0, rect.top() + 4.0),
    );
    let body = Rect::from_min_max(
        egui::pos2(rect.left(), rect.top() + 3.0),
        egui::pos2(rect.right(), rect.bottom()),
    );
    p.rect_filled(tab, 1.0, FOLDER_COLOR);
    p.rect_filled(body, 1.0, FOLDER_COLOR);
}

/// Большая папка — тайл сетки.
pub(crate) fn paint_folder_big(p: &egui::Painter, rect: Rect) {
    let body = Rect::from_min_max(
        egui::pos2(rect.left() + 12.0, rect.top() + 28.0),
        egui::pos2(rect.right() - 12.0, rect.bottom() - 24.0),
    );
    let tab = Rect::from_min_max(
        egui::pos2(body.left(), body.top() - 7.0),
        egui::pos2(body.left() + 26.0, body.top()),
    );
    p.rect_filled(tab, 2.0, FOLDER_COLOR);
    p.rect_filled(body, 2.0, FOLDER_COLOR);
}

/// Документ сцены — тайл сетки.
pub(crate) fn paint_scene_big(p: &egui::Painter, rect: Rect) {
    let sheet = Rect::from_min_max(
        egui::pos2(rect.left() + 24.0, rect.top() + 14.0),
        egui::pos2(rect.right() - 24.0, rect.bottom() - 18.0),
    );
    p.rect_filled(sheet, 2.0, Color32::from_rgb(0xe8, 0xe8, 0xe4));
    for i in 0..4 {
        let y = sheet.top() + 10.0 + i as f32 * 9.0;
        let line = Rect::from_min_max(
            egui::pos2(sheet.left() + 6.0, y),
            egui::pos2(sheet.right() - 6.0 - (i % 2) as f32 * 10.0, y + 2.5),
        );
        p.rect_filled(line, 1.0, SCENE_COLOR);
    }
}

/// Заглушка меша (до появления 3D-превью, этап 9c).
pub(crate) fn paint_mesh_placeholder(p: &egui::Painter, rect: Rect) {
    p.rect_stroke(
        rect.shrink(16.0),
        3.0,
        Stroke::new(1.5, GHOST),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "Меш",
        FontId::proportional(12.0),
        GHOST,
    );
}

/// Заглушка текстуры (миниатюра не декодировалась).
pub(crate) fn paint_tex_placeholder(p: &egui::Painter, rect: Rect) {
    p.rect_stroke(
        rect.shrink(16.0),
        3.0,
        Stroke::new(1.5, GHOST),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "PNG",
        FontId::proportional(12.0),
        GHOST,
    );
}

/// Мелкий глиф типа ассета для компактных режимов (мелкие значки, список,
/// плитка, таблица): простые формы 16×16, читаются и в 34×34 плитки.
pub(crate) fn paint_kind_small(p: &egui::Painter, rect: Rect, kind: AssetKind) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let k = s / 16.0; // масштаб глифа (16-пиксельный базис)
    let stroke = Stroke::new(1.2 * k.max(0.8), GHOST);
    match kind {
        AssetKind::Folder => {
            let body = Rect::from_min_max(
                egui::pos2(rect.left(), c.y - 4.0 * k),
                egui::pos2(rect.right(), rect.bottom()),
            );
            let tab = Rect::from_min_max(
                egui::pos2(rect.left(), c.y - 7.0 * k),
                egui::pos2(rect.left() + 7.0 * k, c.y - 4.0 * k),
            );
            p.rect_filled(tab, 1.0, FOLDER_COLOR);
            p.rect_filled(body, 1.0, FOLDER_COLOR);
        }
        AssetKind::Mesh => {
            // Куб в изометрии, как paint_cube_icon дерева.
            let (l, t, r, b) = (
                rect.left(),
                rect.top() + 2.0 * k,
                rect.right(),
                rect.bottom() - 1.0 * k,
            );
            let mx = c.x;
            let top = egui::pos2(mx, t);
            let lft = egui::pos2(l, t + 4.0 * k);
            let rgt = egui::pos2(r, t + 4.0 * k);
            let mid = egui::pos2(mx, t + 8.0 * k);
            let bl = egui::pos2(l, b);
            let br = egui::pos2(r, b);
            let bot = egui::pos2(mx, b - 3.0 * k);
            let face = |pts: Vec<egui::Pos2>, color: Color32| {
                p.add(egui::Shape::convex_polygon(pts, color, stroke));
            };
            face(vec![top, rgt, mid], FOLDER_COLOR);
            face(vec![top, lft, mid], FOLDER_COLOR.gamma_multiply(0.7));
            face(vec![mid, rgt, br], FOLDER_COLOR.gamma_multiply(0.55));
            face(vec![mid, bl, br], FOLDER_COLOR.gamma_multiply(0.4));
            face(vec![mid, lft, bot], FOLDER_COLOR.gamma_multiply(0.3));
            face(vec![mid, bot, br], FOLDER_COLOR.gamma_multiply(0.2));
        }
        AssetKind::Texture => {
            // Рамка с «горами и солнцем».
            p.rect_stroke(rect, 1.0, stroke, StrokeKind::Inside);
            p.circle_filled(
                egui::pos2(c.x - 3.0 * k, c.y - 3.0 * k),
                2.0 * k,
                SCENE_COLOR,
            );
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(rect.left() + 2.0 * k, rect.bottom() - 2.0 * k),
                    egui::pos2(c.x, c.y + 1.0 * k),
                    egui::pos2(c.x + 3.0 * k, rect.bottom() - 2.0 * k),
                ],
                GHOST,
                Stroke::NONE,
            ));
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x + 1.0 * k, rect.bottom() - 2.0 * k),
                    egui::pos2(c.x + 5.0 * k, c.y - 2.0 * k),
                    egui::pos2(rect.right() - 2.0 * k, rect.bottom() - 2.0 * k),
                ],
                GHOST.gamma_multiply(0.7),
                Stroke::NONE,
            ));
        }
        AssetKind::Scene | AssetKind::Prefab => {
            // Лист с строками.
            let sheet = Rect::from_min_max(
                egui::pos2(c.x - 5.0 * k, rect.top() + 1.0 * k),
                egui::pos2(c.x + 5.0 * k, rect.bottom() - 1.0 * k),
            );
            p.rect_filled(sheet, 1.0, Color32::from_rgb(0xe8, 0xe8, 0xe4));
            for i in 0..3 {
                let y = sheet.top() + 3.0 * k + i as f32 * 3.0 * k;
                p.line_segment(
                    [
                        egui::pos2(sheet.left() + 1.5 * k, y),
                        egui::pos2(sheet.right() - 1.5 * k, y),
                    ],
                    Stroke::new(k.max(0.7), Color32::from_rgb(0x55, 0x58, 0x60)),
                );
            }
            if kind == AssetKind::Prefab {
                p.rect_stroke(
                    sheet,
                    1.0,
                    Stroke::new(1.0, SCENE_COLOR),
                    StrokeKind::Outside,
                );
            }
        }
        AssetKind::Sound | AssetKind::Skeleton => {
            let note = Color32::from_rgb(0xc8, 0x9b, 0x3c);
            p.circle_filled(egui::pos2(c.x - 2.0 * k, c.y + 4.0 * k), 2.5 * k, note);
            p.line_segment(
                [
                    egui::pos2(c.x + 0.5 * k, c.y + 3.0 * k),
                    egui::pos2(c.x + 0.5 * k, c.y - 5.0 * k),
                ],
                Stroke::new(1.4 * k.max(0.8), note),
            );
            p.line_segment(
                [
                    egui::pos2(c.x + 0.5 * k, c.y - 5.0 * k),
                    egui::pos2(c.x + 5.0 * k, c.y - 2.5 * k),
                ],
                Stroke::new(1.4 * k.max(0.8), note),
            );
        }
        AssetKind::AnimationClip => {
            let tint = Color32::from_rgb(0x7f, 0xae, 0xd7);
            p.line_segment(
                [
                    egui::pos2(c.x - 6.0 * k, c.y + 3.0 * k),
                    egui::pos2(c.x + 6.0 * k, c.y - 3.0 * k),
                ],
                Stroke::new(1.4 * k.max(0.8), tint),
            );
            for (f, dy) in [(0.15, 2.5), (0.5, 0.0), (0.85, -2.5)] {
                let x = c.x + (f - 0.5) * 12.0 * k;
                let y = c.y + dy * k;
                let r = 2.2 * k;
                p.add(egui::Shape::convex_polygon(
                    vec![
                        egui::pos2(x, y - r),
                        egui::pos2(x + r, y),
                        egui::pos2(x, y + r),
                        egui::pos2(x - r, y),
                    ],
                    tint,
                    Stroke::NONE,
                ));
            }
        }
        AssetKind::ShaderGraph
        | AssetKind::Material
        | AssetKind::DecalMaterial
        | AssetKind::ShaderCode
        | AssetKind::ShaderFunction => {
            // Три ноды и провода — миниатюра paint_graph_big.
            let node = |pos: egui::Pos2, color: Color32| {
                p.rect_filled(
                    Rect::from_center_size(pos, vec2(5.0 * k, 3.5 * k)),
                    0.8,
                    color,
                );
            };
            let a = c + vec2(-4.0 * k, -3.5 * k);
            let b = c + vec2(-4.0 * k, 4.0 * k);
            let out = c + vec2(4.5 * k, 0.0);
            let wire = Stroke::new(1.0 * k.max(0.7), Color32::from_rgb(0x9a, 0x7a, 0xd0));
            p.line_segment([a, out], wire);
            p.line_segment([b, out], wire);
            node(a, Color32::from_rgb(0x7a, 0xb8, 0x6a));
            node(b, Color32::from_rgb(0x6a, 0x9a, 0xd0));
            node(out, Color32::from_rgb(0xd0, 0x9a, 0x6a));
        }
        AssetKind::BehaviorGraph => {
            let ev = c + vec2(-4.5 * k, 0.0);
            let act = c + vec2(4.5 * k, 0.0);
            p.rect_filled(
                Rect::from_center_size(ev, vec2(4.5 * k, 4.5 * k)),
                0.8,
                Color32::from_rgb(0xc0, 0x50, 0x48),
            );
            p.rect_filled(
                Rect::from_center_size(act, vec2(4.5 * k, 4.5 * k)),
                0.8,
                Color32::from_rgb(0x6a, 0x9a, 0xd0),
            );
            let exec = Stroke::new(1.2 * k.max(0.8), crate::theme::PIN_EXEC);
            p.line_segment([ev, act], exec);
        }
        AssetKind::UiDocument => {
            // Окно интерфейса: рамка + заголовок + квадрат контента.
            let frame = Stroke::new(1.2 * k.max(0.7), Color32::from_rgb(0x8a, 0x9a, 0xb0));
            let win = Rect::from_center_size(c, vec2(10.0 * k, 8.0 * k));
            p.rect_stroke(win, 0.8, frame, StrokeKind::Inside);
            p.line_segment(
                [
                    win.left_top() + vec2(0.0, 2.2 * k),
                    win.right_top() + vec2(0.0, 2.2 * k),
                ],
                frame,
            );
            p.rect_filled(
                Rect::from_center_size(c + vec2(0.0, 1.4 * k), vec2(5.0 * k, 3.2 * k)),
                0.6,
                Color32::from_rgb(0x5a, 0x8a, 0x6a),
            );
        }
        AssetKind::Curve => {
            // Мини-ломаная с точками-ключами (та же грамматика, что у
            // превью пикеров частиц).
            let accent = crate::theme::ACCENT;
            let pts = [
                c + vec2(-6.0 * k, 3.5 * k),
                c + vec2(-1.5 * k, -3.5 * k),
                c + vec2(2.0 * k, 1.5 * k),
                c + vec2(6.0 * k, -2.5 * k),
            ];
            for w in pts.windows(2) {
                p.line_segment([w[0], w[1]], Stroke::new(1.2 * k.max(0.8), accent));
            }
            for pt in pts {
                p.circle_filled(pt, 1.4 * k.max(1.0), accent);
            }
        }
        AssetKind::NavMesh => paint_navmesh_big(p, rect),
        AssetKind::NlaComposition => paint_nla_big(p, rect),
        AssetKind::AnimMachine => paint_machine_big(p, rect),
        AssetKind::Sequence => paint_sequence_big(p, rect),
        AssetKind::DeformableAsset
        | AssetKind::DeformableMaterial
        | AssetKind::SdfCollider
        | AssetKind::GameplaySchema | AssetKind::GameplayProfile | AssetKind::ColorLut => paint_scene_big(p, rect),
        AssetKind::InputMap => {
            // Клавиатура: контур + три «клавиши» (та же грамматика, что у
            // пиктограммы окна в рельсе).
            let accent = crate::theme::ACCENT;
            let body = Rect::from_center_size(c, vec2(14.0 * k, 10.0 * k));
            p.rect_stroke(
                body,
                1.5 * k,
                Stroke::new(1.1 * k.max(0.8), accent),
                StrokeKind::Middle,
            );
            for i in 0..3 {
                let key = Rect::from_center_size(
                    c + vec2((-4.0 + i as f32 * 4.0) * k, 0.0),
                    vec2(2.6 * k, 3.4 * k),
                );
                p.rect_filled(key, 0.8 * k, accent);
            }
        }
    }
}

/// Иконка звука: нота с волной-хвостом (этап 11d).
/// Иконка шейдер-графа: три ноды и провода (SG5).
pub(crate) fn paint_graph_big(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let node = |pos: Pos2, color: Color32| {
        p.rect_filled(
            Rect::from_center_size(pos, vec2(26.0, 16.0)),
            3.0,
            color.gamma_multiply(0.9),
        );
        p.rect_stroke(
            Rect::from_center_size(pos, vec2(26.0, 16.0)),
            3.0,
            Stroke::new(1.2, color),
            StrokeKind::Middle,
        );
    };
    let a = c + vec2(-26.0, -18.0);
    let b = c + vec2(-26.0, 20.0);
    let out = c + vec2(28.0, 0.0);
    let wire = Stroke::new(1.5, Color32::from_rgb(0x9a, 0x7a, 0xd0));
    p.line_segment([a + vec2(13.0, 0.0), out - vec2(13.0, 0.0)], wire);
    p.line_segment([b + vec2(13.0, 0.0), out - vec2(13.0, 0.0)], wire);
    node(a, Color32::from_rgb(0x7a, 0xb8, 0x6a));
    node(b, Color32::from_rgb(0x6a, 0x9a, 0xd0));
    node(out, Color32::from_rgb(0xd0, 0x9a, 0x6a));
}

/// Иконка .geb: событие → exec-стрелка → действие (красная линия потока).
pub(crate) fn paint_curve_big(p: &egui::Painter, rect: Rect) {
    let r = rect.shrink(rect.width().min(rect.height()) * 0.18);
    let accent = crate::theme::ACCENT;
    // Сетка-рамка (как фон редактора кривой) + ломаная с ключами.
    p.rect_stroke(r, 2.0, Stroke::new(1.0, GHOST), StrokeKind::Inside);
    p.line_segment(
        [
            egui::pos2(r.left(), r.center().y),
            egui::pos2(r.right(), r.center().y),
        ],
        Stroke::new(0.5, Color32::from_gray(60)),
    );
    let pts = [
        egui::pos2(r.left() + r.width() * 0.08, r.bottom() - r.height() * 0.15),
        egui::pos2(r.left() + r.width() * 0.38, r.top() + r.height() * 0.12),
        egui::pos2(r.left() + r.width() * 0.62, r.bottom() - r.height() * 0.42),
        egui::pos2(r.left() + r.width() * 0.92, r.top() + r.height() * 0.35),
    ];
    p.add(egui::Shape::line(pts.to_vec(), Stroke::new(1.8, accent)));
    for pt in pts {
        p.circle_filled(pt, 3.0, accent);
        p.circle_stroke(pt, 3.0, Stroke::new(1.0, Color32::BLACK));
    }
}

/// Большая иконка .genla в тайле браузера: три «стрипа» — цвета режимов
/// наложения из макета таймлайна: add — зелёный, sub — оранжевый,
/// rep — синий.
pub(crate) fn paint_nla_big(p: &egui::Painter, rect: Rect) {
    use egui::vec2;
    let c = rect.center();
    let k = (rect.width().min(rect.height()) / 18.0).clamp(0.6, 1.6);
    let strips = [
        Color32::from_rgb(0x43, 0xc1, 0x78),
        Color32::from_rgb(0xf5, 0xa6, 0x23),
        Color32::from_rgb(0x6e, 0xa3, 0xff),
    ];
    for (i, col) in strips.iter().enumerate() {
        let dy = (i as f32 - 1.0) * 4.2 * k;
        let r = Rect::from_center_size(c + vec2(0.0, dy), vec2(12.0 * k, 2.6 * k));
        p.rect_filled(r, 0.8 * k, *col);
    }
}

/// Большая иконка .geam в тайле браузера: две «записи»-полосы и дуга
/// кроссфейда между ними (кривые смешивания — суть машины).
pub(crate) fn paint_machine_big(p: &egui::Painter, rect: Rect) {
    use egui::vec2;
    let c = rect.center();
    let k = (rect.width().min(rect.height()) / 18.0).clamp(0.6, 1.6);
    let accent = crate::theme::ACCENT;
    let dim = Color32::from_rgb(0x6a, 0x9a, 0xd0);
    for (i, col) in [dim, accent].iter().enumerate() {
        let dy = (i as f32 - 0.5) * 4.6 * k;
        let r = Rect::from_center_size(c + vec2(0.0, dy), vec2(12.0 * k, 2.4 * k));
        p.rect_filled(r, 0.8 * k, *col);
    }
    // Дуга перехода: вес одной записи гаснет, другая растёт.
    let stroke = egui::Stroke::new(1.1 * k.max(0.8), Color32::from_rgb(0xf5, 0xa6, 0x23));
    let pts = [
        c + vec2(-6.0 * k, 2.3 * k),
        c + vec2(-2.0 * k, 2.3 * k),
        c + vec2(2.0 * k, -2.3 * k),
        c + vec2(6.0 * k, -2.3 * k),
    ];
    for w in pts.windows(2) {
        p.line_segment([w[0], w[1]], stroke);
    }
}

/// Большая иконка .geseq в тайле браузера: линейка дорожек и ключи.
pub(crate) fn paint_sequence_big(p: &egui::Painter, rect: Rect) {
    use egui::vec2;
    let r = rect.shrink(rect.width().min(rect.height()) * 0.16);
    let accent = crate::theme::ACCENT;
    // Три дорожки.
    for i in 0..3 {
        let y = r.top() + r.height() * (0.2 + i as f32 * 0.28);
        p.line_segment(
            [egui::pos2(r.left(), y), egui::pos2(r.right(), y)],
            egui::Stroke::new(1.0, Color32::from_gray(70)),
        );
    }
    // Ключи-ромбы на дорожках.
    let keys = [
        (0.15, 0.2),
        (0.45, 0.2),
        (0.3, 0.48),
        (0.72, 0.48),
        (0.55, 0.76),
    ];
    for (fx, fy) in keys {
        let c = egui::pos2(r.left() + r.width() * fx, r.top() + r.height() * fy);
        p.add(egui::Shape::convex_polygon(
            vec![
                c + vec2(-3.0, 0.0),
                c + vec2(0.0, -3.0),
                c + vec2(3.0, 0.0),
                c + vec2(0.0, 3.0),
            ],
            accent,
            egui::Stroke::NONE,
        ));
    }
    // Playhead.
    let px = r.left() + r.width() * 0.6;
    p.line_segment(
        [egui::pos2(px, r.top()), egui::pos2(px, r.bottom())],
        egui::Stroke::new(1.4, Color32::from_rgb(0xf5, 0xa6, 0x23)),
    );
}

/// Большая иконка .genav в тайле браузера: соты из треугольников
/// (та же грамматика, что у пиктограммы окна в рельсе).
pub(crate) fn paint_navmesh_big(p: &egui::Painter, rect: Rect) {
    use egui::{vec2, Stroke};
    let c = rect.center();
    let k = (rect.width().min(rect.height()) / 18.0).clamp(0.6, 1.6);
    let accent = crate::theme::ACCENT;
    let stroke = Stroke::new(1.1 * k.max(0.8), accent);
    for row in 0..2 {
        for col in 0..3 {
            // Pos2 + Vec2 = Pos2 — сдвиг от центра.
            let cc = c + vec2((col as f32 - 1.0) * 5.2 * k, (row as f32 - 0.5) * 5.6 * k);
            let up = (row + col) % 2 == 0;
            let (a, b, d) = if up {
                (
                    cc + vec2(0.0, -2.6 * k),
                    cc + vec2(-2.6 * k, 2.0 * k),
                    cc + vec2(2.6 * k, 2.0 * k),
                )
            } else {
                (
                    cc + vec2(0.0, 2.6 * k),
                    cc + vec2(-2.6 * k, -2.0 * k),
                    cc + vec2(2.6 * k, -2.0 * k),
                )
            };
            p.line_segment([a, b], stroke);
            p.line_segment([b, d], stroke);
            p.line_segment([d, a], stroke);
        }
    }
}

/// Иконка .geim (большая, для тайла): клавиатура с рядом «клавиш».
pub(crate) fn paint_input_map_big(p: &egui::Painter, rect: Rect) {
    let r = rect.shrink(rect.width().min(rect.height()) * 0.18);
    let accent = crate::theme::ACCENT;
    p.rect_stroke(r, 3.0, Stroke::new(1.5, accent), StrokeKind::Middle);
    for i in 0..3 {
        let key = Rect::from_center_size(
            egui::pos2(
                r.left() + r.width() * (0.22 + i as f32 * 0.28),
                r.center().y,
            ),
            egui::vec2(r.width() * 0.18, r.height() * 0.28),
        );
        p.rect_filled(key, 2.0, accent);
    }
}

/// Иконка .geb: событие → exec-стрелка → действие (красная линия потока).
pub(crate) fn paint_behavior_big(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let node = |pos: Pos2, color: Color32| {
        p.rect_filled(
            Rect::from_center_size(pos, vec2(26.0, 16.0)),
            3.0,
            color.gamma_multiply(0.9),
        );
        p.rect_stroke(
            Rect::from_center_size(pos, vec2(26.0, 16.0)),
            3.0,
            Stroke::new(1.2, color),
            StrokeKind::Middle,
        );
    };
    let ev = c + vec2(-26.0, 0.0);
    let act = c + vec2(28.0, 0.0);
    let exec = Stroke::new(2.0, crate::theme::PIN_EXEC);
    let a = ev + vec2(13.0, 0.0);
    let b = act - vec2(15.0, 0.0);
    p.line_segment([a, b], exec);
    // Наконечник exec-стрелки.
    p.line_segment([b, b + vec2(-6.0, -4.0)], exec);
    p.line_segment([b, b + vec2(-6.0, 4.0)], exec);
    node(ev, Color32::from_rgb(0xc0, 0x50, 0x48));
    node(act, Color32::from_rgb(0x6a, 0x9a, 0xd0));
}

/// Иконка .gui (большая, для тайла): окно с заголовком и панелью-кнопкой.
pub(crate) fn paint_ui_big(p: &egui::Painter, rect: Rect) {
    let win = rect.shrink(rect.width().min(rect.height()) * 0.16);
    let accent = crate::theme::ACCENT;
    let stroke = Stroke::new(1.5, Color32::from_rgb(0x8a, 0x9a, 0xb0));
    p.rect_stroke(win, 4.0, stroke, StrokeKind::Middle);
    let title_h = win.height() * 0.22;
    p.line_segment(
        [
            win.left_top() + vec2(0.0, title_h),
            win.right_top() + vec2(0.0, title_h),
        ],
        stroke,
    );
    let btn = Rect::from_center_size(
        win.center() + vec2(0.0, title_h * 0.5),
        vec2(win.width() * 0.44, win.height() * 0.26),
    );
    p.rect_filled(btn, 3.0, accent.gamma_multiply(0.85));
    let dot = Rect::from_center_size(
        win.left_top() + vec2(win.width() * 0.14, title_h * 0.5),
        egui::vec2(title_h * 0.34, title_h * 0.34),
    );
    p.rect_filled(dot, 2.0, Color32::from_rgb(0x6a, 0x9a, 0xd0));
}

pub(crate) fn paint_sound_big(p: &egui::Painter, rect: Rect) {
    let note = Color32::from_rgb(0xc8, 0x9b, 0x3c);
    let c = rect.center();
    // Головка ноты (эллипс) + штиль.
    p.circle_filled(egui::pos2(c.x - 8.0, c.y + 12.0), 7.0, note);
    p.line_segment(
        [
            egui::pos2(c.x - 1.5, c.y + 10.0),
            egui::pos2(c.x - 1.5, c.y - 16.0),
        ],
        Stroke::new(3.0, note),
    );
    // Флаг штиля.
    p.line_segment(
        [
            egui::pos2(c.x - 1.5, c.y - 16.0),
            egui::pos2(c.x + 10.0, c.y - 8.0),
        ],
        Stroke::new(3.0, note),
    );
    // Волна справа — «звучит».
    let mut prev = egui::pos2(c.x + 12.0, c.y);
    for i in 1..=12 {
        let x = c.x + 12.0 + i as f32 * 2.5;
        let y = c.y + (i % 2 * 2 - 1) as f32 * (10.0 - i as f32 * 0.6);
        let next = egui::pos2(x, y);
        p.line_segment([prev, next], Stroke::new(1.5, GHOST));
        prev = next;
    }
}

/// Иконка клипов анимации: дорожка времени с ключами-ромбами.
pub(crate) fn paint_clip_big(p: &egui::Painter, rect: Rect) {
    let tint = Color32::from_rgb(0x7f, 0xae, 0xd7);
    let c = rect.center();
    let (left, right) = (c.x - 22.0, c.x + 22.0);
    let track = Stroke::new(2.0, tint);
    // Дорожка с лёгким изломом — «движение по времени».
    p.line_segment(
        [
            egui::pos2(left, c.y + 10.0),
            egui::pos2(c.x - 6.0, c.y - 4.0),
        ],
        track,
    );
    p.line_segment(
        [
            egui::pos2(c.x - 6.0, c.y - 4.0),
            egui::pos2(right, c.y + 6.0),
        ],
        track,
    );
    // Ключи — ромбы на дорожке.
    for (f, y) in [(0.0, 10.0), (0.5, -4.0), (1.0, 6.0)] {
        let k = egui::pos2(left + (right - left) * f, c.y + y);
        let r = 5.0;
        p.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(k.x, k.y - r),
                egui::pos2(k.x + r, k.y),
                egui::pos2(k.x, k.y + r),
                egui::pos2(k.x - r, k.y),
            ],
            tint,
            Stroke::NONE,
        ));
    }
}

/// Миниатюра по центру тайла с сохранением пропорций.
pub(crate) fn paint_image(p: &egui::Painter, rect: Rect, texture: egui::TextureId, w: f32, h: f32) {
    let area = rect.shrink(10.0);
    let scale = (area.width() / w.max(1.0)).min(area.height() / h.max(1.0));
    let (dw, dh) = (w * scale, h * scale);
    let c = rect.center();
    let dst = Rect::from_min_size(Pos2::new(c.x - dw * 0.5, c.y - dh * 0.5), vec2(dw, dh));
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    p.image(texture, dst, uv, Color32::WHITE);
}

/// Маленький куб для строки дерева («Встроенные»).
pub(crate) fn paint_cube_icon(ui: &mut egui::Ui) {
    let rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 13.0));
    let p = ui.painter();
    let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let mx = rect.center().x;
    let top = egui::pos2(mx, t);
    let lft = egui::pos2(l, t + 3.5);
    let rgt = egui::pos2(r, t + 3.5);
    let mid = egui::pos2(mx, t + 7.0);
    let bl = egui::pos2(l, b);
    let br = egui::pos2(r, b);
    let bot = egui::pos2(mx, b - 2.0);
    p.add(egui::Shape::convex_polygon(
        vec![top, rgt, mid],
        FOLDER_COLOR,
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![top, mid, lft],
        FOLDER_COLOR.linear_multiply(1.2),
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![lft, mid, bot],
        FOLDER_COLOR.linear_multiply(0.8),
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![mid, rgt, br],
        FOLDER_COLOR.linear_multiply(0.9),
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![bl, bot, br],
        FOLDER_COLOR.linear_multiply(0.7),
        Stroke::NONE,
    ));
}

/// Пятиконечная звезда (избранное) — рисованная, без глифов шрифта.
pub(crate) fn paint_star(p: &egui::Painter, rect: Rect, filled: bool) {
    let c = rect.center();
    let (ro, ri) = (rect.height() * 0.5, rect.height() * 0.2);
    let mut pts = Vec::with_capacity(10);
    for i in 0..10 {
        let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / 10.0;
        let r = if i % 2 == 0 { ro } else { ri };
        pts.push(egui::pos2(c.x + angle.cos() * r, c.y + angle.sin() * r));
    }
    let color = if filled { FOLDER_COLOR } else { GHOST };
    p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Лупа (сохранённый поиск) — рисованная.
pub(crate) fn paint_magnifier(p: &egui::Painter, rect: Rect) {
    let c = egui::pos2(rect.left() + 5.0, rect.top() + 5.0);
    p.circle_stroke(c, 4.0, Stroke::new(1.5, GHOST));
    p.line_segment(
        [
            egui::pos2(c.x + 3.0, c.y + 3.0),
            egui::pos2(rect.right(), rect.bottom()),
        ],
        Stroke::new(1.5, GHOST),
    );
}

// ─── Тесты ───────────────────────────────────────────────────────────────
