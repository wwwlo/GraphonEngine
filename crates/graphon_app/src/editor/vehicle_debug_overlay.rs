//! Vehicle Scene View debug gizmos and live Play telemetry.
//! It reads already solved fixed-step data; never recomputes tire forces.
use crate::editor::gizmo::to_screen;
use crate::editor::inspector::{load_vehicle_asset, vehicle_config_ref};
use crate::world::World;
use egui::{Color32, Id, Pos2, Stroke};
use glam::{Mat4, Quat, Vec3};
use graphon_behavior::model::BgParamValue;
use graphon_behavior::vehicle_debug::{VehicleTelemetry, VehicleWheelTelemetry};

const LF: [&str; 4] = ["LF", "RF", "LR", "RR"];
const GIZMO_VISIBLE: &str = "vehicle_gizmos_overlay_enabled";
const TELEMETRY_VISIBLE: &str = "vehicle_telemetry_overlay_enabled";

fn project(vp: Mat4, width_px: f32, height_px: f32, ppp: f32, point: Vec3) -> Option<Pos2> {
    to_screen(vp, width_px, height_px, point).map(|p| p / ppp)
}

fn line(
    painter: &egui::Painter,
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
    from: Vec3,
    to: Vec3,
    color: Color32,
    width: f32,
) {
    if !from.is_finite() || !to.is_finite() {
        return;
    }
    if let (Some(a), Some(b)) = (project(vp, w, h, ppp, from), project(vp, w, h, ppp, to)) {
        painter.line_segment([a, b], Stroke::new(width, color));
    }
}

fn point(
    painter: &egui::Painter,
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
    at: Vec3,
    color: Color32,
    radius: f32,
    label: &str,
) {
    if let Some(pos) = project(vp, w, h, ppp, at) {
        painter.circle_filled(pos, radius, color);
        if !label.is_empty() {
            painter.text(
                pos + egui::vec2(6.0, -10.0),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(11.0),
                color,
            );
        }
    }
}

fn arrow(
    painter: &egui::Painter,
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
    from: Vec3,
    displacement: Vec3,
    color: Color32,
) {
    let v = displacement.clamp_length_max(4.0);
    if v.length_squared() <= 1e-8 {
        return;
    }
    line(painter, vp, w, h, ppp, from, from + v, color, 2.0);
    if let (Some(a), Some(b)) = (
        project(vp, w, h, ppp, from),
        project(vp, w, h, ppp, from + v),
    ) {
        let d = b - a;
        if d.length() > 8.0 {
            let n = d.normalized();
            let t = egui::vec2(-n.y, n.x);
            painter.line_segment([b, b - n * 8.0 + t * 4.0], Stroke::new(1.8, color));
            painter.line_segment([b, b - n * 8.0 - t * 4.0], Stroke::new(1.8, color));
        }
    }
}

/// Edit mode: authored mount points and spring travel, center of mass and
/// steering limits. Uses the same *unscaled* chassis basis as tire physics.
fn edit_gizmos(
    painter: &egui::Painter,
    world: &World,
    selected: usize,
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
) {
    let Some(obj) = world.instances.get(selected) else {
        return;
    };
    let Some(asset) = vehicle_config_ref(world, obj) else {
        return;
    };
    let Ok(config) = load_vehicle_asset(&asset) else {
        return;
    };
    let (_, rotation, translation) = obj.instance.transform.to_scale_rotation_translation();
    let basis = Mat4::from_rotation_translation(rotation, translation);
    let up = rotation * Vec3::Y;
    let forward = rotation * Vec3::NEG_Z;
    if let Some(BgParamValue::Vec3(com)) = config.parameters.get("chassis.center_of_mass_offset") {
        let c = basis.transform_point3(Vec3::from_array(*com));
        point(painter, vp, w, h, ppp, c, Color32::LIGHT_RED, 5.0, "COM");
        line(
            painter,
            vp,
            w,
            h,
            ppp,
            c - up * 0.25,
            c + up * 0.25,
            Color32::LIGHT_RED,
            2.0,
        );
    }
    let steer_max = match config.parameters.get("steering.max_angle_deg") {
        Some(BgParamValue::F32(v)) => v.to_radians(),
        _ => 0.0,
    };
    for (i, prefix) in ["wheel_lf", "wheel_rf", "wheel_lr", "wheel_rr"]
        .iter()
        .enumerate()
    {
        let name = format!("{prefix}.local_position");
        let Some(BgParamValue::Vec3(local)) = config.parameters.get(&name) else {
            continue;
        };
        let anchor = basis.transform_point3(Vec3::from_array(*local));
        let f32_param = |field: &str| match config.parameters.get(&format!("{prefix}.{field}")) {
            Some(BgParamValue::F32(v)) => *v,
            _ => 0.0,
        };
        let rest = f32_param("suspension_rest_length");
        let droop = f32_param("max_droop");
        let compression = f32_param("max_compression");
        let radius = f32_param("radius");
        let endpoint = anchor - up * (rest + droop + radius);
        let full_compression = anchor - up * (rest - compression).max(0.0);
        line(
            painter,
            vp,
            w,
            h,
            ppp,
            anchor,
            endpoint,
            Color32::from_rgb(70, 200, 220),
            1.6,
        );
        line(
            painter,
            vp,
            w,
            h,
            ppp,
            anchor,
            full_compression,
            Color32::from_rgb(255, 215, 100),
            2.2,
        );
        point(
            painter,
            vp,
            w,
            h,
            ppp,
            anchor,
            Color32::LIGHT_BLUE,
            4.0,
            LF[i],
        );
        point(
            painter,
            vp,
            w,
            h,
            ppp,
            endpoint,
            Color32::from_rgb(70, 200, 220),
            3.0,
            "",
        );
        let steer = matches!(
            config.parameters.get(&format!("{prefix}.steer")),
            Some(BgParamValue::Bool(true))
        );
        if steer && steer_max > 0.0 {
            for sign in [-1.0, 1.0] {
                let f = Quat::from_axis_angle(up, sign * steer_max) * forward;
                line(
                    painter,
                    vp,
                    w,
                    h,
                    ppp,
                    anchor,
                    anchor + f * 0.75,
                    Color32::from_rgb(255, 170, 80),
                    1.4,
                );
            }
        }
    }
}

fn play_gizmos(
    painter: &egui::Painter,
    report: &VehicleTelemetry,
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
) {
    for (i, wheel) in report.wheels.iter().enumerate() {
        let anchor = wheel.anchor_world;
        let normal = wheel.contact_normal.normalize_or_zero();
        let fallback = if normal == Vec3::ZERO {
            Vec3::Y
        } else {
            normal
        };
        // Raycast direction is the *chassis* suspension axis; contact normal
        // is the terrain direction and may differ on a bank or curb.
        let ray_dir = wheel.ray_direction.normalize_or_zero();
        line(
            painter,
            vp,
            w,
            h,
            ppp,
            anchor,
            anchor + ray_dir * wheel.ray_length,
            Color32::from_rgb(80, 190, 230),
            1.2,
        );
        point(
            painter,
            vp,
            w,
            h,
            ppp,
            anchor,
            Color32::LIGHT_BLUE,
            3.0,
            LF[i],
        );
        if !wheel.grounded {
            continue;
        }
        let contact = wheel.contact_point;
        let used = VehicleTelemetry::grip_usage(wheel);
        let point_color = if used > 0.90 {
            Color32::RED
        } else if wheel.load_bearing {
            Color32::GREEN
        } else {
            Color32::YELLOW
        };
        point(
            painter,
            vp,
            w,
            h,
            ppp,
            contact,
            point_color,
            4.5,
            if used > 0.90 { "SLIP" } else { "" },
        );
        arrow(
            painter,
            vp,
            w,
            h,
            ppp,
            contact,
            fallback * wheel.normal_load * 0.006,
            Color32::YELLOW,
        );
        arrow(
            painter,
            vp,
            w,
            h,
            ppp,
            contact,
            wheel.contact_forward * wheel.fx * 0.006,
            Color32::from_rgb(250, 160, 50),
        );
        arrow(
            painter,
            vp,
            w,
            h,
            ppp,
            contact,
            wheel.contact_right * wheel.fy * 0.006,
            Color32::from_rgb(205, 110, 255),
        );
    }
}

fn wheel_issue(wheel: &VehicleWheelTelemetry, peak_ratio: f32, peak_angle: f32) -> &'static str {
    if !wheel.grounded {
        "НЕТ КОНТАКТА"
    } else if !wheel.load_bearing {
        "НЕТ НАГРУЗКИ"
    } else if wheel.abs_pressure < 0.99 {
        "ABS снижает тормоз"
    } else if wheel.tcs_cut > 0.01 {
        "TCS ограничивает тягу"
    } else if wheel.longitudinal_slip.abs() > peak_ratio * 1.5 {
        "ПРОБУКСОВКА/БЛОКИРОВКА"
    } else if wheel.lateral_slip_rad.abs() > peak_angle * 1.5 {
        "БОКОВОЕ СКОЛЬЖЕНИЕ"
    } else if VehicleTelemetry::grip_usage(wheel) > 0.9 {
        "ПРЕДЕЛ СЦЕПЛЕНИЯ"
    } else {
        "Норма"
    }
}

pub fn vehicle_debug_overlay_ui(ctx: &egui::Context, world: &World, selected: Option<usize>) {
    let show_gizmos = ctx.data(|d| d.get_temp::<bool>(Id::new(GIZMO_VISIBLE)).unwrap_or(true));
    let show_telemetry = ctx.data(|d| {
        d.get_temp::<bool>(Id::new(TELEMETRY_VISIBLE))
            .unwrap_or(true)
    });
    if show_gizmos {
        let Some(rect) = ctx.input(|i| i.raw.screen_rect) else {
            return;
        };
        let ppp = ctx.pixels_per_point();
        let (w, h) = (rect.width() * ppp, rect.height() * ppp);
        if w > 0.0 && h > 0.0 {
            let (fov, near, far) = world.view_params();
            let (_, view, projection) = world.camera(w / h, fov, near, far);
            let vp = projection * view;
            let mut painter = ctx.layer_painter(egui::LayerId::background());
            painter.set_clip_rect(rect);
            if world.playing {
                // All controlled cars are independently debugged.
                for report in world.vehicle_telemetry.values() {
                    play_gizmos(&painter, report, vp, w, h, ppp);
                }
            } else if let Some(idx) = selected {
                edit_gizmos(&painter, world, idx, vp, w, h, ppp);
            }
        }
    }
    if !world.playing || !show_telemetry || world.vehicle_telemetry.is_empty() {
        return;
    }
    let id = Id::new("vehicle_telemetry_monitored_chassis");
    let requested = ctx.data(|d| d.get_temp::<u64>(id));
    let mut ids: Vec<u64> = world.vehicle_telemetry.keys().copied().collect();
    ids.sort_unstable();
    let selected_id = selected
        .and_then(|idx| world.instances.get(idx))
        .map(|obj| obj.id);
    let mut chassis = requested
        .filter(|x| ids.contains(x))
        .or(selected_id.filter(|x| ids.contains(x)))
        .unwrap_or(ids[0]);
    egui::Window::new("Vehicle Telemetry")
        .id(Id::new("vehicle_telemetry_window"))
        .default_pos(egui::pos2(16.0,80.0))
        .default_width(430.0)
        .resizable(true)
        .show(ctx,|ui|{
            if ids.len()>1 {
                egui::ComboBox::from_id_salt("monitored_vehicle").selected_text(
                    world.instances.iter().find(|obj|obj.id==chassis)
                        .map_or_else(||format!("Vehicle {chassis}"),|obj|obj.name.clone())
                ).show_ui(ui,|ui|{
                    for &candidate in &ids {
                        let name=world.instances.iter().find(|obj|obj.id==candidate)
                            .map_or_else(||format!("Vehicle {candidate}"),|obj|obj.name.clone());
                        ui.selectable_value(&mut chassis,candidate,name);
                    }
                });
            }
            ui.horizontal(|ui|{
                let mut gizmo=show_gizmos;
                if ui.checkbox(&mut gizmo,"Scene forces / rays").changed(){
                    ctx.data_mut(|d|d.insert_temp(Id::new(GIZMO_VISIBLE),gizmo));
                }
                ui.label("Y: normal  ·  Orange: Fx  ·  Purple: Fy");
            });
            let Some(report)=world.vehicle_telemetry.get(&chassis) else{return;};
            ui.heading(format!("{:.1} km/h   ·   {:.0} RPM   ·   Gear {}",
                report.speed_mps*3.6,report.rpm,report.gear));
            ui.label(format!("Vx {:.2} м/с  |  throttle {:.2}  brake {:.2}  steer {:.2}  handbrake {:.2}",
                report.forward_speed_mps,report.throttle,report.brake,report.steer,report.handbrake));
            ui.label(format!("Контактов {} / 4  ·  ESC торможение {:.1} Н·м",
                report.grounded_wheels,report.esc_brake_total));
            ui.separator();
            egui::ScrollArea::vertical().max_height(380.0).show(ui,|ui|{
                for (i,wheel) in report.wheels.iter().enumerate() {
                    let usage=VehicleTelemetry::grip_usage(wheel);
                    let status=wheel_issue(wheel,report.peak_longitudinal_slip,
                        report.peak_lateral_slip_rad);
                    egui::CollapsingHeader::new(format!(
                        "{}  ·  {}  ·  нагрузка {:.0} Н  ·  grip {:.0}%",
                        LF[i],status,wheel.normal_load,usage*100.0))
                        .id_salt(("vehicle_wheel_report",i)).default_open(true)
                        .show(ui,|ui|{
                        ui.horizontal(|ui|{
                            ui.label(format!("Контакт: {}",if wheel.grounded {"ДА"}else{"НЕТ"}));
                            ui.label(format!("ABS: {}",if wheel.abs_pressure<0.99 {"ACTIVE"}else{"OFF"}));
                            ui.label(format!("TCS: {}",if wheel.tcs_cut>0.01 {"ACTIVE"}else{"OFF"}));
                        });
                        ui.label(format!("Wheel RPM {:+.1}   ·   Ход {:.3} м   ·   Длина {:.3} м",
                            wheel.wheel_rpm,wheel.suspension_travel,wheel.suspension_length));
                        ui.label(format!("Slip ratio {:+.3}   ·   Slip angle {:+.2}°",
                            wheel.longitudinal_slip,wheel.lateral_slip_rad.to_degrees()));
                        ui.label(format!("Fx {:+.1} Н   Fy {:+.1} Н   Fz {:.1} Н",
                            wheel.fx,wheel.fy,wheel.normal_load));
                        ui.label(format!("Лимит Fx {:.1} Н   Fy {:.1} Н   ABS pressure {:.2}   TCS cut {:.2}",
                            wheel.friction_limit,wheel.lateral_friction_limit,
                            wheel.abs_pressure,wheel.tcs_cut));
                        ui.add(egui::ProgressBar::new(usage).text("Использование сцепления"));
                    });
                }
            });
        });
    ctx.data_mut(|d| d.insert_temp(id, chassis));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlay_diagnoses_ground_loss_and_sliding() {
        let mut w = VehicleWheelTelemetry::default();
        assert_eq!(wheel_issue(&w, 0.12, 0.12), "НЕТ КОНТАКТА");
        w.grounded = true;
        assert_eq!(wheel_issue(&w, 0.12, 0.12), "НЕТ НАГРУЗКИ");
        w.load_bearing = true;
        w.abs_pressure = 1.0;
        w.longitudinal_slip = 0.25;
        assert_eq!(wheel_issue(&w, 0.12, 0.12), "ПРОБУКСОВКА/БЛОКИРОВКА");
    }

    #[test]
    fn empty_world_overlay_does_not_paint_debug() {
        let world = World::from_scene(&crate::scene::SceneData::empty());
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        let mut output = ctx.run_ui(raw, |ui| vehicle_debug_overlay_ui(ui, &world, None));
        output.textures_delta.clear();
        assert!(output
            .shapes
            .iter()
            .all(|s| !matches!(s.shape, egui::Shape::LineSegment { .. })));
    }
}
