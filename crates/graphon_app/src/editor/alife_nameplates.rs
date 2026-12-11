//! Screen-space debug nameplates over live A-Life NPCs in the editor Play view.
use crate::world::{alife::AlifeNameplate, World};
use egui::{Color32, FontId, Pos2, Rect, Stroke, Vec2};
use glam::{Mat4, Vec3};

const MAX_DISTANCE: f32 = 80.0;
const MAX_LABELS: usize = 64;
fn toggle_id() -> egui::Id {
    egui::Id::new("alife_npc_nameplates")
}
pub(super) fn enabled(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.get_temp::<bool>(toggle_id()))
        .unwrap_or(true)
}
pub(super) fn set_enabled(ctx: &egui::Context, value: bool) {
    ctx.data_mut(|d| d.insert_temp(toggle_id(), value));
}
fn project(vp: Mat4, screen: Rect, point: Vec3) -> Option<Pos2> {
    let clip = vp * point.extend(1.0);
    if !clip.is_finite() || clip.w <= 1e-4 {
        return None;
    }
    let p = clip.truncate() / clip.w;
    if p.x.abs() > 1.0 || p.y.abs() > 1.0 || !(0.0..=1.0).contains(&p.z) {
        return None;
    }
    Some(
        screen.min
            + Vec2::new(
                (p.x + 1.0) * 0.5 * screen.width(),
                (1.0 - p.y) * 0.5 * screen.height(),
            ),
    )
}
fn optional_id(value: Option<u64>) -> String {
    value.map_or_else(|| "—".into(), |n| n.to_string())
}
pub(super) fn lod_label(lod: graphon_alife::AiLod) -> &'static str {
    use graphon_alife::AiLod::*;
    match lod {
        Full => "полный",
        Reduced => "упрощённый",
        Abstract => "абстрактный",
        Strategic => "стратегический",
        Event => "событийный",
    }
}
pub(super) fn travel_label(status: graphon_alife::TravelStatus) -> &'static str {
    use graphon_alife::TravelStatus::*;
    match status {
        Moving => "в пути",
        Waiting => "ожидание",
        Arrived => "прибыл",
        Unreachable => "нет пути",
    }
}
fn label(n: &AlifeNameplate) -> String {
    let travel = n.travel.map_or_else(
        || "—".into(),
        |(r, state)| {
            format!(
                "{}, {}",
                n.travel_name
                    .clone()
                    .unwrap_or_else(|| format!("Регион {}", r.get())),
                travel_label(state)
            )
        },
    );
    let fatigue = n
        .fatigue
        .map_or_else(|| "—".into(), |v| format!("{:.0}%", v * 100.0));
    format!(
        "НПС №{} | {}\n{} | ИИ: {}\nЗдоровье {:.0}/{:.0} | Усталость {}\nУгроза {:.2}\nЦель: {}\nДействие: {}\nЗадача: {}\nЦелевой НПС: {}\nМаршрут: {}",
        n.agent.get(), n.faction_name, n.region_name, lod_label(n.lod),
        n.health, n.max_health, fatigue, n.threat,
        crate::sg_blackboard::clip_middle(&n.activity_names.goal, 56), crate::sg_blackboard::clip_middle(&n.activity_names.action, 56),
        crate::sg_blackboard::clip_middle(&n.activity_names.task, 56), optional_id(n.target.map(|id|id.get())), travel,
    )
}

fn hp_fraction(n: &AlifeNameplate) -> f32 {
    if n.health.is_finite() && n.max_health.is_finite() && n.max_health > 0.0 {
        (n.health / n.max_health).clamp(0.0, 1.0)
    } else {
        0.0
    }
}
fn place_label(screen: Rect, anchor: Pos2, size: Vec2, occupied: &[Rect]) -> Option<Rect> {
    let screen = screen.shrink(4.);
    if size.x > screen.width() || size.y > screen.height() {
        return None;
    }
    let x = (anchor.x - size.x * 0.5).clamp(screen.left(), screen.right() - size.x);
    // Keep an on-screen NPC visible even near the top/side of the viewport.
    let candidates = [
        anchor.y - size.y - 8.,
        anchor.y + 8.,
        anchor.y - 2. * size.y - 12.,
        anchor.y + size.y + 12.,
    ];
    candidates
        .into_iter()
        .map(|y| Rect::from_min_size(Pos2::new(x, y), size))
        .find(|r| screen.contains_rect(*r) && occupied.iter().all(|other| !other.intersects(*r)))
}
fn paint(painter: &egui::Painter, screen: Rect, vp: Mat4, plates: &[AlifeNameplate]) {
    let mut occupied: Vec<Rect> = Vec::new();
    for n in plates {
        let Some(anchor) = project(vp, screen, n.anchor) else {
            continue;
        };
        let galley = painter.layout(label(n), FontId::monospace(11.0), Color32::WHITE, 290.0);
        let size = galley.size() + Vec2::new(12.0, 16.0);
        let Some(rect) = place_label(screen, anchor, size, &occupied) else {
            continue;
        };
        occupied.push(rect);
        let hp = hp_fraction(n);
        let tint = if hp < 0.3 {
            Color32::from_rgb(240, 85, 75)
        } else if n.threat > 0.3 || hp < 0.65 {
            Color32::from_rgb(245, 180, 75)
        } else {
            Color32::from_rgb(100, 210, 145)
        };
        painter.line_segment([rect.center_bottom(), anchor], Stroke::new(1.0, tint));
        painter.circle_filled(anchor, 2.0, tint);
        painter.rect_filled(rect, 4.0, Color32::from_rgba_unmultiplied(13, 18, 24, 225));
        painter.rect_stroke(rect, 4.0, Stroke::new(1.0, tint), egui::StrokeKind::Inside);
        painter.galley(rect.min + Vec2::new(6.0, 4.0), galley, Color32::WHITE);
        let bar = Rect::from_min_size(
            Pos2::new(rect.left() + 6.0, rect.bottom() - 7.0),
            Vec2::new(rect.width() - 12.0, 3.0),
        );
        painter.rect_filled(bar, 1.0, Color32::from_gray(55));
        painter.rect_filled(
            Rect::from_min_size(bar.min, Vec2::new(bar.width() * hp, bar.height())),
            1.0,
            tint,
        );
    }
}
pub(super) fn show(ctx: &egui::Context, world: &World) {
    if !world.playing || !world.project.alife.is_enabled() || !enabled(ctx) {
        return;
    }
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    if screen.width() <= 0.0 || screen.height() <= 0.0 {
        return;
    }
    let (fov, near, far) = world.view_params();
    let (eye, view, proj) = world.camera(screen.width() / screen.height(), fov, near, far);
    let plates = world.alife_nameplates(eye, MAX_DISTANCE, MAX_LABELS);
    if plates.is_empty() {
        return;
    }
    let painter = ctx
        .layer_painter(egui::LayerId::background())
        .with_clip_rect(screen);
    paint(&painter, screen, proj * view, &plates);
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_alife::{AgentId, AiLod, RegionId};
    #[test]
    fn alife_nameplate_projection_clips_invalid_points() {
        let screen = Rect::from_min_size(Pos2::new(20., 30.), Vec2::new(800., 600.));
        assert_eq!(
            project(Mat4::IDENTITY, screen, Vec3::new(0., 0., 0.5)),
            Some(screen.center())
        );
        assert!(project(Mat4::IDENTITY, screen, Vec3::new(1.1, 0., 0.5)).is_none());
        assert!(project(Mat4::IDENTITY, screen, Vec3::new(0., 0., 1.1)).is_none());
        assert!(project(Mat4::IDENTITY, screen, Vec3::splat(f32::NAN)).is_none());
    }
    #[test]
    fn alife_nameplate_draws_text_and_health_bar() {
        let n = AlifeNameplate {
            agent: AgentId::new(101).unwrap(),
            root: 1,
            anchor: Vec3::new(0., 0., 0.5),
            region: RegionId::new(1).unwrap(),
            faction: None,
            lod: AiLod::Full,
            health: 50.,
            max_health: 100.,
            goal: None,
            activity_names: crate::world::alife::AlifeActivityNames {
                goal: "Пополнить запасы".into(),
                action: "Работать".into(),
                task: "Дежурство".into(),
            },
            faction_name: "Охрана".into(),
            region_name: "Лагерь".into(),
            travel_name: None,
            action: None,
            task: None,
            target: None,
            travel: None,
            fatigue: Some(0.25),
            threat: 0.0,
        };
        assert_eq!(hp_fraction(&n), 0.5);
        assert!(label(&n).contains("НПС №101"));
        assert!(label(&n).contains("Здоровье 50/100"));
        assert!(label(&n).contains("ИИ: полный"));
        assert!(label(&n).contains("Усталость 25%"));
        assert!(label(&n).contains("Цель: Пополнить запасы"));
        assert!(label(&n).contains("Действие: Работать"));
        assert!(label(&n).contains("Задача: Дежурство"));
        assert_eq!(travel_label(graphon_alife::TravelStatus::Moving), "в пути");
        assert_eq!(
            travel_label(graphon_alife::TravelStatus::Waiting),
            "ожидание"
        );
        assert_eq!(travel_label(graphon_alife::TravelStatus::Arrived), "прибыл");
        assert_eq!(
            travel_label(graphon_alife::TravelStatus::Unreachable),
            "нет пути"
        );
        assert_eq!(lod_label(AiLod::Reduced), "упрощённый");
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            paint(&painter, screen, Mat4::IDENTITY, std::slice::from_ref(&n));
        });
        output.textures_delta.clear();
        assert!(output
            .shapes
            .iter()
            .any(|s| matches!(s.shape, egui::Shape::Text(_))));
        assert!(
            output
                .shapes
                .iter()
                .filter(|s| matches!(s.shape, egui::Shape::Rect(_)))
                .count()
                >= 3
        );
    }
    #[test]
    fn alife_nameplate_near_screen_edge_remains_visible() {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 720.));
        let size = Vec2::new(290., 140.);
        for anchor in [
            Pos2::new(8., 8.),
            Pos2::new(1272., 8.),
            Pos2::new(8., 710.),
            Pos2::new(1272., 710.),
        ] {
            let first = place_label(screen, anchor, size, &[]).unwrap();
            assert!(screen.contains_rect(first));
            let second = place_label(screen, anchor, size, &[first]).unwrap();
            assert!(screen.contains_rect(second) && !first.intersects(second));
        }
    }
}
