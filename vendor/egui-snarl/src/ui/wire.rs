use core::f32;

mod organic;
pub use organic::{organic_feedback_points, organic_wire_points};
mod routed;
pub(super) use routed::rounded_route;
pub use routed::routed_wire_points;

use ahash::HashMap;
use egui::{
    Context, Id, Pos2, Rect, Shape, Stroke, Ui, cache::CacheTrait, epaint::QuadraticBezierShape,
    pos2, vec2,
};

use crate::{InPinId, NodeId, OutPinId};

/// Shape parameters shared by painting and hit testing (not hover stroke width).
#[derive(Clone, Copy)]
pub(super) struct WireSampling {
    pub(super) tolerance: f32,
    pub(super) obstacle_margin: f32,
    pub(super) layout_fingerprint: Option<u64>,
}

const MAX_CURVE_SAMPLES: usize = 100;

/// Layer where wires are rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "egui-probe", derive(egui_probe::EguiProbe))]
#[derive(Default)]
pub enum WireLayer {
    /// Wires are rendered behind nodes.
    /// This is default.
    #[default]
    BehindNodes,

    /// Wires are rendered above nodes.
    AboveNodes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WireId {
    Connected {
        snarl_id: Id,
        out_pin: OutPinId,
        in_pin: InPinId,
    },
    NewInput {
        snarl_id: Id,
        in_pin: InPinId,
    },
    NewOutput {
        snarl_id: Id,
        out_pin: OutPinId,
    },
}

/// Controls style in which wire is rendered.
///
/// Variants are given in order of precedence when two pins require different styles.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "egui-probe", derive(egui_probe::EguiProbe))]
#[derive(Default)]
pub enum WireStyle {
    /// Straight line from one endpoint to another.
    Line,

    /// Draw wire as straight lines with 90 degree turns.
    /// Corners has radius of `corner_radius`.
    AxisAligned {
        /// Radius of corners in wire.
        corner_radius: f32,
    },

    /// GE: Subway routing with horizontal leads and 45 degree diagonals.
    Subway {
        /// Radius of the fillet at a turn, in the same units as the wire frame.
        corner_radius: f32,
    },

    /// Smooth connector that routes around the other nodes.
    Organic,

    /// Shared channel routing. A solitary connection uses rounded orthogonal turns.
    Bus {
        /// Radius of corners where the connector enters or leaves the channel.
        corner_radius: f32,
    },

    /// Draw wire as 3rd degree Bezier curve.
    Bezier3,

    /// Draw wire as 5th degree Bezier curve.
    #[default]
    Bezier5,
}

pub const fn pick_wire_style(left: WireStyle, right: WireStyle) -> WireStyle {
    match (left, right) {
        (WireStyle::Line, _) | (_, WireStyle::Line) => WireStyle::Line,
        (
            WireStyle::AxisAligned { corner_radius: a },
            WireStyle::AxisAligned { corner_radius: b },
        ) => WireStyle::AxisAligned {
            corner_radius: f32::max(a, b),
        },
        (WireStyle::AxisAligned { corner_radius }, _)
        | (_, WireStyle::AxisAligned { corner_radius }) => WireStyle::AxisAligned { corner_radius },
        (WireStyle::Subway { corner_radius: a }, WireStyle::Subway { corner_radius: b }) => {
            WireStyle::Subway {
                corner_radius: f32::max(a, b),
            }
        }
        (WireStyle::Subway { corner_radius }, _) | (_, WireStyle::Subway { corner_radius }) => {
            WireStyle::Subway { corner_radius }
        }
        (WireStyle::Bus { corner_radius: a }, WireStyle::Bus { corner_radius: b }) => {
            WireStyle::Bus {
                corner_radius: f32::max(a, b),
            }
        }
        (WireStyle::Bus { corner_radius }, _) | (_, WireStyle::Bus { corner_radius }) => {
            WireStyle::Bus { corner_radius }
        }
        (WireStyle::Organic, _) | (_, WireStyle::Organic) => WireStyle::Organic,
        (WireStyle::Bezier3, _) | (_, WireStyle::Bezier3) => WireStyle::Bezier3,
        (WireStyle::Bezier5, WireStyle::Bezier5) => WireStyle::Bezier5,
    }
}

fn adjust_frame_size(
    mut frame_size: f32,
    upscale: bool,
    downscale: bool,
    from: Pos2,
    to: Pos2,
) -> f32 {
    let length = (from - to).length();
    if upscale {
        frame_size = frame_size.max(length / 6.0);
    }
    if downscale {
        frame_size = frame_size.min(length / 6.0);
    }
    frame_size
}

/// Returns 5th degree bezier curve control points for the wire
fn wire_bezier_5(frame_size: f32, from: Pos2, to: Pos2) -> [Pos2; 6] {
    let from_norm_x = frame_size;
    let from_2 = pos2(from.x + from_norm_x, from.y);
    let to_norm_x = -from_norm_x;
    let to_2 = pos2(to.x + to_norm_x, to.y);

    let between = (from_2 - to_2).length();

    if from_2.x <= to_2.x && between >= frame_size * 2.0 {
        let middle_1 = from_2 + (to_2 - from_2).normalized() * frame_size;
        let middle_2 = to_2 + (from_2 - to_2).normalized() * frame_size;

        [from, from_2, middle_1, middle_2, to_2, to]
    } else if from_2.x <= to_2.x {
        let t = (between - (to_2.y - from_2.y).abs())
            / frame_size.mul_add(2.0, -(to_2.y - from_2.y).abs());

        let mut middle_1 = from_2 + (to_2 - from_2).normalized() * frame_size;
        let mut middle_2 = to_2 + (from_2 - to_2).normalized() * frame_size;

        if from_2.y >= to_2.y + frame_size {
            let u = (from_2.y - to_2.y - frame_size) / frame_size;

            let t0_middle_1 = pos2(
                (1.0 - u).mul_add(frame_size, from_2.x),
                frame_size.mul_add(-u, from_2.y),
            );
            let t0_middle_2 = pos2(to_2.x, to_2.y + frame_size);

            middle_1 = t0_middle_1.lerp(middle_1, t);
            middle_2 = t0_middle_2.lerp(middle_2, t);
        } else if from_2.y >= to_2.y {
            let u = (from_2.y - to_2.y) / frame_size;

            let t0_middle_1 = pos2(
                u.mul_add(frame_size, from_2.x),
                frame_size.mul_add(1.0 - u, from_2.y),
            );
            let t0_middle_2 = pos2(to_2.x, to_2.y + frame_size);

            middle_1 = t0_middle_1.lerp(middle_1, t);
            middle_2 = t0_middle_2.lerp(middle_2, t);
        } else if to_2.y >= from_2.y + frame_size {
            let u = (to_2.y - from_2.y - frame_size) / frame_size;

            let t0_middle_1 = pos2(from_2.x, from_2.y + frame_size);
            let t0_middle_2 = pos2(
                (1.0 - u).mul_add(-frame_size, to_2.x),
                frame_size.mul_add(-u, to_2.y),
            );

            middle_1 = t0_middle_1.lerp(middle_1, t);
            middle_2 = t0_middle_2.lerp(middle_2, t);
        } else if to_2.y >= from_2.y {
            let u = (to_2.y - from_2.y) / frame_size;

            let t0_middle_1 = pos2(from_2.x, from_2.y + frame_size);
            let t0_middle_2 = pos2(
                u.mul_add(-frame_size, to_2.x),
                frame_size.mul_add(1.0 - u, to_2.y),
            );

            middle_1 = t0_middle_1.lerp(middle_1, t);
            middle_2 = t0_middle_2.lerp(middle_2, t);
        } else {
            unreachable!();
        }

        [from, from_2, middle_1, middle_2, to_2, to]
    } else if from_2.y >= frame_size.mul_add(2.0, to_2.y) {
        let middle_1 = pos2(from_2.x, from_2.y - frame_size);
        let middle_2 = pos2(to_2.x, to_2.y + frame_size);

        [from, from_2, middle_1, middle_2, to_2, to]
    } else if from_2.y >= to_2.y + frame_size {
        let t = (from_2.y - to_2.y - frame_size) / frame_size;

        let middle_1 = pos2(
            (1.0 - t).mul_add(frame_size, from_2.x),
            frame_size.mul_add(-t, from_2.y),
        );
        let middle_2 = pos2(to_2.x, to_2.y + frame_size);

        [from, from_2, middle_1, middle_2, to_2, to]
    } else if from_2.y >= to_2.y {
        let t = (from_2.y - to_2.y) / frame_size;

        let middle_1 = pos2(
            t.mul_add(frame_size, from_2.x),
            frame_size.mul_add(1.0 - t, from_2.y),
        );
        let middle_2 = pos2(to_2.x, to_2.y + frame_size);

        [from, from_2, middle_1, middle_2, to_2, to]
    } else if to_2.y >= frame_size.mul_add(2.0, from_2.y) {
        let middle_1 = pos2(from_2.x, from_2.y + frame_size);
        let middle_2 = pos2(to_2.x, to_2.y - frame_size);

        [from, from_2, middle_1, middle_2, to_2, to]
    } else if to_2.y >= from_2.y + frame_size {
        let t = (to_2.y - from_2.y - frame_size) / frame_size;

        let middle_1 = pos2(from_2.x, from_2.y + frame_size);
        let middle_2 = pos2(
            (1.0 - t).mul_add(-frame_size, to_2.x),
            frame_size.mul_add(-t, to_2.y),
        );

        [from, from_2, middle_1, middle_2, to_2, to]
    } else if to_2.y >= from_2.y {
        let t = (to_2.y - from_2.y) / frame_size;

        let middle_1 = pos2(from_2.x, from_2.y + frame_size);
        let middle_2 = pos2(
            t.mul_add(-frame_size, to_2.x),
            frame_size.mul_add(1.0 - t, to_2.y),
        );

        [from, from_2, middle_1, middle_2, to_2, to]
    } else {
        unreachable!();
    }
}

/// Returns 3rd degree bezier curve control points for the wire
fn wire_bezier_3(frame_size: f32, from: Pos2, to: Pos2) -> [Pos2; 4] {
    let [a, b, _, _, c, d] = wire_bezier_5(frame_size, from, to);
    [a, b, c, d]
}

#[allow(clippy::too_many_arguments)]
pub fn draw_wire(
    ui: &Ui,
    wire: WireId,
    shapes: &mut Vec<Shape>,
    frame_size: f32,
    upscale: bool,
    downscale: bool,
    from: Pos2,
    to: Pos2,
    mut stroke: Stroke,
    sampling: WireSampling,
    style: WireStyle,
    obstacles: &[(NodeId, Rect)],
    skip: [NodeId; 2],
) {
    if !ui.is_visible() {
        return;
    }

    if stroke.width < 1.0 {
        stroke.color = stroke.color.gamma_multiply(stroke.width);
        stroke.width = 1.0;
    }

    // GE: детур вокруг тел нод. Хорда свободна — путь без изменений.
    if matches!(style, WireStyle::Bezier3 | WireStyle::Bezier5) {
        if let Some(way) = route_wire(from, to, obstacles, skip, sampling.obstacle_margin) {
            let bb = way
                .iter()
                .fold(Rect::NOTHING, |mut bb, &p| {
                    bb.min = bb.min.min(p);
                    bb.max = bb.max.max(p);
                    bb
                })
                .expand2(vec2(stroke.width, stroke.width));
            if ui.is_rect_visible(bb) {
                draw_detour(shapes, &way, stroke);
            }
            return;
        }
    }

    let frame_size = adjust_frame_size(frame_size, upscale, downscale, from, to);

    let args = WireArgs {
        frame_size,
        from,
        to,
    };

    match style {
        WireStyle::Line => {
            let bb = Rect::from_two_pos(from, to);
            if ui.is_rect_visible(bb) {
                shapes.push(Shape::line_segment([from, to], stroke));
            }
        }
        WireStyle::Bezier3 => {
            draw_bezier_3(ui, wire, args, stroke, sampling.tolerance, shapes);
        }

        WireStyle::Bezier5 => {
            draw_bezier_5(ui, wire, args, stroke, sampling.tolerance, shapes);
        }

        WireStyle::AxisAligned { .. }
        | WireStyle::Subway { .. }
        | WireStyle::Organic
        | WireStyle::Bus { .. } => {
            let clip = ui.clip_rect().expand(stroke.width * 0.5);
            ui.memory_mut(|m| {
                let route = m
                    .caches
                    .cache::<WiresCache>()
                    .get_routed(wire, args, style, obstacles, skip, sampling);
                if route.aabb.is_some_and(|bb| bb.intersects(clip)) && route.points.len() >= 2 {
                    shapes.push(Shape::line(route.points.clone(), stroke));
                }
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn hit_wire(
    ctx: &Context,
    wire: WireId,
    frame_size: f32,
    upscale: bool,
    downscale: bool,
    from: Pos2,
    to: Pos2,
    pos: Pos2,
    hit_threshold: f32,
    sampling: WireSampling,
    style: WireStyle,
    obstacles: &[(NodeId, Rect)],
    skip: [NodeId; 2],
) -> bool {
    // GE: хит-тест по детуру — той же геометрии, что рисование.
    if matches!(style, WireStyle::Bezier3 | WireStyle::Bezier5) {
        if let Some(way) = route_wire(from, to, obstacles, skip, sampling.obstacle_margin) {
            let bb = way
                .iter()
                .fold(Rect::NOTHING, |mut bb, &p| {
                    bb.min = bb.min.min(p);
                    bb.max = bb.max.max(p);
                    bb
                })
                .expand2(vec2(hit_threshold, hit_threshold));
            if !bb.contains(pos) {
                return false;
            }
            let tolerance = ctx.tessellation_options(|o| o.bezier_tolerance);
            return detour_hits(&way, pos, hit_threshold, tolerance);
        }
    }

    let frame_size = adjust_frame_size(frame_size, upscale, downscale, from, to);

    let args = WireArgs {
        frame_size,
        from,
        to,
    };

    match style {
        WireStyle::Line => dist_point_seg(pos, from, to) <= hit_threshold,
        WireStyle::Bezier3 | WireStyle::Bezier5 => ctx.memory_mut(|m| {
            let cache = m.caches.cache::<WiresCache>();
            if style == WireStyle::Bezier3 {
                let wire = cache.get_3(wire, args);
                wire.aabb.expand(hit_threshold).contains(pos)
                    && line_hits(wire.line(sampling.tolerance), pos, hit_threshold)
            } else {
                let wire = cache.get_5(wire, args);
                wire.aabb.expand(hit_threshold).contains(pos)
                    && line_hits(wire.line(sampling.tolerance), pos, hit_threshold)
            }
        }),
        WireStyle::AxisAligned { .. }
        | WireStyle::Subway { .. }
        | WireStyle::Organic
        | WireStyle::Bus { .. } => ctx.memory_mut(|m| {
            let route = m
                .caches
                .cache::<WiresCache>()
                .get_routed(wire, args, style, obstacles, skip, sampling);
            route
                .aabb
                .is_some_and(|bb| bb.expand(hit_threshold).contains(pos))
                && line_hits(&route.points, pos, hit_threshold)
        }),
    }
}

#[inline]
fn line_hits(line: &[Pos2], p: Pos2, threshold: f32) -> bool {
    line.windows(2)
        .any(|seg| dist_point_seg(p, seg[0], seg[1]) <= threshold)
}

// ---------------------------------------------------------------------------
// Обход тел нод (GE-патч): детур провода вокруг препятствий — идея
// libavoid/Wybrow (orthogonal connector routing): хорда порт→порт не
// рубит чужие ноды, а огибает их. Хорда тестируется на пересечение с
// телами; при пересечении детур строится через угол объединённого bbox
// препятствий и сглаживается цепочкой квадратичных Безье (кривая через
// точки с непрерывной касательной). Хорда свободна — рисование и
// хит-тест идут прежним путём (быстрый путь без изменений).
// shortcut: кандидаты в waypoints — 4 угла bbox одним изгибом; вертикаль-
// ная хорда сквозь широкое препятствие (провод «вверх/вниз» через
// колонку нод) ими не обходится — тогда None (прямой провод, как раньше).
// Апгрейд — канальный роутинг/A* по visibility graph в духе libavoid.
// ---------------------------------------------------------------------------

/// Точка строго внутри прямоугольника (кромка не считается — детур
/// допустимо гулять по углам/кромкам препятствий).
fn strictly_inside(p: Pos2, r: Rect) -> bool {
    r.min.x < p.x && p.x < r.max.x && r.min.y < p.y && p.y < r.max.y
}

/// Отрезок ab пересекает внутренность прямоугольника r (включая попадание
/// концов строго внутрь; скольжение вдоль кромки — не пересечение).
fn seg_hits_rect(a: Pos2, b: Pos2, r: Rect) -> bool {
    if strictly_inside(a, r) || strictly_inside(b, r) {
        return true;
    }
    let c = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ];
    for e in 0..4 {
        if segs_cross(a, b, c[e], c[(e + 1) % 4]) {
            return true;
        }
    }
    false
}

/// Отрезки p1p2 и p3p4 пересекаются «внутренним» образом: концы по разные
/// стороны друг друга. Касания и попадания концов на кромку (side == 0)
/// пересечением не считаются — waypoints детура по построению сидят на
/// углах препятствий и обязаны проходить чисто.
fn segs_cross(p1: Pos2, p2: Pos2, p3: Pos2, p4: Pos2) -> bool {
    const EPS: f32 = 1e-4;
    fn side(a: Pos2, b: Pos2, c: Pos2) -> i32 {
        let v = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if v > EPS {
            1
        } else if v < -EPS {
            -1
        } else {
            0
        }
    }
    let d1 = side(p3, p4, p1);
    let d2 = side(p3, p4, p2);
    let d3 = side(p1, p2, p3);
    let d4 = side(p1, p2, p4);
    d1 != 0 && d2 != 0 && d1 != d2 && d3 != 0 && d4 != 0 && d3 != d4
}

fn dist_point_seg(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq < 1e-12 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Waypoints детура [from, …, to] или None. None означает «рисовать как
/// раньше» — либо хорда свободна, либо обойти не вышло (детур обязан не
/// ухудшать картинку). `skip` — ноды-концы провода: их тела не препятствия.
///
/// Кандидаты — детуры через углы объединённого bbox блокирующих
/// прямоугольников: четыре L (один угол) и четыре U (пара углов на одной
/// стороне: канал над/под или сбоку). L хватает для задевания краём, U —
/// для хорды, секущей препятствие; лучший кандидат — минимум пересечений,
/// при равенстве — короче. Множество препятствий растёт от хордовых до
/// всех, во что уперся очередной кандидат.
/// shortcut: обход одним изгибом вокруг bbox, а не кратчайший путь во
/// взвешенном видимостном графе (libavoid): каналы в духе «между двумя
/// плотными рядами нод» могут быть пропущены — тогда None (прямой провод).
fn route_wire(
    from: Pos2,
    to: Pos2,
    obstacles: &[(NodeId, Rect)],
    skip: [NodeId; 2],
    margin: f32,
) -> Option<Vec<Pos2>> {
    let rects: Vec<Rect> = obstacles
        .iter()
        .filter(|(id, _)| !skip.contains(id))
        .map(|(_, r)| r.expand2(vec2(margin, margin)))
        .collect();

    // Хорда свободна — детур не нужен.
    if !rects.iter().any(|&r| seg_hits_rect(from, to, r)) {
        return None;
    }

    const MAX_ROUNDS: usize = 4;
    let mut blocked: Vec<Rect> = rects
        .iter()
        .copied()
        .filter(|&r| seg_hits_rect(from, to, r))
        .collect();
    for _ in 0..MAX_ROUNDS {
        let mut bb = blocked[0];
        for &r in &blocked[1..] {
            bb = bb.union(r);
        }
        let corners = [
            bb.left_top(),
            bb.right_top(),
            bb.right_bottom(),
            bb.left_bottom(),
        ];
        // L: from → угол → to; U: from → угол → угол → to (пары по сторонам).
        let mut candidates: Vec<Vec<Pos2>> = corners.iter().map(|&c| vec![from, c, to]).collect();
        for &(a, b) in &[(0usize, 1usize), (3, 2), (0, 3), (1, 2)] {
            candidates.push(vec![from, corners[a], corners[b], to]);
        }
        // Лучший кандидат: минимум пересечений, при равенстве — короче.
        let mut best: Option<(usize, f32, Vec<Pos2>)> = None;
        for way in candidates {
            let hits = rects
                .iter()
                .filter(|&&r| way.windows(2).any(|w| seg_hits_rect(w[0], w[1], r)))
                .count();
            let len = way.windows(2).map(|w| (w[1] - w[0]).length()).sum::<f32>();
            if best
                .as_ref()
                .map_or(true, |&(bh, bl, _)| hits < bh || (hits == bh && len < bl))
            {
                best = Some((hits, len, way));
            }
        }
        let (hits, _, way) = best?;
        if hits == 0 {
            return Some(way);
        }
        // Расширяем множество тем, во что уперся лучший кандидат.
        for &r in &rects {
            if !blocked.contains(&r) && way.windows(2).any(|w| seg_hits_rect(w[0], w[1], r)) {
                blocked.push(r);
            }
        }
    }
    None
}

/// Сглаженный проход по waypoints: квадратичные Безье через середины
/// сегментов (кривая через все точки, касательная непрерывна) + прямой
/// добор в последнюю точку.
fn detour_curves(way: &[Pos2]) -> impl Iterator<Item = [Pos2; 3]> + '_ {
    let mut current = way[0];
    way.windows(3).map(move |triple| {
        let mid = triple[1].lerp(triple[2], 0.5);
        let curve = [current, triple[1], mid];
        current = mid;
        curve
    })
}

fn detour_tail(way: &[Pos2]) -> [Pos2; 2] {
    let last = way[way.len() - 1];
    let prev = way[way.len() - 2];
    [
        if way.len() == 2 {
            prev
        } else {
            prev.lerp(last, 0.5)
        },
        last,
    ]
}

fn draw_detour(shapes: &mut Vec<Shape>, way: &[Pos2], stroke: Stroke) {
    if way.len() >= 2 {
        for points in detour_curves(way) {
            shapes.push(Shape::QuadraticBezier(
                QuadraticBezierShape::from_points_stroke(
                    points,
                    false,
                    egui::Color32::TRANSPARENT,
                    stroke,
                ),
            ));
        }
        shapes.push(Shape::line_segment(detour_tail(way), stroke));
    }
}

fn detour_hits(way: &[Pos2], p: Pos2, threshold: f32, tolerance: f32) -> bool {
    way.len() >= 2
        && (line_hits(&detour_tail(way), p, threshold)
            || detour_curves(way).any(|pts| {
                if !Rect::from_points(&pts).expand(threshold).contains(p) {
                    return false;
                }
                let curve = QuadraticBezierShape::from_points_stroke(
                    pts,
                    false,
                    egui::Color32::TRANSPARENT,
                    Stroke::NONE,
                );
                line_hits(&curve.flatten(Some(tolerance)), p, threshold)
            }))
}

fn bezier_derivative_3(points: &[Pos2; 4]) -> [Pos2; 3] {
    let [p0, p1, p2, p3] = *points;

    let factor = 3.0;

    [
        (factor * (p1 - p0)).to_pos2(),
        (factor * (p2 - p1)).to_pos2(),
        (factor * (p3 - p2)).to_pos2(),
    ]
}

fn bezier_derivative_5(points: &[Pos2; 6]) -> [Pos2; 5] {
    let [p0, p1, p2, p3, p4, p5] = *points;

    let factor = 5.0;

    [
        (factor * (p1 - p0)).to_pos2(),
        (factor * (p2 - p1)).to_pos2(),
        (factor * (p3 - p2)).to_pos2(),
        (factor * (p4 - p3)).to_pos2(),
        (factor * (p5 - p4)).to_pos2(),
    ]
}

fn bezier_draw_samples_number_3(points: &[Pos2; 4], threshold: f32) -> usize {
    #![allow(clippy::similar_names)]
    #![allow(clippy::cast_precision_loss)]

    let d = bezier_derivative_3(points);

    lower_bound(2, MAX_CURVE_SAMPLES, |n| {
        let mut prev = points[0];
        for i in 1..n {
            let t = i as f32 / (n - 1) as f32;
            let next = sample_bezier(points, t);

            let m = t - 0.5 / (n - 1) as f32;

            // Compare absolute error of mid point
            let mid_line = ((prev.to_vec2() + next.to_vec2()) * 0.5).to_pos2();
            let mid_curve = sample_bezier(points, m);

            let error_sq = (mid_curve - mid_line).length_sq();
            if error_sq > threshold * threshold {
                return false;
            }

            // Compare angular error of mid point
            let mid_line_dx = next.x - prev.x;
            let mid_line_dy = next.y - prev.y;

            let line_w = f32::hypot(mid_line_dx, mid_line_dy);

            let d_curve = sample_bezier(&d, m);
            let mid_curve_dx = d_curve.x;
            let mid_curve_dy = d_curve.y;

            let curve_w = f32::hypot(mid_curve_dx, mid_curve_dy);

            let error = f32::max(
                (mid_curve_dx / curve_w).mul_add(line_w, -mid_line_dx).abs(),
                (mid_curve_dy / curve_w).mul_add(line_w, -mid_line_dy).abs(),
            );
            if error > threshold * 2.0 {
                return false;
            }

            prev = next;
        }

        true
    })
}

fn bezier_draw_samples_number_5(points: &[Pos2; 6], threshold: f32) -> usize {
    #![allow(clippy::similar_names)]
    #![allow(clippy::cast_precision_loss)]

    let d = bezier_derivative_5(points);

    lower_bound(2, MAX_CURVE_SAMPLES, |n| {
        let mut prev = points[0];
        for i in 1..n {
            let t = i as f32 / (n - 1) as f32;
            let next = sample_bezier(points, t);

            let m = t - 0.5 / (n - 1) as f32;

            // Compare absolute error of mid point
            let mid_line = ((prev.to_vec2() + next.to_vec2()) * 0.5).to_pos2();
            let mid_curve = sample_bezier(points, m);

            let error_sq = (mid_curve - mid_line).length_sq();
            if error_sq > threshold * threshold {
                return false;
            }

            // Compare angular error of mid point
            let mid_line_dx = next.x - prev.x;
            let mid_line_dy = next.y - prev.y;

            let line_w = f32::hypot(mid_line_dx, mid_line_dy);

            let d_curve = sample_bezier(&d, m);
            let mid_curve_dx = d_curve.x;
            let mid_curve_dy = d_curve.y;

            let curve_w = f32::hypot(mid_curve_dx, mid_curve_dy);

            let error = f32::max(
                (mid_curve_dx / curve_w).mul_add(line_w, -mid_line_dx).abs(),
                (mid_curve_dy / curve_w).mul_add(line_w, -mid_line_dy).abs(),
            );
            if error > threshold * 2.0 {
                return false;
            }

            prev = next;
        }

        true
    })
}

#[derive(Clone, Copy, PartialEq)]
struct WireArgs {
    frame_size: f32,
    from: Pos2,
    to: Pos2,
}

impl Default for WireArgs {
    fn default() -> Self {
        WireArgs {
            frame_size: 0.0,
            from: Pos2::ZERO,
            to: Pos2::ZERO,
        }
    }
}

struct WireCache3 {
    generation: u32,
    args: WireArgs,
    aabb: Rect,
    points: [Pos2; 4],
    threshold: f32,
    line: Vec<Pos2>,
}

impl Default for WireCache3 {
    fn default() -> Self {
        WireCache3 {
            generation: 0,
            args: WireArgs::default(),
            aabb: Rect::NOTHING,
            points: [Pos2::ZERO; 4],
            threshold: 0.0,
            line: Vec::new(),
        }
    }
}

impl WireCache3 {
    fn line(&mut self, threshold: f32) -> &[Pos2] {
        #[allow(clippy::float_cmp)]
        if !self.line.is_empty() && self.threshold == threshold {
            return &self.line;
        }

        let samples = bezier_draw_samples_number_3(&self.points, threshold);

        self.line.clear();
        self.line.extend((0..samples).map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / (samples - 1) as f32;
            sample_bezier(&self.points, t)
        }));
        self.threshold = threshold;
        &self.line
    }
}

struct WireCache5 {
    generation: u32,
    args: WireArgs,
    aabb: Rect,
    points: [Pos2; 6],
    threshold: f32,
    line: Vec<Pos2>,
}

impl Default for WireCache5 {
    fn default() -> Self {
        Self {
            generation: 0,
            args: WireArgs::default(),
            aabb: Rect::NOTHING,
            points: [Pos2::ZERO; 6],
            threshold: 0.0,
            line: Vec::new(),
        }
    }
}

impl WireCache5 {
    fn line(&mut self, threshold: f32) -> &[Pos2] {
        #[allow(clippy::float_cmp)]
        if !self.line.is_empty() && self.threshold == threshold {
            return &self.line;
        }

        let samples = bezier_draw_samples_number_5(&self.points, threshold);

        self.line.clear();
        self.line.extend((0..samples).map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f32 / (samples - 1) as f32;
            sample_bezier(&self.points, t)
        }));
        self.threshold = threshold;
        &self.line
    }
}

#[derive(Default)]
struct RoutedCache {
    generation: u32,
    key: Option<(WireArgs, WireStyle, u64)>,
    aabb: Option<Rect>,
    points: Vec<Pos2>,
}

#[derive(Default)]
struct WiresCache {
    generation: u32,
    bezier_3: HashMap<WireId, WireCache3>,
    bezier_5: HashMap<WireId, WireCache5>,
    routed: HashMap<WireId, RoutedCache>,
}

impl CacheTrait for WiresCache {
    fn update(&mut self) {
        self.bezier_3
            .retain(|_, cache| cache.generation == self.generation);
        self.bezier_5
            .retain(|_, cache| cache.generation == self.generation);
        self.routed
            .retain(|_, cache| cache.generation == self.generation);

        self.generation = self.generation.wrapping_add(1);
    }

    fn len(&self) -> usize {
        self.bezier_3.len() + self.bezier_5.len() + self.routed.len()
    }
}

/// One layout digest per canvas pass; hover, paint and different edges reuse it.
pub(super) fn obstacle_fingerprint(obstacles: &[(NodeId, Rect)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = ahash::AHasher::default();
    for (id, r) in obstacles {
        id.hash(&mut h);
        [r.min.x, r.min.y, r.max.x, r.max.y]
            .map(f32::to_bits)
            .hash(&mut h);
    }
    h.finish()
}

impl WiresCache {
    pub fn get_3(&mut self, wire: WireId, args: WireArgs) -> &mut WireCache3 {
        let cached = self.bezier_3.entry(wire).or_default();

        cached.generation = self.generation;

        if cached.args == args {
            return cached;
        }

        let points = wire_bezier_3(args.frame_size, args.from, args.to);
        let aabb = Rect::from_points(&points);

        cached.args = args;
        cached.points = points;
        cached.aabb = aabb;
        cached.line.clear();

        cached
    }

    pub fn get_5(&mut self, wire: WireId, args: WireArgs) -> &mut WireCache5 {
        let cached = self.bezier_5.entry(wire).or_default();

        cached.generation = self.generation;

        if cached.args == args {
            return cached;
        }

        let points = wire_bezier_5(args.frame_size, args.from, args.to);
        let aabb = Rect::from_points(&points);

        cached.args = args;
        cached.points = points;
        cached.aabb = aabb;
        cached.line.clear();

        cached
    }

    fn get_routed(
        &mut self,
        wire: WireId,
        args: WireArgs,
        style: WireStyle,
        obstacles: &[(NodeId, Rect)],
        skip: [NodeId; 2],
        sampling: WireSampling,
    ) -> &RoutedCache {
        use std::hash::{Hash, Hasher};
        let clearance = sampling.obstacle_margin;
        let fingerprint = if style == WireStyle::Organic {
            let mut h = ahash::AHasher::default();
            sampling
                .layout_fingerprint
                .unwrap_or_else(|| obstacle_fingerprint(obstacles))
                .hash(&mut h);
            skip.hash(&mut h);
            clearance.to_bits().hash(&mut h);
            h.finish()
        } else {
            0
        };
        let cached = self.routed.entry(wire).or_default();
        cached.generation = self.generation;
        let key = Some((args, style, fingerprint));
        if cached.key != key {
            cached.points = if style == WireStyle::Organic {
                let filtered: Vec<_> = obstacles
                    .iter()
                    .filter(|(id, _)| !skip.contains(id))
                    .map(|(_, r)| *r)
                    .collect();
                let owner = (skip[0] == skip[1])
                    .then(|| obstacles.iter().find(|(id, _)| *id == skip[0]))
                    .flatten();
                let route = if let Some((_, owner)) = owner {
                    organic_feedback_points(
                        args.frame_size,
                        args.from,
                        args.to,
                        *owner,
                        &filtered,
                        clearance,
                    )
                } else {
                    organic_wire_points(args.frame_size, args.from, args.to, &filtered, clearance)
                };
                if route.is_empty() {
                    // Infeasible (overlap/budget): preserve the user's connection
                    // and interaction. This unobstructed-style preview is NOT a
                    // certified collision-free path.
                    routed_wire_points(WireStyle::Organic, args.frame_size, args.from, args.to)
                } else {
                    route
                }
            } else {
                routed_wire_points(style, args.frame_size, args.from, args.to)
            };
            cached.aabb = (!cached.points.is_empty()).then(|| Rect::from_points(&cached.points));
            cached.key = key;
        }
        cached
    }
}

#[inline(never)]
fn draw_bezier_3(
    ui: &Ui,
    wire: WireId,
    args: WireArgs,
    stroke: Stroke,
    threshold: f32,
    shapes: &mut Vec<Shape>,
) {
    debug_assert!(ui.is_visible(), "Must be checked earlier");

    let clip_rect = ui.clip_rect();

    ui.memory_mut(|m| {
        let cached = m.caches.cache::<WiresCache>().get_3(wire, args);

        if cached.aabb.intersects(clip_rect) {
            shapes.push(Shape::line(cached.line(threshold).to_vec(), stroke));
        }
    });

    // {
    //     let samples = bezier_draw_samples_number_3(points, threshold);
    //     shapes.push(Shape::line(
    //         points.to_vec(),
    //         Stroke::new(1.0, Color32::PLACEHOLDER),
    //     ));

    //     let samples = 100;
    //     shapes.push(Shape::line(
    //         (0..samples)
    //             .map(|i| {
    //                 #[allow(clippy::cast_precision_loss)]
    //                 let t = i as f32 / (samples - 1) as f32;
    //                 sample_bezier(points, t)
    //             })
    //             .collect(),
    //         Stroke::new(1.0, Color32::PLACEHOLDER),
    //     ));
    // }
}

fn draw_bezier_5(
    ui: &Ui,
    wire: WireId,
    args: WireArgs,
    stroke: Stroke,
    threshold: f32,
    shapes: &mut Vec<Shape>,
) {
    debug_assert!(ui.is_visible(), "Must be checked earlier");

    let clip_rect = ui.clip_rect();

    ui.memory_mut(|m| {
        let cached = m.caches.cache::<WiresCache>().get_5(wire, args);

        if cached.aabb.intersects(clip_rect) {
            shapes.push(Shape::line(cached.line(threshold).to_vec(), stroke));
        }
    });

    // {
    //     let samples = bezier_draw_samples_number_5(points, threshold);
    //     shapes.push(Shape::line(
    //         points.to_vec(),
    //         Stroke::new(1.0, Color32::PLACEHOLDER),
    //     ));

    //     let samples = 100;
    //     shapes.push(Shape::line(
    //         (0..samples)
    //             .map(|i| {
    //                 #[allow(clippy::cast_precision_loss)]
    //                 let t = i as f32 / (samples - 1) as f32;
    //                 sample_bezier(points, t)
    //             })
    //             .collect(),
    //         Stroke::new(1.0, Color32::PLACEHOLDER),
    //     ));
    // }
}

// #[allow(clippy::let_and_return)]
fn sample_bezier(points: &[Pos2], t: f32) -> Pos2 {
    match *points {
        [] => unimplemented!(),
        [p0] => p0,
        [p0, p1] => p0.lerp(p1, t),
        [p0, p1, p2] => {
            let p0_0 = p0;
            let p1_0 = p1;
            let p2_0 = p2;

            let p0_1 = p0_0.lerp(p1_0, t);
            let p1_1 = p1_0.lerp(p2_0, t);

            p0_1.lerp(p1_1, t)
        }
        [p0, p1, p2, p3] => {
            let p0_0 = p0;
            let p1_0 = p1;
            let p2_0 = p2;
            let p3_0 = p3;

            let p0_1 = p0_0.lerp(p1_0, t);
            let p1_1 = p1_0.lerp(p2_0, t);
            let p2_1 = p2_0.lerp(p3_0, t);

            sample_bezier(&[p0_1, p1_1, p2_1], t)
        }
        [p0, p1, p2, p3, p4] => {
            let p0_0 = p0;
            let p1_0 = p1;
            let p2_0 = p2;
            let p3_0 = p3;
            let p4_0 = p4;

            let p0_1 = p0_0.lerp(p1_0, t);
            let p1_1 = p1_0.lerp(p2_0, t);
            let p2_1 = p2_0.lerp(p3_0, t);
            let p3_1 = p3_0.lerp(p4_0, t);

            sample_bezier(&[p0_1, p1_1, p2_1, p3_1], t)
        }
        [p0, p1, p2, p3, p4, p5] => {
            let p0_0 = p0;
            let p1_0 = p1;
            let p2_0 = p2;
            let p3_0 = p3;
            let p4_0 = p4;
            let p5_0 = p5;

            let p0_1 = p0_0.lerp(p1_0, t);
            let p1_1 = p1_0.lerp(p2_0, t);
            let p2_1 = p2_0.lerp(p3_0, t);
            let p3_1 = p3_0.lerp(p4_0, t);
            let p4_1 = p4_0.lerp(p5_0, t);

            sample_bezier(&[p0_1, p1_1, p2_1, p3_1, p4_1], t)
        }
        _ => unimplemented!(),
    }
}

/// Very basic lower-bound algorithm
/// Finds the smallest number in range [min, max) that satisfies the predicate
/// If no such number exists, returns max
///
/// For the algorithm to work, the predicate must be monotonic
/// i.e. if f(i) is true, then f(j) is true for all j within (i, max)
/// and if f(i) is false, then f(j) is false for all j within [min, i)
fn lower_bound(min: usize, max: usize, f: impl Fn(usize) -> bool) -> usize {
    #![allow(clippy::similar_names)]

    let mut min = min;
    let mut max = max;

    while min < max {
        let mid = usize::midpoint(min, max);
        if f(mid) {
            max = mid;
        } else {
            min = mid + 1;
        }
    }

    max

    // for i in min..max {
    //     if f(i) {
    //         return i;
    //     }
    // }
    // max
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    /// Ни один сегмент ломаной не пересекает прямоугольник.
    fn assert_waypoints_clear(way: &[Pos2], r: Rect, margin: f32) {
        let grown = r.expand2(vec2(margin, margin));
        for w in way.windows(2) {
            assert!(
                !seg_hits_rect(w[0], w[1], grown),
                "сегмент {:?}—{:?} пересекает {grown:?}",
                w[0],
                w[1]
            );
        }
    }

    #[test]
    fn free_chord_needs_no_detour() {
        let obstacles = [(NodeId(0), rect(0.0, 0.0, 100.0, 100.0))];
        assert_eq!(
            route_wire(
                pos2(200.0, 50.0),
                pos2(400.0, 50.0),
                &obstacles,
                [NodeId(9), NodeId(8)],
                2.0,
            ),
            None
        );
    }

    #[test]
    fn blocking_rect_gets_detoured() {
        // Горизонтальная хорда сквозь ноду: детур огибает препятствие
        // U-образно (канал с ближней стороны тела).
        let obstacles = [(NodeId(0), rect(0.0, 0.0, 100.0, 100.0))];
        let way = route_wire(
            pos2(-50.0, 50.0),
            pos2(150.0, 50.0),
            &obstacles,
            [NodeId(9), NodeId(8)],
            2.0,
        )
        .expect("детур построен");
        assert_eq!(way.len(), 4, "U-детур: from, угол, угол, to: {way:?}");
        assert_eq!(way[0], pos2(-50.0, 50.0));
        assert_eq!(way[3], pos2(150.0, 50.0));
        assert_waypoints_clear(&way, rect(0.0, 0.0, 100.0, 100.0), 2.0);
    }

    #[test]
    fn detour_prefers_shorter_side() {
        // Препятствие свешено вниз от хорды: короткий обход — сверху.
        let obstacles = [(NodeId(0), rect(20.0, 44.0, 60.0, 56.0))];
        let way = route_wire(
            pos2(-50.0, 50.0),
            pos2(150.0, 50.0),
            &obstacles,
            [NodeId(9), NodeId(8)],
            2.0,
        )
        .expect("детур построен");
        assert!(
            way[1].y < 44.0,
            "детур должен идти сверху (короче), угол: {:?}",
            way[1]
        );
        assert_waypoints_clear(&way, rect(20.0, 44.0, 60.0, 56.0), 2.0);
    }

    #[test]
    fn endpoint_nodes_are_not_obstacles() {
        // Тела нод-концов провода препятствиями не считаются: хорда от
        // пина до пина начинается/кончается внутри своих нод — детур не нужен.
        let obstacles = [
            (NodeId(0), rect(0.0, 0.0, 100.0, 100.0)),
            (NodeId(1), rect(200.0, 0.0, 100.0, 100.0)),
        ];
        assert_eq!(
            route_wire(
                pos2(50.0, 50.0),
                pos2(250.0, 50.0),
                &obstacles,
                [NodeId(0), NodeId(1)],
                2.0,
            ),
            None
        );
    }

    #[test]
    fn vertical_chord_gets_side_channel() {
        // Вертикальная хорда сквозь широкое препятствие: одноугловым
        // детуром не обойти — нужен канал сбоку (U через левую сторону).
        let obstacles = [
            (NodeId(0), rect(0.0, 0.0, 30.0, 200.0)),
            (NodeId(1), rect(60.0, 0.0, 30.0, 200.0)),
        ];
        let way = route_wire(
            pos2(15.0, -50.0),
            pos2(15.0, 250.0),
            &obstacles,
            [NodeId(9), NodeId(8)],
            2.0,
        )
        .expect("U-детур сбоку построен");
        assert_eq!(way.len(), 4, "U-детур: from, угол, угол, to: {way:?}");
        assert!(
            way[1].x < 0.0 && way[2].x < 0.0,
            "канал должен идти слева от тела: {way:?}"
        );
        assert_waypoints_clear(&way, rect(0.0, 0.0, 30.0, 200.0), 2.0);
    }
}

#[cfg(test)]
mod routed_tests;
