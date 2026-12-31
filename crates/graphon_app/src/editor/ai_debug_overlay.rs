//! Живая отладка ИИ в Play: текущие пути MoveTo/Chase, цели, блокировки,
//! off-mesh переходы и загрузка общей очереди A*. Данные — read-only снимок
//! существующего behavior runtime; поиск путей и IO здесь не выполняются.

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke};
use glam::{Mat4, Vec3};

use crate::editor::gizmo::to_screen;
use crate::editor::EditorSession;
use crate::theme as t;
use crate::world::navmesh::{AiDebugAgent, AiDebugSnapshot};
use crate::world::World;

pub fn ai_debug_overlay_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if !session.show_ai_debug {
        return;
    }
    let snapshot = world.ai_debug_snapshot();
    if !world.playing && snapshot.agents.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let Some(screen_rect) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen_rect.width() * ppp;
    let h = screen_rect.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen_rect);

    for agent in &snapshot.agents {
        draw_agent(&painter, agent, vp, w, h, ppp);
    }
    let viewport = session.ui_hole_px.map_or(screen_rect, |hole| {
        Rect::from_min_size(
            Pos2::new(hole[0], hole[1]) / ppp,
            egui::vec2(hole[2], hole[3]) / ppp,
        )
    });
    draw_queue_hud(&painter, &snapshot, viewport);
}

fn agent_color(agent: &AiDebugAgent) -> Color32 {
    if agent.blocked || agent.nav_fails > 0 {
        t::STATUS_ERROR
    } else if !agent.complete || agent.stuck_s >= 0.1 {
        t::STATUS_WARN_HI
    } else {
        t::ACCENT
    }
}

fn project(vp: Mat4, w: f32, h: f32, ppp: f32, point: Vec3) -> Option<Pos2> {
    to_screen(vp, w, h, point).map(|screen| screen / ppp)
}

#[derive(Clone, Copy)]
struct ScreenProjection {
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
}

fn draw_polyline(
    painter: &Painter,
    points: &[Vec3],
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
    stroke: Stroke,
) {
    // Не выбрасываем всю ломаную из-за одной точки за камерой: сохраняем
    // непрерывные видимые участки, разрывая путь на непроецируемых точках.
    let mut run = Vec::new();
    for &point in points {
        if let Some(point) = project(vp, w, h, ppp, point) {
            run.push(point);
            continue;
        }
        if run.len() >= 2 {
            painter.add(Shape::line(std::mem::take(&mut run), stroke));
        } else {
            run.clear();
        }
    }
    if run.len() >= 2 {
        painter.add(Shape::line(run, stroke));
    }
}

fn draw_target_marker(painter: &Painter, target: Pos2, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    painter.circle_stroke(target, 5.0, stroke);
    painter.line_segment(
        [target - egui::vec2(8.0, 0.0), target + egui::vec2(8.0, 0.0)],
        stroke,
    );
    painter.line_segment(
        [target - egui::vec2(0.0, 8.0), target + egui::vec2(0.0, 8.0)],
        stroke,
    );
}

fn draw_dashed_target(painter: &Painter, from: Pos2, to: Pos2) {
    let color = t::PIN_ENTITY.gamma_multiply(0.8);
    for shape in Shape::dashed_line(&[from, to], Stroke::new(1.0, color), 5.0, 4.0) {
        painter.add(shape);
    }
}

/// Будущий переход показывается дугой, чтобы его не спутать с обычным
/// отрезком funnel. Это визуальный маркер связи, не предикт физики прыжка.
fn draw_traversal(
    painter: &Painter,
    start: Vec3,
    end: Vec3,
    active: bool,
    projection: ScreenProjection,
) {
    let ScreenProjection { vp, w, h, ppp } = projection;
    let lift = (start.distance(end) * 0.12).clamp(0.25, 1.5);
    let points: Vec<Vec3> = (0..=12)
        .map(|step| {
            let t = step as f32 / 12.0;
            start.lerp(end, t) + Vec3::Y * (lift * (t * std::f32::consts::PI).sin())
        })
        .collect();
    let color = if active { t::HIGHLIGHT } else { t::PIN_ENTITY };
    draw_polyline(
        painter,
        &points,
        vp,
        w,
        h,
        ppp,
        Stroke::new(if active { 2.5 } else { 1.5 }, color),
    );
    if active {
        for endpoint in [start, end] {
            if let Some(endpoint) = project(vp, w, h, ppp, endpoint) {
                painter.circle_filled(endpoint, 3.0, color);
            }
        }
    }
}

fn agent_status(agent: &AiDebugAgent) -> String {
    let mut parts = Vec::new();
    if let Some(retry_in_s) = agent.retry_in_s {
        parts.push(format!(
            "движение не удалось · повтор через {retry_in_s:.1} с"
        ));
    } else {
        if agent.blocked {
            parts.push("заблокирован".to_string());
        }
        if !agent.complete {
            parts.push("частичный путь".to_string());
        }
    }
    if agent.active_jump.is_some() {
        parts.push("прыжок".to_string());
    }
    if agent.stuck_s >= 0.1 {
        parts.push(format!("без прогресса {:.1} с", agent.stuck_s));
    }
    if agent.retries > 0 {
        parts.push(format!("репланы: {}", agent.retries));
    }
    if agent.nav_fails > 0 {
        parts.push(format!("ошибки A*: {}", agent.nav_fails));
    }
    if parts.is_empty() {
        let status =
            if !agent.waypoints.is_empty() && agent.current_waypoint >= agent.waypoints.len() {
                "путь завершён"
            } else if agent.moving {
                "движется"
            } else {
                "ожидает"
            };
        parts.push(status.to_string());
    }
    parts.join(" · ")
}

fn draw_label(painter: &Painter, agent: &AiDebugAgent, anchor: Pos2, color: Color32) {
    // Тень сохраняет читаемость и на светлом небе без тяжёлой подложки под
    // каждой подписью. Состояние дублируется текстом, а не только цветом.
    let title_pos = anchor - egui::vec2(0.0, 8.0);
    painter.text(
        title_pos + egui::vec2(1.0, 1.0),
        Align2::CENTER_BOTTOM,
        &agent.name,
        FontId::proportional(11.0),
        Color32::BLACK,
    );
    painter.text(
        title_pos,
        Align2::CENTER_BOTTOM,
        &agent.name,
        FontId::proportional(11.0),
        t::TEXT_STRONG,
    );
    let status = agent_status(agent);
    painter.text(
        anchor + egui::vec2(1.0, 1.0),
        Align2::CENTER_TOP,
        &status,
        FontId::proportional(10.0),
        Color32::BLACK,
    );
    painter.text(
        anchor,
        Align2::CENTER_TOP,
        status,
        FontId::proportional(10.0),
        color,
    );
}

fn draw_agent(painter: &Painter, agent: &AiDebugAgent, vp: Mat4, w: f32, h: f32, ppp: f32) {
    let color = agent_color(agent);
    let Some(position) = project(vp, w, h, ppp, agent.position) else {
        return;
    };
    let target = agent
        .target
        .and_then(|target| project(vp, w, h, ppp, target));
    if agent.target_entity.is_some() {
        if let Some(target) = target {
            draw_dashed_target(painter, position, target);
        }
    }

    let mut path = Vec::with_capacity(agent.waypoints.len() + 1);
    path.push(agent.position + Vec3::Y * 0.08);
    path.extend(agent.waypoints.iter().skip(agent.current_waypoint).copied());
    draw_polyline(painter, &path, vp, w, h, ppp, Stroke::new(2.0, color));

    if let Some(current) = agent
        .waypoints
        .get(agent.current_waypoint)
        .and_then(|&point| project(vp, w, h, ppp, point))
    {
        painter.circle_stroke(current, 4.0, Stroke::new(1.5, color));
    }
    for traversal in agent.traversals.iter().filter(|traversal| {
        traversal.waypoint >= agent.current_waypoint
            && agent.active_jump != Some((traversal.start, traversal.end))
    }) {
        draw_traversal(
            painter,
            traversal.start,
            traversal.end,
            false,
            ScreenProjection { vp, w, h, ppp },
        );
    }
    if let Some((start, end)) = agent.active_jump {
        draw_traversal(
            painter,
            start,
            end,
            true,
            ScreenProjection { vp, w, h, ppp },
        );
    }
    if let Some(target) = target {
        draw_target_marker(painter, target, color);
    }
    painter.circle_filled(position, 3.0, color);
    draw_label(
        painter,
        agent,
        project(vp, w, h, ppp, agent.position + Vec3::Y * 1.2).unwrap_or(position),
        color,
    );
}

fn draw_queue_hud(painter: &Painter, snapshot: &AiDebugSnapshot, viewport: Rect) {
    let rect = Rect::from_min_size(
        viewport.left_top() + egui::vec2(10.0, 10.0),
        egui::vec2(245.0, 39.0),
    );
    painter.rect_filled(rect, 4.0, Color32::from_rgba_unmultiplied(16, 18, 22, 190));
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, t::GHOST.gamma_multiply(0.5)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.left_top() + egui::vec2(7.0, 4.0),
        Align2::LEFT_TOP,
        format!("ИИ · агентов: {}", snapshot.agents.len()),
        FontId::proportional(10.0),
        t::TEXT_STRONG,
    );
    painter.text(
        rect.left_top() + egui::vec2(7.0, 20.0),
        Align2::LEFT_TOP,
        format!(
            "A*: очередь {} · готово {} · кадр {}/{}",
            snapshot.queued, snapshot.ready, snapshot.processed, snapshot.budget
        ),
        FontId::proportional(10.0),
        t::GHOST,
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::behavior_graph::{
        bg_registry, BehaviorGraph, BgRuntime, MoveToPathState, MoveToRetry,
    };

    fn world_with_path() -> (World, String) {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let entity = world.instances[0].id;
        let name = world.instances[0].name.clone();
        let position = world.world_transform_of(entity).unwrap().w_axis.truncate();
        let eye = position + Vec3::new(0.0, 2.0, 5.0);
        world.set_free_camera(eye, position);
        let (_, yaw, pitch) = world.free_cam_debug();
        world.play_cam = crate::world::PlayCamera {
            pos: eye,
            yaw,
            pitch,
            roll: 0.0,
        };
        world.playing = true;
        let graph = BehaviorGraph::new("AI debug overlay");
        let plan = Arc::new(graph.compile(&bg_registry()).unwrap());
        let mut rt = BgRuntime::from_graph(&graph);
        let mut path = MoveToPathState::new(
            position + Vec3::X * 2.0,
            vec![position, position + Vec3::X, position + Vec3::X * 2.0],
            false,
        );
        path.stuck = 1.5;
        path.tries = 1;
        rt.local.insert(9, Box::new(path));
        world.play_bg.push_back(crate::world::PlayBg {
            component_id: 0,
            entity,
            graph_uid: 0,
            plan,
            rt,
            tick_accum: 0.0,
            pending_events: Vec::new(),
            skipped_frame: false,
        });
        (world, name)
    }

    fn run(world: &World, session: &EditorSession) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0)));
        let mut full = ctx.run_ui(raw, |ctx| ai_debug_overlay_ui(ctx, world, session));
        full.textures_delta.clear();
        full
    }

    #[test]
    fn ai_debug_overlay_draws_agent_path_status_and_queue() {
        let (world, name) = world_with_path();
        let session = EditorSession {
            show_ai_debug: true,
            ..crate::editor::test_session()
        };
        let full = run(&world, &session);
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|text| text.contains(&name)), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|text| text.contains("частичный путь") && text.contains("репланы: 1")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text.contains("A*:")), "{texts:?}");
        assert!(
            full.shapes
                .iter()
                .any(|clipped| matches!(clipped.shape, Shape::Path(_))),
            "путь агента должен дать line-shape"
        );
    }

    #[test]
    fn ai_debug_overlay_toggle_disables_all_shapes() {
        let (world, _) = world_with_path();
        let mut session = crate::editor::test_session();
        session.show_ai_debug = false;
        assert!(run(&world, &session).shapes.is_empty());
        session.show_ai_debug = true;
        assert!(!run(&world, &session).shapes.is_empty());
    }

    #[test]
    fn ai_debug_overlay_reports_failed_move_to() {
        let (mut world, _) = world_with_path();
        let target = world.play_bg[0]
            .rt
            .local_ref::<MoveToPathState>(9)
            .unwrap()
            .target;
        world.play_bg[0].rt.local_set(
            9,
            MoveToRetry {
                target,
                retry_at: 1.3,
            },
        );
        let snapshot = world.ai_debug_snapshot();
        assert_eq!(snapshot.agents.len(), 1);
        assert_eq!(snapshot.agents[0].retry_in_s, Some(1.3));
        assert_eq!(
            agent_status(&snapshot.agents[0]),
            "движение не удалось · повтор через 1.3 с"
        );
        assert_eq!(agent_color(&snapshot.agents[0]), t::STATUS_ERROR);

        let session = EditorSession {
            show_ai_debug: true,
            ..crate::editor::test_session()
        };
        let full = run(&world, &session);
        assert!(full.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, Shape::Text(text) if text.galley.job.text.contains("движение не удалось"))
        }));
    }

    #[test]
    fn ai_debug_stuck_agent_is_amber_before_watchdog_reset() {
        let (world, _) = world_with_path();
        let mut agent = world.ai_debug_snapshot().agents.remove(0);
        agent.complete = true;
        agent.blocked = false;
        agent.stuck_s = 0.9;
        assert_eq!(agent_color(&agent), t::STATUS_WARN_HI);
    }

    #[test]
    fn ai_debug_overlay_keeps_visible_path_prefix() {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.set_free_camera(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let (fov, near, far) = world.view_params();
        let (_, view, proj) = world.camera(1280.0 / 720.0, fov, near, far);
        let vp = proj * view;
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0)));
        let mut full = ctx.run_ui(raw, |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            draw_polyline(
                &painter,
                &[Vec3::ZERO, Vec3::X, Vec3::new(0.0, 0.0, 6.0)],
                vp,
                1280.0,
                720.0,
                1.0,
                Stroke::new(2.0, t::ACCENT),
            );
        });
        full.textures_delta.clear();
        assert!(full.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, Shape::Path(path) if path.points.len() == 2)
        }));
    }
}
