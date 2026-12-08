//! 3D overlay for debug primitives emitted through the public Behavior API.
//! The queue is produced by BgHost::debug_draw_* and is intentionally
//! renderer-independent; editor projection happens here.

use egui::{Color32, Pos2, Stroke};
use glam::{Mat4, Vec3};

use crate::editor::gizmo::to_screen;
use crate::world::{BehaviorDebugPrimitiveKind, World};

fn project(vp: Mat4, w: f32, h: f32, ppp: f32, point: Vec3) -> Option<Pos2> {
    to_screen(vp, w, h, point).map(|screen| screen / ppp)
}

fn color(v: Vec3) -> Color32 {
    let c = v.clamp(Vec3::ZERO, Vec3::ONE);
    Color32::from_rgb(
        (c.x * 255.0).round() as u8,
        (c.y * 255.0).round() as u8,
        (c.z * 255.0).round() as u8,
    )
}

pub fn behavior_debug_overlay_ui(ctx: &egui::Context, world: &World) {
    if world.behavior_debug_draw.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let Some(screen_rect) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen_rect.width() * ppp;
    let h = screen_rect.height() * ppp;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen_rect);

    for primitive in &world.behavior_debug_draw {
        let (Some(start), Some(end)) = (
            project(vp, w, h, ppp, primitive.start),
            project(vp, w, h, ppp, primitive.end),
        ) else {
            continue;
        };
        let color = color(primitive.color);
        let width = match primitive.kind {
            BehaviorDebugPrimitiveKind::Ray => 1.25,
            BehaviorDebugPrimitiveKind::Force => 2.0,
            BehaviorDebugPrimitiveKind::Contact => 2.0,
        };
        let stroke = Stroke::new(width, color);
        painter.line_segment([start, end], stroke);
        match primitive.kind {
            BehaviorDebugPrimitiveKind::Ray => {
                painter.circle_filled(end, 2.0, color);
            }
            BehaviorDebugPrimitiveKind::Force => {
                // Compact arrowhead in screen space.
                let d = end - start;
                let len = d.length();
                if len > 4.0 {
                    let n = d / len;
                    let side = egui::vec2(-n.y, n.x);
                    painter.line_segment([end, end - n * 8.0 + side * 4.0], stroke);
                    painter.line_segment([end, end - n * 8.0 - side * 4.0], stroke);
                }
            }
            BehaviorDebugPrimitiveKind::Contact => {
                painter.circle_stroke(start, 4.0, stroke);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{BehaviorDebugPrimitive, BehaviorDebugPrimitiveKind};

    #[test]
    fn overlay_draws_behavior_world_line() {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.set_free_camera(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        world.behavior_debug_draw.push(BehaviorDebugPrimitive {
            kind: BehaviorDebugPrimitiveKind::Force,
            start: Vec3::ZERO,
            end: Vec3::X,
            color: Vec3::ONE,
            expires_at: 1.0,
        });
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(1280.0, 720.0),
        ));
        let mut output = ctx.run_ui(raw, |ctx| behavior_debug_overlay_ui(ctx, &world));
        // Headless tests must consume/discard texture updates before output is dropped.
        output.textures_delta.clear();
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| matches!(shape.shape, egui::Shape::LineSegment { .. })),
            "debug force must be visible as an overlay line"
        );
    }
}
